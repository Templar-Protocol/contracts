//! Pull source feeds, apply refresh results, and publish events.

extern crate alloc;

use alloc::vec::Vec as AllocVec;

use soroban_sdk::{xdr::ScErrorType, Env, Error, InvokeError};
use templar_primitives::Nanoseconds;
use templar_proxy_oracle_kernel::Price;
use templar_proxy_oracle_soroban_common::{
    Asset, ContractError, NormalizedPrice, PriceFeedClient, ProxyConfig, SourceConfig,
};

use crate::{
    codes::{blocked_reason_code, resolve_error_code},
    conversion::{kernel_price_to_normalized, kernel_proxy_from_config, source_price_to_kernel},
    events::{publish_breaker_events, publish_refresh_event},
    storage::{
        cache_price, commit_history_update, load_breakers, prepare_history_update, store_breakers,
        DataKey, HistoryUpdate,
    },
    CachedProxyPrice, CachedStatus, RefreshStatus, AGGREGATION_FAILED_CODE, MAX_HISTORY_RECORDS,
    SOURCE_UNAVAILABLE_CODE, STORAGE_FAILED_CODE,
};

struct RefreshComputation {
    status: RefreshStatus,
    evaluated_price: Option<NormalizedPrice>,
}

impl RefreshComputation {
    fn terminal(status: RefreshStatus) -> Self {
        Self {
            status,
            evaluated_price: None,
        }
    }
}

pub fn refresh_one(env: &Env, asset: Asset) -> RefreshStatus {
    let now = Nanoseconds::from_secs(env.ledger().timestamp());
    apply_refresh(env, &asset, now, compute_refresh(env, &asset, now))
}

fn compute_refresh(env: &Env, asset: &Asset, now: Nanoseconds) -> RefreshComputation {
    let Some(config) = env
        .storage()
        .persistent()
        .get::<_, ProxyConfig>(&DataKey::Proxy(asset.clone()))
    else {
        return RefreshComputation::terminal(RefreshStatus::UnknownAsset);
    };
    let Some(expected_base) = env.storage().instance().get::<_, Asset>(&DataKey::Base) else {
        return RefreshComputation::terminal(RefreshStatus::ResolveFailed(STORAGE_FAILED_CODE));
    };

    let Ok(mut breakers) = load_breakers(env, asset) else {
        return RefreshComputation::terminal(RefreshStatus::ResolveFailed(STORAGE_FAILED_CODE));
    };
    let mut prices = AllocVec::with_capacity(config.sources.len() as usize);
    for source in config.sources.iter() {
        prices.push(source_kernel_price(env, source, &expected_base));
    }
    if prices.iter().all(Option::is_none) {
        return RefreshComputation::terminal(
            breakers
                .blocking_reason()
                .map_or(RefreshStatus::SourceUnavailable, |reason| {
                    RefreshStatus::Blocked(blocked_reason_code(reason))
                }),
        );
    }

    let outcome = match kernel_proxy_from_config(&config).resolve(&mut breakers, prices, now) {
        Ok(outcome) => outcome,
        Err(error) => {
            return RefreshComputation::terminal(RefreshStatus::ResolveFailed(resolve_error_code(
                error,
            )));
        }
    };
    let (status, history_update, evaluated_price) = match outcome.value {
        Err(reason) => (
            RefreshStatus::Blocked(blocked_reason_code(reason)),
            None,
            None,
        ),
        Ok(price) => {
            let resolved_price = kernel_price_to_normalized(price);
            match prepare_history_update(env, asset, &resolved_price, MAX_HISTORY_RECORDS) {
                HistoryUpdate::Append(update) => {
                    (RefreshStatus::Accepted(resolved_price), Some(update), None)
                }
                HistoryUpdate::Unchanged(served_price) => {
                    let evaluated_price =
                        (resolved_price != served_price).then_some(resolved_price);
                    (RefreshStatus::Accepted(served_price), None, evaluated_price)
                }
            }
        }
    };
    if store_breakers(env, asset, &breakers).is_err() {
        return RefreshComputation::terminal(RefreshStatus::ResolveFailed(STORAGE_FAILED_CODE));
    }
    if let Some(history_update) = history_update {
        commit_history_update(env, history_update);
    }
    publish_breaker_events(env, asset, outcome.events);
    RefreshComputation {
        status,
        evaluated_price,
    }
}

