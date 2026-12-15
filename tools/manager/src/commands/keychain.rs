//! Signing keys held in the OS keychain, under the entries near-cli-rs writes.
//!
//! near-api's `KeystoreSigner` reads the keychain once per key while searching
//! and again on every signature, each a potential OS prompt. This reads one
//! secret, once, and leaves signing to an in-memory signer.

use anyhow::Context as _;
use near_account_id::AccountId;
use near_api::{signer::AccountKeyPair, NetworkConfig, PublicKey, SecretKey};
use templar_gateway_client::Client;
use templar_gateway_methods_spec::account::{AccessKeyPermission, ListFullAccessKeyHandles};

/// The secret of the first of `account_id`'s full access keys, in on-chain
/// order, that the keychain holds for `network`.
pub(crate) async fn find_secret_key(
    account_id: &AccountId,
    network: &NetworkConfig,
    asserted: Option<PublicKey>,
) -> anyhow::Result<SecretKey> {
    let client = Client::builder(network.clone())
        .build()
        .context("build a gateway client to list access keys")?;
    // Explicit key: validate on-chain permission with the typed RPC.
    if let Some(public_key) = asserted {
        let key = client
            .read(templar_gateway_methods_spec::account::GetAccessKey {
                account_id: account_id.clone(),
                public_key: templar_gateway_types::primitive::PublicKey(public_key.clone()),
            })
            .await
            .with_context(|| format!("check {public_key} on {account_id}"))?;
        if key.permission != AccessKeyPermission::FullAccess {
            anyhow::bail!("{public_key} is not a full access key on {account_id}");
        }
        if let Some(secret_key) =
            read_secret_key(&network.network_name, account_id, public_key.clone()).await?
        {
            return Ok(secret_key);
        }
        anyhow::bail!(
            "the keychain holds no entry for {account_id}:{public_key}"
        );
    }

    // No asserted key: read raw handles so ML-DSA hashes survive. Typed
    // ListAccessKeys silently drops them.
    let handles = client
        .read(ListFullAccessKeyHandles {
            account_id: account_id.clone(),
        })
        .await
        .with_context(|| format!("list {account_id}'s full access key handles"))?;
    for handle in &handles {
        if handle.starts_with("ml-dsa-65-hash:") {
            if let Some(secret_key) =
                read_handle_secret_key(&network.network_name, account_id, handle).await?
            {
                return Ok(secret_key);
            }
            continue;
        }
        let public_key: PublicKey = match handle.parse() {
            Ok(key) => key,
            Err(_) => continue,
        };
        let key = client
            .read(templar_gateway_methods_spec::account::GetAccessKey {
                account_id: account_id.clone(),
                public_key: templar_gateway_types::primitive::PublicKey(public_key.clone()),
            })
            .await
            .with_context(|| format!("check {public_key} on {account_id}"))?;
        if key.permission != AccessKeyPermission::FullAccess {
            continue;
        }
        if let Some(secret_key) =
            read_secret_key(&network.network_name, account_id, public_key).await?
        {
            return Ok(secret_key);
        }
    }
    anyhow::bail!(
        "the keychain holds none of {account_id}'s {} full access key(s) for {}",
        handles.len(),
        network.network_name,
    )
}

/// The near-cli-rs entry for one key. near-api reads the same entries; the
/// tests pin the two together.
fn entry_name(public_key: &PublicKey) -> String {
    let text = public_key.to_string();
    match text.strip_prefix("ml-dsa-65:") {
        Some(encoded) => {
            use sha3::Digest as _;
            let mut hasher = sha3::Sha3_256::new();
            // Domain tag near-cli-rs/near-crypto use for on-chain handles.
            hasher.update(b"near:ml-dsa-65-pubkey-hash:v1");
            hasher.update(
                bs58::decode(encoded)
                    .into_vec()
                    .expect("valid base58 public key"),
            );
            format!(
                "ml-dsa-65-hash:{}",
                bs58::encode(hasher.finalize()).into_string()
            )
        }
        None => text,
    }
}

fn entry_for_name(
    network_name: &str,
    account_id: &AccountId,
    name: &str,
) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(
        &format!("near-{network_name}-{account_id}"),
        &format!("{account_id}:{name}"),
    )
}

fn entry(
    network_name: &str,
    account_id: &AccountId,
    public_key: &PublicKey,
) -> keyring::Result<keyring::Entry> {
    entry_for_name(network_name, account_id, &entry_name(public_key))
}

/// Read an entry named by an on-chain `ml-dsa-65-hash:` handle and verify the
/// stored key hashes back to that exact handle.
async fn read_handle_secret_key(
    network_name: &str,
    account_id: &AccountId,
    handle: &str,
) -> anyhow::Result<Option<SecretKey>> {
    let entry = entry_for_name(network_name, account_id, handle)
        .with_context(|| format!("open the keychain entry for {account_id}:{handle}"))?;
    let stored = tokio::task::spawn_blocking(move || entry.get_password())
        .await
        .context("join the keychain read")?;
    let stored = match stored {
        Ok(stored) => stored,
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("read the keychain entry for {account_id}:{handle}")
            })
        }
    };
    let pair: AccountKeyPair = serde_json::from_str(&stored).map_err(|_| {
        anyhow::anyhow!("the keychain entry for {account_id}:{handle} is not a NEAR key pair")
    })?;
    anyhow::ensure!(
        entry_name(&pair.private_key.public_key()) == handle,
        "the keychain entry for {account_id}:{handle} holds a different key",
    );
    Ok(Some(pair.private_key))
}

