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
    /// with account initialization: if a deferred transaction fails, the
    /// overall call reports failure while the contract remains initialized with
    /// `key` stored, requiring a follow-up `execute` call for recovery.
    pub execute: Option<Vec<crate::transaction::Transaction>>,
}
