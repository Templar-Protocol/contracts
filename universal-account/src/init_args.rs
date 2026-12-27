use near_sdk::near;

use crate::KeyId;

#[derive(Debug, Clone)]
#[near(serializers = [borsh, json])]
pub struct InitArgs {
    pub key: KeyId,
    pub chain_id: near_sdk::json_types::U128,
    /// Optional initialization transactions scheduled asynchronously after
    /// state and `key` are persisted by `new`.
    ///
    /// These transactions execute in separate receipts and are **not** atomic
    /// with account initialization. The constructor returns their final promise,
    /// so its outcome reflects the last receipt, but a failure does not roll back
    /// the initialized account or any earlier successful receipt. Inspect every
    /// receipt even when the final one succeeds.
    pub execute: Option<Vec<crate::transaction::Transaction>>,
}