fn apply_refresh(
    env: &Env,
    asset: &Asset,
    now: Nanoseconds,
    computation: RefreshComputation,
) -> RefreshStatus {
    let RefreshComputation {
        status,
        evaluated_price,
    } = computation;
    if let Some(cached_status) = status_to_cached(&status) {
        let preserve_cache = should_preserve_fresh_accepted(&status)
            && has_fresh_accepted_cache(env, asset, now.as_secs());
        if !preserve_cache {
            cache_price(
                env,
                asset,
                &CachedProxyPrice {
                    updated_at: now.as_secs(),
                    status: cached_status,
                },
            );
        }
    }
    publish_refresh_event(env, asset, &status, evaluated_price.as_ref());
    status
}

fn should_preserve_fresh_accepted(status: &RefreshStatus) -> bool {
    matches!(
        status,
        RefreshStatus::SourceUnavailable | RefreshStatus::ResolveFailed(AGGREGATION_FAILED_CODE)
    )
}

fn has_fresh_accepted_cache(env: &Env, asset: &Asset, now: u64) -> bool {
    let Some(proxy_config) = env
        .storage()
        .persistent()
        .get::<_, ProxyConfig>(&DataKey::Proxy(asset.clone()))
    else {
        return false;
    };
    let Some(max_age_secs) = proxy_config.max_age_secs else {
        return false;
    };
    let Some(cached) = env
        .storage()
        .persistent()
        .get::<_, CachedProxyPrice>(&DataKey::Cache(asset.clone()))
    else {
        return false;
    };
    cached_accepted_no_older_than(&cached, max_age_secs, now).is_some()
}

fn status_to_cached(status: &RefreshStatus) -> Option<CachedStatus> {
    match status {
        RefreshStatus::UnknownAsset => None,
        RefreshStatus::Accepted(price) => Some(CachedStatus::Accepted(price.clone())),
        RefreshStatus::Blocked(code) => Some(CachedStatus::Blocked(*code)),
        RefreshStatus::ResolveFailed(code) => Some(CachedStatus::ResolveFailed(*code)),
        RefreshStatus::SourceUnavailable => {
            Some(CachedStatus::ResolveFailed(SOURCE_UNAVAILABLE_CODE))
        }
    }
}

fn source_kernel_price(env: &Env, source: SourceConfig, expected_base: &Asset) -> Option<Price> {
    let client = PriceFeedClient::new(env, &source.oracle);
    let base = unwrap_source_call(env, client.try_base())?;
    if &base != expected_base {
        return None;
    }
    let decimals = unwrap_source_call(env, client.try_decimals())?;
    let price = unwrap_source_call(env, client.try_lastprice(&source.asset))??;
    source_price_to_kernel(price, decimals).ok()
}

fn unwrap_source_call<T, C>(
    env: &Env,
    result: Result<Result<T, C>, Result<Error, InvokeError>>,
) -> Option<T> {
    match result {
        Ok(Ok(value)) => Some(value),
        // Source returned a value whose XDR shape does not match SEP-40.
        Ok(Err(_)) => None,
        // Typed #[contracterror] from the source contract. Soroban's host never
        // produces ScErrorType::Contract for call-depth exhaustion or other
        // host/VM traps, so degrading to unavailable is safe here.
        Err(Ok(err)) if err.is_type(ScErrorType::Contract) => None,
        // Non-contract host error (e.g. call-depth exhaustion folded to
        // Context::InvalidAction) or raw Wasm trap: abort the refresh so
        // callers cannot induce partial or total outages by exhausting the
        // call stack.
        Err(_) => env.panic_with_error(ContractError::SourceUnavailable),
    }
}

pub fn cached_accepted_no_older_than(
    cached: &CachedProxyPrice,
    max_age_secs: u64,
    now: u64,
) -> Option<NormalizedPrice> {
    let CachedStatus::Accepted(price) = &cached.status else {
        return None;
    };
    if now.saturating_sub(cached.updated_at) > max_age_secs
        || now.saturating_sub(price.timestamp) > max_age_secs
    {
        return None;
    }
    Some(price.clone())
}