/// `None` when no entry exists; any other keychain failure, such as a denied
/// prompt, is an error rather than a miss.
async fn read_secret_key(
    network_name: &str,
    account_id: &AccountId,
    public_key: PublicKey,
) -> anyhow::Result<Option<SecretKey>> {
    let entry = entry(network_name, account_id, &public_key)
        .with_context(|| format!("open the keychain entry for {account_id}:{public_key}"))?;
    // Blocks on the OS prompt when the keychain is locked.
    let stored = tokio::task::spawn_blocking(move || entry.get_password())
        .await
        .context("join the keychain read")?;
    let stored = match stored {
        Ok(stored) => stored,
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("read the keychain entry for {account_id}:{public_key}"))
        }
    };

    // The serde error may quote the stored text, so it never reaches the message.
    let pair: AccountKeyPair = serde_json::from_str(&stored).map_err(|_| {
        anyhow::anyhow!("the keychain entry for {account_id}:{public_key} is not a NEAR key pair")
    })?;
    anyhow::ensure!(
        pair.private_key.public_key() == public_key,
        "the keychain entry for {account_id}:{public_key} holds a different key",
    );
    Ok(Some(pair.private_key))
}

#[cfg(test)]
mod tests {
    use std::{
        any::Any,
        collections::HashMap,
        sync::{Arc, Mutex, Once},
    };

    use keyring::credential::{Credential, CredentialApi, CredentialBuilderApi};
    use near_api::signer::{keystore::KeystoreSigner, SignerTrait as _};
    use near_api::types::crypto::secret_key::MlDsa65SecretKey;

    use super::*;

    type Entries = Arc<Mutex<HashMap<(String, String), Vec<u8>>>>;

    /// keyring's own mock gives every `Entry` private storage, so nothing
    /// written through one entry is visible to another of the same name.
    #[derive(Default)]
    struct SharedStore(Entries);

    struct SharedCredential {
        entries: Entries,
        name: (String, String),
    }

