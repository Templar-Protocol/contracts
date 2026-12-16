#![allow(clippy::needless_pass_by_value)]

use std::ops::{Deref, DerefMut};

use near_sdk::{
    env,
    json_types::{U128, U64},
    near, require, PanicOnDefault, Promise,
};

use templar_common::{
    contract::list,
    versioned_state::{impl_versioned_state, StateVersion as _, VersionedState},
};
use templar_universal_account::{
    state, transaction::Transaction, ExecuteArgs, KeyId, KeyParameters, PayloadExecutionParameters,
};

type State = state::V2;

#[derive(PanicOnDefault)]
#[near(contract_state)]
pub struct Contract(pub VersionedState<State>);
impl_versioned_state!(Contract, State, state::Migration);

impl Deref for Contract {
    type Target = State;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Contract {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Chains each [`Transaction`] sequentially with [`Promise::then`] and returns
/// only the final promise.
///
/// Chaining enforces execution order without making later receipts conditional
/// on earlier success: if an intermediate receipt fails, later receipts still
/// execute, previously succeeded receipts are not rolled back, and the returned
/// promise reflects only the final receipt's outcome.
///
/// # Panics
///
/// - If the transaction list, an action list, or a method name is empty.
fn transactions_to_promise(transactions: &[Transaction]) -> Promise {
    for transaction in transactions {
        transaction.validate();
    }

    let mut promise = transactions[0].to_promise();

    for transaction in &transactions[1..] {
        promise = promise.then(transaction.to_promise());
    }

    promise
}

#[near]
impl Contract {
    /// Initializes the universal account with its initial controller `key` and
    /// `chain_id`, and optionally schedules `execute` transactions.
    ///
    /// **Non-atomic initialization actions:** Any transactions supplied in
    /// `execute` run asynchronously in separate receipts. `as_return()`
    /// propagates the final deferred receipt's status without making those
    /// receipts atomic with `new`: if a deferred transaction fails, the overall
    /// call may report failure while the contract state and `key` are already
    /// persisted and `new` cannot be re-invoked. Recovery then requires a
    /// subsequent signed `execute` call. Inspect every receipt: a successful
    /// final receipt can mask earlier failures.
    ///
    /// **Account recreation warning:** Do not recreate or fund a deleted or
    /// previously compromised account ID until all receipts dispatched by the
    /// prior account lifetime have resolved (at least past NEAR's 200-block
    /// yield timeout); pending self-receipts — including native actions such as
    /// `AddFullAccessKey` — survive account deletion and can execute against a
    /// recreated same-ID account.
    #[init]
    pub fn new(key: KeyId, chain_id: U128, execute: Option<Box<[Transaction]>>) -> Self {
        let mut self_ = Self(State::new(chain_id.0));

        self_.add_key(key);

        if let Some(transactions) = execute.filter(|e| !e.is_empty()) {
            transactions_to_promise(&transactions).as_return().detach();
        }

        self_
    }

    fn payload_execution_parameters(&self, k: &KeyParameters) -> PayloadExecutionParameters {
        PayloadExecutionParameters::builder(self.chain_id)
            .with_key_parameters(*k)
            .verifying_contract(env::current_account_id())
            .build_salt()
    }

    pub fn get_key(&self, key: KeyId) -> Option<PayloadExecutionParameters> {
        let k = self.keys.get(&key)?;
        Some(self.payload_execution_parameters(k))
    }

    pub fn list_keys(&self, offset: Option<u32>, count: Option<u32>) -> Vec<&KeyId> {
        list(self.keys.keys(), offset, count)
    }

    #[private]
    pub fn add_key(&mut self, key: KeyId) {
        require!(
            !key.is_weak(),
            "Weak low-order Ed25519 public key is not allowed",
        );
        let index = self.next_key_index;
        self.next_key_index += 1;
        self.keys.insert(
            key.clone(),
            KeyParameters {
                block_height: U64(env::block_height()),
                index: U64(index),
                nonce: U64(0),
            },
        );
        templar_universal_account::Event::KeyAdded { key }.emit();
    }

    #[private]
    pub fn remove_key(&mut self, key: KeyId) {
        require!(
            self.keys.len() > 1,
            "Cannot remove last key using this function",
        );
        if self.keys.remove(&key).is_some() {
            templar_universal_account::Event::KeyRemoved { key }.emit();
        }
    }

    /// Authenticates a signed transaction batch, advances the signing key's
    /// nonce, and dispatches each transaction in order.
    ///
    /// **Batch failure semantics:** Transactions are chained with
    /// [`Promise::then`], which guarantees execution order only. Earlier
    /// receipt failures do not prevent later receipts from running, earlier
    /// succeeded receipts are never rolled back, and the returned promise
    /// reports only the final receipt's outcome — callers must inspect every
    /// receipt outcome rather than relying solely on the terminal result.
    ///
    /// **Weighted gas (`FunctionCallWeight`):** `execute` is permissionless, so
    /// the submitter chooses the enclosing prepaid gas budget. Any gas
    /// distributed via `FunctionCallWeight` depends on unused enclosing gas and
    /// can be starved to near-zero by a submitter while still consuming the
    /// signed nonce and running subsequent transactions. Signers must attach
    /// enough static `gas` for each call to succeed independently and treat
    /// `weight` strictly as optional execution headroom.
    pub fn execute(&mut self, args: ExecuteArgs<Box<[Transaction]>>) -> Promise {
        require!(
            !args.message_unchecked().is_empty(),
            "Transaction list is empty",
        );

        let key = args.key_id();
        let Some(key_entry) = self.keys.get(&key) else {
            templar_common::panic_with_message("Key does not exist")
        };
        let next_key_entry = key_entry.next();

        let execution_parameters = self.payload_execution_parameters(&next_key_entry);
        let transactions = args
            .verify(&execution_parameters, |_| true)
            .unwrap_or_else(|e| templar_common::panic_with_message(&e.to_string()));

        // Preflight the whole batch before changing state. The SDK schedules lazily
        // on drop, so consumers must still ignore logs from failed receipts.
        let promise = transactions_to_promise(&transactions);
        *self
            .keys
            .get_mut(&key)
            .expect("authenticated key must remain stored") = next_key_entry;

        templar_universal_account::Event::NonceExecution {
            key,
            nonce: next_key_entry.nonce,
        }
        .emit();

        promise
    }
}

#[cfg(target_arch = "wasm32")]
mod custom_getrandom {
    #![allow(clippy::no_mangle_with_rust_abi)]

    use getrandom::{register_custom_getrandom, Error};
    use near_sdk::env;

    register_custom_getrandom!(custom_getrandom);

    #[allow(clippy::unnecessary_wraps)]
    pub fn custom_getrandom(buf: &mut [u8]) -> Result<(), Error> {
        buf.copy_from_slice(&env::random_seed_array());
        Ok(())
    }
}
