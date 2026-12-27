use std::collections::HashSet;

use axum::{extract::State, Json};
use near_primitives::hash::CryptoHash;
use near_sdk::{
    json_types::Base58CryptoHash,
    serde::{Deserialize, Serialize},
    serde_json, AccountId, NearToken,
};
use templar_gateway_core::GatewayError;
use templar_gateway_methods_spec::universal_account as ua;
use templar_universal_account::{
    transaction::{Action, Transaction},
    ExecuteArgs, KeyId, PayloadExecutionParameters,
};

use crate::{
    app::{ActionAllowanceError, App},
    client::database::AccountedStatus,
    route::SimpleResponse,
};

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "near_sdk::serde")]
pub struct RelayRequest {
    pub account_id: AccountId,
    pub args: serde_json::Value,
    #[serde(default)]
    pub storage_deposit: HashSet<AccountId>,
    #[serde(default)]
    pub update_prices: bool,
}

impl RelayRequest {
    /// # Errors
    ///
    /// - Serialization of arguments
    pub fn new(
        account_id: AccountId,
        args: impl Into<ExecuteArgs<Box<[Transaction]>>>,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self {
            account_id,
            args: serde_json::to_value(args.into())?,
            storage_deposit: HashSet::default(),
            update_prices: false,
        })
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(crate = "near_sdk::serde")]
pub struct RelayResponse {
    pub transaction_hash: CryptoHash,
}

#[allow(clippy::too_many_lines)]
#[tracing::instrument(name = "relay_universal_account", skip(app))]
pub async fn relay(
    State(app): State<App>,
    Json(RelayRequest {
        account_id,
        args: args_raw,
        storage_deposit,
        update_prices,
    }): Json<RelayRequest>,
) -> SimpleResponse<RelayResponse> {
    tracing::info!("Processing universal account relay");

    // Temporary compatibility for legacy front-end `args` payloads. Once all
    // clients send the current shape, deserialize `args` in `RelayRequest`.
    let args = match serde_json::to_string(&args_raw)
        .and_then(|s| serde_json::from_str::<ExecuteArgs<Box<[Transaction]>>>(&s))
    {
        Ok(a) => a,
        Err(e) => {
            let msg = format!("Invalid args: {e}");
            tracing::info!("{msg}");
            return SimpleResponse::Rejected { reason: msg };
        }
    };

    let parameters = match load_ua_key(&app, account_id.clone(), args.key_id()).await {
        Ok(parameters) => parameters,
        Err(e) => {
            // Account might not exist, but we also might have connection issues.
            tracing::warn!("Failed to load execution parameters for key \"{}\" from universal account \"{account_id}\": {e}", args.key_id());
            return SimpleResponse::Failure {
                error: "Failed to load execution parameters from universal account".to_string(),
            };
        }
    };

    let Some(parameters) = parameters else {
        tracing::info!(
            "Key \"{}\" does not exist on account \"{account_id}\"",
            args.key_id(),
        );
        return SimpleResponse::Rejected {
            reason: "Key does not exist on account".to_string(),
        };
    };

    let payload = match args.clone().verify(&parameters.next_nonce(), |o| {
        app.args.ua.is_origin_allowed(o)
    }) {
        Ok(p) => p,
        Err(e) => {
            tracing::info!("Verification failed: {e}");
            return SimpleResponse::Rejected {
                reason: format!("Verification failed: {e}"),
            };
        }
    };

    let accounts = app.accounts.read().await;

    let mut interacted_contract_ids = HashSet::with_capacity(payload.len());
    for transaction in payload {
        let receiver_id = &transaction.receiver_id;
        if receiver_id == &account_id {
            // Reflexive action - allow all.
            // One exception: recursive "execute" call, since that could be used to bypass gas restrictions.
            // There is not a good use-case for this anyways, so it should be okay to reject wholesale.
            for a in &transaction.actions {
                match a {
                    Action::FunctionCall(call) | Action::FunctionCallWeight { call, .. }
                        if call.function_name == "execute" =>
                    {
                        tracing::info!("Rejecting recursive `execute` call.");
                        return SimpleResponse::Rejected {
                            reason: "Recursive `execute` call".to_string(),
                        };
                    }
                    _ => {}
                }
            }

            tracing::debug!(transaction = ?transaction, "Transaction is reflexive: allowing.");
            continue;
        }
        let Some(contract_data) = accounts.allowed_contract_data.get(receiver_id) else {
            tracing::info!("Unknown receiver {receiver_id}");
            return SimpleResponse::Rejected {
                reason: "Unknown receiver".to_string(),
            };
        };
        let calls = match transaction
            .actions
            .iter()
            .map(|action| match action {
                // Note: this relayer attaches `GATEWAY_UA_WRITE_GAS` (300 TGas) to
                // `ua.execute`, but `execute` is permissionless on-chain and any
                // submitter can attach less gas. Signers using `FunctionCallWeight`
                // must still provide sufficient static `call.gas` for independent
                // success and treat `weight` strictly as extra headroom.
                Action::FunctionCall(call) | Action::FunctionCallWeight { call, .. } => {
                    Ok((**call).clone().into())
                }
                a => Err(a),
            })
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(calls) => calls,
            Err(a) => {
                tracing::info!("Disallowed action: {a:?}");
                return SimpleResponse::Rejected {
                    reason: "Disallowed action".to_string(),
                };
            }
        };
        let additional_interactions = match app
            .actions_are_allowed(
                &accounts.market_ids,
                receiver_id,
                contract_data,
                calls.iter(),
            )
            .await
        {
            Ok(a) => a,
            Err(ActionAllowanceError::Rejected(e)) => {
                tracing::info!("Rejecting payload for reason: {e:?}");
                return SimpleResponse::Rejected {
                    reason: e
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
            }
            Err(error @ ActionAllowanceError::MarketConfigurationRead { .. }) => {
                tracing::warn!(%error, "Failed to validate payload market configuration");
                return SimpleResponse::Failure {
                    error: "Failed to load market configuration".to_string(),
                };
            }
        };
        interacted_contract_ids.insert(receiver_id.to_owned());
        interacted_contract_ids.extend(additional_interactions.into_iter());
    }

    app.expand_market_related_contracts(&accounts.market_ids, &mut interacted_contract_ids)
        .await;
    let market_ids = App::resolve_market_ids(&accounts.market_ids, &interacted_contract_ids);

    let storage_deposit = interacted_contract_ids.intersection(&storage_deposit);

    // Deposit for storage before sending the user's transaction.
    for contract_id in storage_deposit {
        let Some(contract_data) = accounts.allowed_contract_data.get(contract_id) else {
            continue;
        };

        if let Err(e) = app
            .storage_deposit_top_up(contract_data, contract_id.clone(), account_id.clone())
            .await
        {
            tracing::warn!(error = %e, "Storage deposit error");
            return SimpleResponse::Failure {
                error: format!("Storage deposit error: {e}"),
            };
        }
    }

    drop(accounts);

    if update_prices {
        // Best-effort: a failed oracle refresh must not block the user's already-paid
        // transaction. Shout loudly, then relay anyway so it lands on-chain and the
        // contract returns a precise result the user can reference, rather than an
        // opaque transient relayer error.
        if let Err(error) = app.update_market_prices(&market_ids).await {
            tracing::error!(
                %error,
                ?market_ids,
                "Failed to refresh oracle prices before relay; relaying anyway",
            );
        }
    }

    let Some(cost_of_gas) = app.estimate_cost_of_gas(super::GATEWAY_UA_WRITE_GAS).await else {
        tracing::error!("Failed to estimate cost of gas");
        return SimpleResponse::Failure {
            error: "Failed to estimate cost of gas".to_string(),
        };
    };

    // The relay account signs and pays; the UA account is charged. `ua.execute`
    // forwards the user's original signed args verbatim (so legacy front-end arg
    // formats keep working). Verification above ran on the parsed args.
    let execution = match app
        .execute_and_account(
            account_id.clone(),
            app.args.relay.account_id.clone(),
            cost_of_gas,
            NearToken::from_near(0),
            ua::Execute::new(account_id, args_raw),
        )
        .await
    {
        Ok(execution) => execution,
        Err(e) => {
            tracing::error!("Universal account relay failure: {e}");
            return SimpleResponse::Failure {
                error: format!("Universal account relay failure: {e}"),
            };
        }
    };

    // The relayer's job is to land the caller's signed transaction on chain; a
    // revert after that is the caller's transaction to fix, not a relay failure.
    // Report success with the hash so the caller can inspect the outcome.
    if execution.status == AccountedStatus::Failed {
        tracing::warn!(transaction_hash = %execution.transaction_hash, "Universal account relay reverted on chain");
    }

    RelayResponse {
        transaction_hash: execution.transaction_hash,
    }
    .into()
}

