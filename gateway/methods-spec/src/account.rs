use near_account_id::AccountId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use templar_gateway_macros::MethodSpec;
use templar_gateway_types::{primitive::PublicKey, Base64Bytes, ContractMethodName, NearToken};

/// Get chain state for a NEAR account.
///
/// Returns balances, storage usage, and contract hash information for the
/// requested account.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(read = "account.get", output = GetResult)]
pub struct Get {
    pub account_id: AccountId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GetResult {
    pub amount: NearToken,
    pub locked: NearToken,
    pub code_hash: String,
    pub storage_usage: u64,
    pub global_contract_hash: Option<String>,
    pub global_contract_account_id: Option<AccountId>,
}

/// Fetch the deployed WASM bytes of a locally deployed contract.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(read = "account.getCode", output = Base64Bytes)]
pub struct GetCode {
    pub account_id: AccountId,
}

/// List contract storage entries whose raw keys begin with `prefix`.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(read = "account.viewState", output = Vec<StateEntry>)]
pub struct ViewState {
    pub account_id: AccountId,
    pub prefix: Base64Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StateEntry {
    pub key: Base64Bytes,
    pub value: Base64Bytes,
}

/// Get an access key's nonce and permission scope for an account.
///
/// Mirrors NEAR's `view_access_key`: returns the key's current `nonce` (for
/// building the next transaction/meta-transaction) and its permission scope.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(read = "account.getAccessKey", output = GetAccessKeyResult)]
pub struct GetAccessKey {
    pub account_id: AccountId,
    pub public_key: PublicKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GetAccessKeyResult {
    pub nonce: u64,
    pub permission: AccessKeyPermission,
}

/// List every access key on an account with its nonce and permission scope.
///
/// Mirrors NEAR's `view_access_key_list`, in the order the chain returns them.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(read = "account.listAccessKeys", output = Vec<AccessKeyEntry>)]
pub struct ListAccessKeys {
    pub account_id: AccountId,
}

/// Raw full-access handles exactly as `view_access_key_list` returns them.
/// ML-DSA keys arrive as `ml-dsa-65-hash:` handles, which typed `PublicKey`
/// parsing drops; `near-api`'s list call therefore cannot see them.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(read = "account.listFullAccessKeyHandles", output = Vec<String>)]
pub struct ListFullAccessKeyHandles {
    pub account_id: AccountId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccessKeyEntry {
    pub public_key: PublicKey,
    pub nonce: u64,
    pub permission: AccessKeyPermission,
}

/// An access key's permission scope, in NEAR's own JSON encoding so a
/// `getAccessKey` result can be fed back to `addKey` unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum AccessKeyPermission {
    /// Full access to the account.
    FullAccess,
    /// Restricted to function calls against `receiver_id`, optionally limited to
    /// `method_names` and a gas `allowance` (the remaining budget when read, the
    /// initial one when installed).
    FunctionCall {
        allowance: Option<NearToken>,
        receiver_id: AccountId,
        method_names: Vec<ContractMethodName>,
    },
}

/// Add an access key to the signing account.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(write = "account.addKey")]
pub struct AddKey {
    pub public_key: PublicKey,
    pub permission: AccessKeyPermission,
}

/// Delete an access key from the signing account.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(write = "account.deleteKey")]
pub struct DeleteKey {
    pub public_key: PublicKey,
}

/// Delete a managed account and send remaining funds to a beneficiary.
#[derive(MethodSpec, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[method(write = "account.delete")]
pub struct Delete {
    pub beneficiary_id: AccountId,
}
