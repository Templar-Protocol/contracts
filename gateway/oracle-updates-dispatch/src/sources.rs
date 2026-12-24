//! In-process oracle payload source configuration and the layered context an
//! oracle-updates client/dispatch plans against.

use templar_gateway_core::{GatewayContext, GatewayContextBuilder, GatewayResult};

use crate::{
    GatewayContextBuilderOracleExt as _, LazerSourceConfig, RedStoneSourceConfig, WithLazerSource,
    WithPythSource, WithRedStoneSource,
};

/// The layered gateway context: the base context plus the in-process Pyth,
/// RedStone, and Lazer payload sources.
pub type OracleUpdatesContext = WithLazerSource<WithRedStoneSource<WithPythSource<GatewayContext>>>;

/// Configuration for the in-process oracle payload sources fetched from when
/// planning `oracle.*` updates.
#[derive(Debug, Clone)]
pub struct OracleSourceConfig {
    /// Pyth Hermes API URL.
    pub pyth_hermes_url: url::Url,
    /// RedStone bridge source configuration.
    pub redstone: RedStoneSourceConfig,
    /// Pyth Pro/Lazer websocket source configuration.
    pub lazer: LazerSourceConfig,
}

/// Layer the in-process payload sources onto `base`, producing the context an
/// oracle-updates client plans against. Layering onto a clone of an existing
/// base context lets the methods and oracle-updates clients share the same
/// `Arc`-backed NEAR read cache.
pub fn build_oracle_updates_context(
    base: GatewayContext,
    sources: OracleSourceConfig,
) -> GatewayResult<OracleUpdatesContext> {
    Ok(GatewayContextBuilder::new(base)
        .with_pyth_source(sources.pyth_hermes_url)
        .with_redstone_source(&sources.redstone)?
        .with_lazer_source(sources.lazer)
        .build())
}

#[cfg(feature = "clap")]
pub use args::{LazerSourceArgs, OracleSourceArgs, PythSourceArgs, RedStoneSourceArgs};

#[cfg(feature = "clap")]
mod args {
    use std::{path::PathBuf, time::Duration};

    use clap::Args;
    use templar_gateway_core::RedactedString;
    use url::Url;

    use super::OracleSourceConfig;
    use crate::{LazerSourceConfig, LazerSubscriptionConfig, RedStoneSourceConfig};

    /// CLI surface for the in-process Pyth Hermes payload source.
    #[derive(Args, Debug, Clone)]
    pub struct PythSourceArgs {
        /// Pyth Hermes API URL. Defaults to Pyth's public endpoint for the network
        /// the consumer targets.
        /// See: <https://docs.pyth.network/price-feeds/core/api-reference>
        #[arg(long = "pyth-hermes-url", env = "PYTH_HERMES_URL")]
        pub pyth_hermes_url: Option<Url>,
    }

    impl PythSourceArgs {
        /// The configured endpoint, or `default` when `--pyth-hermes-url` is unset.
        /// `default` must match the network the caller submits updates to, as
        /// `Network::hermes_url` returns.
        #[must_use]
        pub fn hermes_url(&self, default: Url) -> Url {
            self.pyth_hermes_url.clone().unwrap_or(default)
        }
    }