    impl CredentialBuilderApi for SharedStore {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            user: &str,
        ) -> keyring::Result<Box<Credential>> {
            Ok(Box::new(SharedCredential {
                entries: Arc::clone(&self.0),
                name: (service.to_owned(), user.to_owned()),
            }))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    impl CredentialApi for SharedCredential {
        fn set_secret(&self, secret: &[u8]) -> keyring::Result<()> {
            self.entries
                .lock()
                .expect("store lock")
                .insert(self.name.clone(), secret.to_vec());
            Ok(())
        }

        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            self.entries
                .lock()
                .expect("store lock")
                .get(&self.name)
                .cloned()
                .ok_or(keyring::Error::NoEntry)
        }

        fn delete_credential(&self) -> keyring::Result<()> {
            self.entries
                .lock()
                .expect("store lock")
                .remove(&self.name)
                .map(drop)
                .ok_or(keyring::Error::NoEntry)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    /// Process-wide, so each test stores under its own account id.
    fn use_shared_store() {
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| {
            keyring::set_default_credential_builder(Box::new(SharedStore::default()));
        });
    }

    fn generated_secret_key() -> SecretKey {
        near_api::signer::generate_secret_key().expect("generate a key")
    }

    fn store(network_name: &str, account_id: &AccountId, secret_key: &SecretKey) {
        let pair = AccountKeyPair {
            public_key: secret_key.public_key(),
            private_key: secret_key.clone(),
        };
        entry(network_name, account_id, &secret_key.public_key())
            .expect("open entry")
            .set_password(&serde_json::to_string(&pair).expect("serialize key pair"))
            .expect("store key pair");
    }

    /// Breaks when near-api stops reading the entries this module reads, which
    /// would leave keys stored by near-cli-rs unreachable here.
    #[rstest::rstest]
    #[case::mainnet("mainnet")]
    #[case::testnet("testnet")]
    #[tokio::test]
    async fn near_api_reads_the_entry_this_module_reads(#[case] network_name: &str) {
        use_shared_store();
        let account_id: AccountId = format!("convention.{network_name}")
            .parse()
            .expect("valid account");
        let secret_key = generated_secret_key();
        store(network_name, &account_id, &secret_key);

        let read_by_near_api = KeystoreSigner::new_with_pubkey(secret_key.public_key())
            .get_secret_key(&account_id, secret_key.public_key())
            .await
            .expect("near-api finds the entry");

        assert_eq!(read_by_near_api, secret_key);
    }

    #[tokio::test]
    async fn reads_a_stored_key() {
        use_shared_store();
        let account_id: AccountId = "stored.testnet".parse().expect("valid account");
        let secret_key = generated_secret_key();
        store("testnet", &account_id, &secret_key);

        let read = read_secret_key("testnet", &account_id, secret_key.public_key())
            .await
            .expect("readable");

        assert_eq!(read, Some(secret_key));
    }

    #[test]
    fn ml_dsa_entry_uses_on_chain_handle_domain_tag() {
        let public_key =
            SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[7; 32])).public_key();
        let encoded = public_key
            .to_string()
            .strip_prefix("ml-dsa-65:")
            .expect("ML-DSA-65 key")
            .to_owned();
        let untagged = {
            use sha3::Digest as _;
            let mut hasher = sha3::Sha3_256::new();
            hasher.update(bs58::decode(&encoded).into_vec().expect("valid base58 key"));
            format!(
                "ml-dsa-65-hash:{}",
                bs58::encode(hasher.finalize()).into_string()
            )
        };
        let name = entry_name(&public_key);
        assert!(name.starts_with("ml-dsa-65-hash:"));
        assert_ne!(name, untagged);
    }

    #[tokio::test]
    async fn reads_an_ml_dsa_key_by_on_chain_handle() {
        use_shared_store();
        let account_id: AccountId = "pqc-handle.testnet".parse().expect("valid account");
        let secret_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[9; 32]));
        let handle = entry_name(&secret_key.public_key());
        store("testnet", &account_id, &secret_key);

        let read = read_handle_secret_key("testnet", &account_id, &handle)
            .await
            .expect("readable")
            .expect("present");
        assert_eq!(read, secret_key);
    }

    #[tokio::test]
    async fn handle_entry_holding_another_key_is_rejected_without_secret() {
        use_shared_store();
        let account_id: AccountId = "pqc-mismatch.testnet".parse().expect("valid account");
        let expected = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[10; 32]));
        let held = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[11; 32]));
        let handle = entry_name(&expected.public_key());
        let pair = AccountKeyPair {
            public_key: held.public_key(),
            private_key: held.clone(),
        };
        entry_for_name("testnet", &account_id, &handle)
            .expect("open entry")
            .set_password(&serde_json::to_string(&pair).expect("serialize"))
            .expect("store");

        let error = format!("{:#}", read_handle_secret_key("testnet", &account_id, &handle).await.expect_err("mismatch"));
        assert!(error.contains("holds a different key"), "{error}");
        assert!(!error.contains(&held.to_string()), "{error}");
    }

    #[tokio::test]
    async fn renders_a_handle_as_public_key_without_secret() {
        use_shared_store();
        let account_id: AccountId = "pqc-missing.testnet".parse().expect("valid account");
        let handle = "ml-dsa-65-hash:missing";
        assert_eq!(read_handle_secret_key("testnet", &account_id, handle).await.expect("miss"), None);
    }

    #[tokio::test]
    async fn reads_a_stored_ml_dsa_key() {
        use_shared_store();
        let account_id: AccountId = "pqc-stored.testnet".parse().expect("valid account");
        let secret_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[7; 32]));
        store("testnet", &account_id, &secret_key);

        let read = read_secret_key("testnet", &account_id, secret_key.public_key())
            .await
            .expect("readable")
            .expect("present");

        assert_eq!(read, secret_key);
        assert!(matches!(read, SecretKey::MLDSA65(_)));
    }

    #[tokio::test]
    async fn a_missing_entry_is_a_miss_not_an_error() {
        use_shared_store();
        let account_id: AccountId = "missing.testnet".parse().expect("valid account");
        let secret_key = generated_secret_key();
        store("mainnet", &account_id, &secret_key);

        let read = read_secret_key("testnet", &account_id, secret_key.public_key())
            .await
            .expect("a miss is not an error");

        assert_eq!(read, None, "another network's entry must not match");
    }

    #[tokio::test]
    async fn an_entry_holding_another_key_is_rejected() {
        use_shared_store();
        let account_id: AccountId = "mismatch.testnet".parse().expect("valid account");
        let expected = generated_secret_key();
        let held = AccountKeyPair {
            public_key: expected.public_key(),
            private_key: generated_secret_key(),
        };
        entry("testnet", &account_id, &expected.public_key())
            .expect("open entry")
            .set_password(&serde_json::to_string(&held).expect("serialize key pair"))
            .expect("store key pair");

        let error = read_secret_key("testnet", &account_id, expected.public_key())
            .await
            .expect_err("signing with it would fail on chain")
            .to_string();

        assert!(error.contains("holds a different key"), "{error}");
    }

    #[tokio::test]
    async fn a_malformed_entry_is_not_echoed() {
        use_shared_store();
        let account_id: AccountId = "malformed.testnet".parse().expect("valid account");
        let public_key = generated_secret_key().public_key();
        let stored = r#"{"public_key":"x","private_key":"ed25519:leaked"}"#;
        entry("testnet", &account_id, &public_key)
            .expect("open entry")
            .set_password(stored)
            .expect("store garbage");

        let error = format!(
            "{:#}",
            read_secret_key("testnet", &account_id, public_key)
                .await
                .expect_err("not a key pair")
        );

        assert!(error.contains("not a NEAR key pair"), "{error}");
        assert!(!error.contains("leaked"), "{error}");
    }
}