/// Load a key's execution parameters from a universal account via `ua.getKey`.
pub async fn load_ua_key(
    app: &App,
    ua_account_id: AccountId,
    key: KeyId,
) -> Result<Option<PayloadExecutionParameters>, GatewayError> {
    // The gateway `ua.getKey` op already normalizes the contract's versioned
    // response (legacy `KeyParameters` / full `PayloadExecutionParameters`); we
    // just rebuild the contract type from its wire view for signature checking.
    let result = app
        .gateway
        .read(ua::GetKey {
            account_id: ua_account_id,
            key,
        })
        .await?;

    result.map(parameters_from_view).transpose()
}

/// Rebuild the contract's [`PayloadExecutionParameters`] from the gateway op's
/// wire view (the view is a lossless projection apart from `salt`, which is a
/// base58 round-trip).
fn parameters_from_view(
    view: ua::PayloadExecutionParametersView,
) -> Result<PayloadExecutionParameters, GatewayError> {
    let salt = view
        .salt
        .map(|salt| salt.parse::<Base58CryptoHash>())
        .transpose()
        .map_err(|error| GatewayError::NearQuery(format!("invalid key salt: {error}")))?;
    Ok(PayloadExecutionParameters {
        block_height: view.block_height.into(),
        index: view.index.into(),
        nonce: view.nonce.into(),
        name: view.name,
        version: view.version,
        chain_id: view.chain_id.map(Into::into),
        verifying_contract: view.verifying_contract,
        salt,
    })
}
