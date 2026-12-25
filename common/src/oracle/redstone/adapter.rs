use near_sdk::{near, store::IterableMap, BorshStorageKey, IntoStorageKey};
use primitive_types::U256;
use redstone::{
    contract::verification,
    core::{process_payload, processor_result::ValidatedPayload},
    network::{error::Error as RedStoneError, StdEnv},
    ConfigFactory, FeedValue,
};
use templar_primitives::time::Nanoseconds;

use super::{
    config::{Config, DATA_STALENESS},
    feed_data::FeedData,
    FeedId, GetPrices,
};

#[derive(Debug, PartialEq, Eq, BorshStorageKey)]
#[near(serializers = [json, borsh(use_discriminant = true)])]
#[repr(u8)]
pub enum Role {
    #[serde(alias = "Admin")]
    ModifyRoles = 0,
    TrustedUpdater = 1,
}

impl Role {
    /// Administrative authority, retaining the legacy role's wire and storage identity.
    #[allow(
        non_upper_case_globals,
        reason = "variant-style alias preserves the public ModifyRoles variant"
    )]
    pub const Admin: Self = Self::ModifyRoles;
}

#[derive(Debug)]
#[near(serializers = [borsh])]
pub struct RedStoneAdapter {
    pub config: Config,
    feeds: IterableMap<FeedId, FeedData>,
}

impl RedStoneAdapter {
    pub fn new(prefix: impl IntoStorageKey, config: Config) -> Self {
        Self {
            config,
            feeds: IterableMap::new(prefix),
        }
    }

    /// Retrieves fresh feed data from storage.
    ///
    /// # Errors
    ///
    /// - Feed does not exist.
    /// - [`RedStoneError`] (e.g. data too stale)
    pub fn feed_data<'a>(
        &'a self,
        feed_id: &FeedId,
        timestamp: Nanoseconds,
    ) -> Option<Result<&'a FeedData, RedStoneError>> {
        let f = self.feeds.get(feed_id)?;

        Some(
            verification::verify_data_staleness(
                f.write_timestamp.as_ms().into(),
                timestamp.into(),
                DATA_STALENESS,
            )
            .map(|()| f),
        )
    }

    fn update_feed(
        &mut self,
        is_trusted: bool,
        feed_id: &FeedId,
        feed_data: FeedData,
    ) -> Result<FeedData, RedStoneError> {
        let now = feed_data.write_timestamp.as_ms().into();
        let new_pkg = feed_data.package_timestamp.as_ms().into();

        let old = self.feeds.get(feed_id);
        let old_write = old.map(|d| d.write_timestamp.as_ms().into());
        let old_pkg = old.map(|d| d.package_timestamp.as_ms().into());

        if is_trusted {
            verification::verify_trusted_update(now, old_write, old_pkg, new_pkg)?;
        } else {
            let interval = self.config.min_interval_between_updates_ms.into();
            verification::verify_untrusted_update(now, old_write, interval, old_pkg, new_pkg)?;
        }

        self.feeds.insert(feed_id.clone(), feed_data.clone());

        Ok(feed_data)
    }

    /// Validates a payload and extracts feed values.
    ///
    /// # Errors
    ///
    /// - [`RedStoneError`]
    pub fn validate_payload(
        &self,
        feed_ids: &[FeedId],
        payload: &[u8],
        timestamp: Nanoseconds,
    ) -> Result<ValidatedPayload, RedStoneError> {
        let feed_ids = feed_ids
            .iter()
            .map(|id| id.as_bytes().to_vec().into())
            .collect();

        let mut config = self
            .config
            .redstone_config::<StdEnv>((), feed_ids, timestamp.into())?;
        process_payload(&mut config, payload.to_vec())
    }

    /// Validates prices given a payload. For pull-style usage (payload is
    /// attached to original transaction). Does not write to storage.
    ///
    /// # Errors
    ///
    /// - Feed ID is unknown or missing from payload.
    /// - [`RedStoneError`]
    pub fn get_prices(
        &self,
        feed_ids: &[FeedId],
        payload: &[u8],
        timestamp: Nanoseconds,
    ) -> Result<GetPrices, RedStoneError> {
        let ValidatedPayload { timestamp, values } =
            self.validate_payload(feed_ids, payload, timestamp)?;

        Ok(GetPrices {
            timestamp: timestamp.into(),
            prices: values
                .into_iter()
                .map(|f| {
                    let value = U256::from_big_endian(f.value.as_be_bytes()).into();
                    (f.feed.into(), value)
                })
                .collect(),
        })
    }

    /// Write price data to storage.
    ///
    /// # Errors
    ///
    /// - [`RedStoneError`]
    pub fn write_prices(
        &mut self,
        is_trusted: bool,
        payload: ValidatedPayload,
        timestamp: Nanoseconds,
    ) -> Vec<(FeedId, Result<FeedData, RedStoneError>)> {
        payload
            .values
            .into_iter()
            .map(|FeedValue { feed, value }| {
                let feed_id: super::FeedId = feed.into();
                let feed_data = FeedData {
                    price: U256::from_big_endian(value.as_be_bytes()).into(),
                    package_timestamp: payload.timestamp.into(),
                    write_timestamp: timestamp,
                };
                let update = self.update_feed(is_trusted, &feed_id, feed_data);

                (feed_id, update)
            })
            .collect()
    }
}

#[allow(clippy::cast_sign_loss)]
#[cfg(test)]
#[path = "../../../tests/inline/oracle/redstone/adapter.rs"]
mod tests;