    /// CLI surface for the in-process RedStone bridge payload source.
    #[derive(Args, Debug, Clone)]
    pub struct RedStoneSourceArgs {
        /// Path to the Node.js interpreter (or equivalent) that runs the RedStone bridge.
        #[arg(
            long = "redstone-node-path",
            env = "REDSTONE_NODE_PATH",
            default_value = "node"
        )]
        pub redstone_node_path: PathBuf,

        /// API key for RedStone's authenticated oracle gateway.
        ///
        /// Optional at parse time so a consumer that never builds a RedStone source needn't
        /// supply it; [`RedStoneSourceArgs::build`] rejects its absence.
        #[arg(long = "redstone-api-key", env = "REDSTONE_API_KEY")]
        pub redstone_api_key: Option<RedactedString>,
    }

    impl RedStoneSourceArgs {
        /// Validate and assemble the runtime [`RedStoneSourceConfig`].
        ///
        /// # Errors
        /// Returns an error when the API key is absent or blank.
        pub fn build(&self) -> anyhow::Result<RedStoneSourceConfig> {
            let api_key = self.redstone_api_key.clone().ok_or_else(|| {
                anyhow::anyhow!("missing --redstone-api-key (or REDSTONE_API_KEY)")
            })?;
            RedStoneSourceConfig::new(self.redstone_node_path.clone(), api_key)
                .map_err(anyhow::Error::from)
        }
    }

    /// CLI surface for the in-process Pyth Pro/Lazer websocket payload source.
    #[derive(Args, Debug, Clone)]
    pub struct LazerSourceArgs {
        /// Bearer token for Pyth Pro/Lazer websocket payload updates.
        ///
        /// Optional at parse time so a consumer that never builds a Lazer source needn't
        /// supply it; [`LazerSourceArgs::build`] rejects its absence.
        #[arg(long = "pyth-lazer-api-key", env = "PYTH_LAZER_API_KEY")]
        pub pyth_lazer_api_key: Option<RedactedString>,

        /// Pyth Pro/Lazer websocket endpoint. Configures one endpoint only; automatic
        /// multi-endpoint failover is not implemented.
        #[arg(
            long = "pyth-lazer-ws-url",
            env = "PYTH_LAZER_WS_URL",
            default_value = "wss://pyth-lazer-0.dourolabs.app/v1/stream"
        )]
        pub pyth_lazer_ws_url: Url,

        /// Pyth Pro/Lazer websocket channel. One of: "real_time", "fixed_rate@50ms",
        /// "fixed_rate@200ms", "fixed_rate@1000ms". Validated when the source is built.
        #[arg(
            long = "pyth-lazer-channel",
            env = "PYTH_LAZER_CHANNEL",
            default_value = "fixed_rate@200ms"
        )]
        pub pyth_lazer_channel: String,

        /// Maximum age, in milliseconds, for cached Pyth Pro/Lazer payloads.
        #[arg(
            long = "pyth-lazer-max-payload-age-ms",
            env = "PYTH_LAZER_MAX_PAYLOAD_AGE_MS",
            default_value = "5000"
        )]
        pub pyth_lazer_max_payload_age_ms: u64,
    }

    impl LazerSourceArgs {
        /// Validate and assemble the runtime [`LazerSourceConfig`].
        ///
        /// # Errors
        /// Returns an error when the API token is absent, or when the websocket
        /// configuration is invalid (empty token, non-`wss://` URL, unsupported channel,
        /// or zero payload age).
        pub fn build(&self) -> anyhow::Result<LazerSourceConfig> {
            let api_token = self.pyth_lazer_api_key.clone().ok_or_else(|| {
                anyhow::anyhow!("missing --pyth-lazer-api-key (or PYTH_LAZER_API_KEY)")
            })?;
            LazerSourceConfig::new(
                self.pyth_lazer_ws_url.clone(),
                &api_token,
                LazerSubscriptionConfig {
                    channel: self.pyth_lazer_channel.clone(),
                    max_payload_age: Duration::from_millis(self.pyth_lazer_max_payload_age_ms),
                },
            )
            .map_err(anyhow::Error::from)
        }
    }

    /// Every in-process oracle payload source at once. Flatten it into a consumer's
    /// `clap` configuration and call [`OracleSourceArgs::build`]; flatten a single
    /// member instead when only one source is reachable.
    #[derive(Args, Debug, Clone)]
    pub struct OracleSourceArgs {
        #[command(flatten)]
        pub pyth: PythSourceArgs,
        #[command(flatten)]
        pub redstone: RedStoneSourceArgs,
        #[command(flatten)]
        pub lazer: LazerSourceArgs,
    }

    impl OracleSourceArgs {
        /// Validate and assemble the runtime [`OracleSourceConfig`], falling back to
        /// `hermes_default` when `--pyth-hermes-url` is unset — see
        /// [`PythSourceArgs::hermes_url`].
        ///
        /// # Errors
        /// Returns an error if the RedStone or Lazer configuration is invalid — see
        /// [`RedStoneSourceArgs::build`] and [`LazerSourceArgs::build`].
        pub fn build(&self, hermes_default: Url) -> anyhow::Result<OracleSourceConfig> {
            Ok(OracleSourceConfig {
                pyth_hermes_url: self.pyth.hermes_url(hermes_default),
                redstone: self.redstone.build()?,
                lazer: self.lazer.build()?,
            })
        }
    }
}
