//! Signing keys held in the OS keychain, under the entries near-cli-rs writes.
//!
//! near-api's `KeystoreSigner` reads the keychain once per key while searching
//! and again on every signature, each a potential OS prompt. This reads one
//! secret, once, and leaves signing to an in-memory signer.

use std::{fmt, str::FromStr, time::Duration};

use anyhow::{anyhow, bail, Context as _};
use near_account_id::AccountId;
use near_api::{
    signer::AccountKeyPair,
    types::{AccessKey, AccessKeyPermission as NearAccessKeyPermission, CryptoHash},
    NetworkConfig, PublicKey, RPCEndpoint, SecretKey,
};
use serde::{Deserialize, Serialize};
use sha3::Digest as _;
use templar_gateway_client::Client;
use templar_gateway_methods_spec::account::{AccessKeyPermission, GetAccessKey};
use zeroize::Zeroizing;

const ML_DSA_65_HASH_PREFIX: &str = "ml-dsa-65-hash:";
const ML_DSA_65_HASH_DOMAIN_TAG: &[u8] = b"near:ml-dsa-65-pubkey-hash:v1";
const ML_DSA_65_HASH_LENGTH: usize = 32;
const RPC_TIMEOUT: Duration = Duration::from_secs(15);

/// On-trie access-key identifier returned by NEAR `view_access_key_list` and
/// used by `near-cli-rs` as the OS keychain entry name.
///
/// Mirrors `near-crypto`'s `PublicKeyHandle`: ED25519 and SECP256K1 keys are
/// stored verbatim, while ML-DSA-65 keys are stored as their domain-separated
/// SHA3-256 digest (`ml-dsa-65-hash:<base58>`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum AccessKeyHandle {
    Classical(PublicKey),
    MlDsa65([u8; ML_DSA_65_HASH_LENGTH]),
}

impl AccessKeyHandle {
    /// Derive the canonical on-trie / keychain handle for `public_key`.
    pub(crate) fn from_public_key(public_key: &PublicKey) -> Self {
        match public_key {
            PublicKey::ED25519(_) | PublicKey::SECP256K1(_) => Self::Classical(public_key.clone()),
            PublicKey::MLDSA65(key) => {
                let mut hasher = sha3::Sha3_256::new();
                hasher.update(ML_DSA_65_HASH_DOMAIN_TAG);
                hasher.update(&key.0[..]);
                let mut hash = [0u8; ML_DSA_65_HASH_LENGTH];
                hash.copy_from_slice(&hasher.finalize());
                Self::MlDsa65(hash)
            }
        }
    }

    /// Length in bytes of this handle's on-trie Borsh encoding (1-byte tag +
    /// raw handle bytes), matching `near_crypto::PublicKeyHandle::trie_id_len`.
    pub(crate) const fn trie_id_len(&self) -> usize {
        match self {
            Self::Classical(PublicKey::ED25519(_)) => 1 + 32,
            Self::Classical(PublicKey::SECP256K1(_)) => 1 + 64,
            Self::Classical(PublicKey::MLDSA65(_)) | Self::MlDsa65(_) => 1 + ML_DSA_65_HASH_LENGTH,
        }
    }
}

impl fmt::Display for AccessKeyHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Classical(public_key) => fmt::Display::fmt(public_key, f),
            Self::MlDsa65(hash) => write!(
                f,
                "{ML_DSA_65_HASH_PREFIX}{}",
                bs58::encode(hash).into_string()
            ),
        }
    }
}

impl Serialize for AccessKeyHandle {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl FromStr for AccessKeyHandle {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> anyhow::Result<Self> {
        if let Some(encoded) = value.strip_prefix(ML_DSA_65_HASH_PREFIX) {
            let mut buf = [0u8; ML_DSA_65_HASH_LENGTH];
            let len = bs58::decode(encoded)
                .onto(&mut buf[..])
                .map_err(|error| anyhow!("invalid `{ML_DSA_65_HASH_PREFIX}` handle: {error}"))?;
            anyhow::ensure!(
                len == ML_DSA_65_HASH_LENGTH,
                "invalid `{ML_DSA_65_HASH_PREFIX}` handle length: expected {ML_DSA_65_HASH_LENGTH} bytes, got {len}"
            );
            return Ok(Self::MlDsa65(buf));
        }

        if value
            .split_once(':')
            .is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case("ml-dsa-65"))
        {
            bail!(
                "full ML-DSA-65 public keys cannot appear as an access-key handle; expected `{ML_DSA_65_HASH_PREFIX}`"
            );
        }
        // Longest valid classical key (`secp256k1:` + 88 base58 chars) is 98 bytes.
        anyhow::ensure!(
            value.len() <= 128,
            "invalid access-key handle: exceeds maximum classical key length"
        );

        let public_key: PublicKey = value
            .parse()
            .map_err(|error| anyhow!("invalid access-key handle `{value}`: {error}"))?;
        match public_key {
            PublicKey::ED25519(_) | PublicKey::SECP256K1(_) => Ok(Self::Classical(public_key)),
            PublicKey::MLDSA65(_) => bail!(
                "full ML-DSA-65 public keys cannot appear as an access-key handle; expected `{ML_DSA_65_HASH_PREFIX}`"
            ),
        }
    }
}

/// Which block/finality to query in `view_access_key_list`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AccessKeyListTarget {
    Final,
    BlockHash(CryptoHash),
}

/// Decoded `view_access_key_list` response preserving `ml-dsa-65-hash:` handles.
#[derive(Debug, Clone)]
pub(crate) struct AccessKeyListPage {
    pub(crate) block_hash: CryptoHash,
    pub(crate) keys: Vec<(AccessKeyHandle, AccessKey)>,
}

/// Build an HTTP client for a NEAR RPC endpoint with sensitive API-key headers
/// redacted from debug logs.
pub(crate) fn rpc_client(endpoint: &RPCEndpoint) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(RPC_TIMEOUT)
        .timeout(RPC_TIMEOUT);
    if let Some(bearer_header) = &endpoint.bearer_header {
        let mut headers = reqwest::header::HeaderMap::new();
        let mut header = bearer_header
            .parse::<reqwest::header::HeaderValue>()
            .context("invalid RPC API key header")?;
        header.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, header.clone());
        headers.insert(
            reqwest::header::HeaderName::from_static("x-api-key"),
            header,
        );
        builder = builder.default_headers(headers);
    }
    builder.build().context("build NEAR RPC client")
}

#[derive(Serialize)]
struct AccessKeyListRequest<'a> {
    jsonrpc: &'static str,
    id: &'static str,
    method: &'static str,
    params: AccessKeyListParams<'a>,
}

#[derive(Serialize)]
struct AccessKeyListParams<'a> {
    request_type: &'static str,
    account_id: &'a AccountId,
    #[serde(skip_serializing_if = "Option::is_none")]
    finality: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    block_id: Option<CryptoHash>,
}

#[derive(Deserialize)]
struct AccessKeyListResponse {
    result: Option<AccessKeyListResult>,
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct AccessKeyListResult {
    block_hash: Option<CryptoHash>,
    keys: Option<Vec<RawAccessKeyEntry>>,
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct RawAccessKeyEntry {
    public_key: String,
    access_key: RawAccessKeyView,
}

#[derive(Deserialize)]
struct RawAccessKeyView {
    nonce: u64,
    permission: NearAccessKeyPermission,
}

/// Query NEAR `view_access_key_list` directly so `ml-dsa-65-hash:` handles are
/// preserved instead of being silently dropped by `near-api`'s typed handler.
pub(crate) async fn fetch_access_key_list(
    network: &NetworkConfig,
    account_id: &AccountId,
    target: AccessKeyListTarget,
) -> anyhow::Result<AccessKeyListPage> {
    let (finality, block_id) = match target {
        AccessKeyListTarget::Final => (Some("final"), None),
        AccessKeyListTarget::BlockHash(block_hash) => (None, Some(block_hash)),
    };
    let request = AccessKeyListRequest {
        jsonrpc: "2.0",
        id: "access-keys",
        method: "query",
        params: AccessKeyListParams {
            request_type: "view_access_key_list",
            account_id,
            finality,
            block_id,
        },
    };
    let mut last_error = None;
    for endpoint in &network.rpc_endpoints {
        let client = match rpc_client(endpoint) {
            Ok(client) => client,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        let attempts = usize::from(endpoint.retries).max(1);
        for attempt in 0..attempts {
            let response = async {
                let body: AccessKeyListResponse = client
                    .post(endpoint.url.clone())
                    .json(&request)
                    .send()
                    .await
                    .context("request access key list")?
                    .error_for_status()
                    .context("access key list RPC returned an HTTP error")?
                    .json()
                    .await
                    .context("decode access key list RPC response")?;
                if let Some(error) = body.error {
                    bail!("access key list RPC failed: {error}");
                }
                let result = body.result.context("access key list RPC omitted result")?;
                if let Some(error) = result.error {
                    bail!("access key list query failed: {error}");
                }
                let block_hash = result
                    .block_hash
                    .context("access key list RPC omitted result.block_hash")?;
                let raw_keys = result
                    .keys
                    .context("access key list RPC omitted result.keys")?;
                let keys = raw_keys
                    .into_iter()
                    .map(|entry| {
                        let handle: AccessKeyHandle = entry.public_key.parse()?;
                        let access_key = AccessKey {
                            nonce: entry.access_key.nonce.into(),
                            permission: entry.access_key.permission,
                        };
                        Ok((handle, access_key))
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?;
                Ok(AccessKeyListPage { block_hash, keys })
            }
            .await;
            match response {
                Ok(page) => return Ok(page),
                Err(error) => {
                    last_error = Some(error);
                    if attempt + 1 < attempts {
                        tokio::time::sleep(endpoint.get_sleep_duration(attempt)).await;
                    }
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("network has no RPC endpoint")))
}

/// The secret of the first of `account_id`'s full access keys, in on-chain
/// order, that the keychain holds for `network`.
pub(crate) async fn find_secret_key(
    account_id: &AccountId,
    network: &NetworkConfig,
    asserted: Option<PublicKey>,
) -> anyhow::Result<SecretKey> {
    // Explicit key: validate on-chain permission with the typed RPC.
    if let Some(public_key) = asserted {
        let handle = AccessKeyHandle::from_public_key(&public_key);
        let client = Client::builder(network.clone())
            .build()
            .context("build a gateway client to check the signing access key")?;
        let key = client
            .read(GetAccessKey {
                account_id: account_id.clone(),
                public_key: templar_gateway_types::primitive::PublicKey(public_key.clone()),
            })
            .await
            .with_context(|| format!("check {handle} on {account_id}"))?;
        if key.permission != AccessKeyPermission::FullAccess {
            bail!("{handle} is not a full access key on {account_id}");
        }
        if let Some(secret_key) =
            read_secret_key(&network.network_name, account_id, &public_key).await?
        {
            return Ok(secret_key);
        }
        bail!("the keychain holds no entry for {account_id}:{handle}");
    }

    // No asserted key: read raw handles at final state so ML-DSA hashes survive
    // without silently dropping them as near-api's typed `list_keys()` does.
    let page = fetch_access_key_list(network, account_id, AccessKeyListTarget::Final)
        .await
        .with_context(|| format!("list {account_id}'s access keys"))?;
    let full_access_handles = page
        .keys
        .into_iter()
        .filter(|(_, access)| matches!(access.permission, NearAccessKeyPermission::FullAccess))
        .map(|(handle, _)| handle)
        .collect::<Vec<_>>();

    for handle in &full_access_handles {
        if let Some(secret_key) =
            read_handle_secret_key(&network.network_name, account_id, handle).await?
        {
            return Ok(secret_key);
        }
    }
    bail!(
        "the keychain holds none of {account_id}'s {} full access key(s) for {}",
        full_access_handles.len(),
        network.network_name,
    )
}

/// The near-cli-rs entry for one key handle.
fn entry_for_handle(
    network_name: &str,
    account_id: &AccountId,
    handle: &AccessKeyHandle,
) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(
        &format!("near-{network_name}-{account_id}"),
        &format!("{account_id}:{handle}"),
    )
}

#[cfg(test)]
fn entry(
    network_name: &str,
    account_id: &AccountId,
    public_key: &PublicKey,
) -> keyring::Result<keyring::Entry> {
    entry_for_handle(
        network_name,
        account_id,
        &AccessKeyHandle::from_public_key(public_key),
    )
}

/// Read and parse one keychain entry, wiping the raw JSON payload on drop and
/// never quoting its contents in error messages.
async fn read_entry_key_pair(
    network_name: &str,
    account_id: &AccountId,
    handle: &AccessKeyHandle,
) -> anyhow::Result<Option<AccountKeyPair>> {
    let entry = entry_for_handle(network_name, account_id, handle)
        .with_context(|| format!("open the keychain entry for {account_id}:{handle}"))?;
    // Blocks on the OS prompt when the keychain is locked.
    let stored = tokio::task::spawn_blocking(move || entry.get_password())
        .await
        .context("join the keychain read")?;
    let stored = match stored {
        Ok(stored) => Zeroizing::new(stored),
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("read the keychain entry for {account_id}:{handle}"))
        }
    };

    // The serde error may quote the stored text, so it never reaches the message.
    let pair: AccountKeyPair = serde_json::from_str(stored.as_str()).map_err(|_| {
        anyhow!("the keychain entry for {account_id}:{handle} is not a NEAR key pair")
    })?;
    Ok(Some(pair))
}

/// Read an entry named by an on-chain handle and verify the stored private key
/// derives that exact handle.
async fn read_handle_secret_key(
    network_name: &str,
    account_id: &AccountId,
    handle: &AccessKeyHandle,
) -> anyhow::Result<Option<SecretKey>> {
    let Some(pair) = read_entry_key_pair(network_name, account_id, handle).await? else {
        return Ok(None);
    };
    anyhow::ensure!(
        AccessKeyHandle::from_public_key(&pair.private_key.public_key()) == *handle,
        "the keychain entry for {account_id}:{handle} holds a different key",
    );
    Ok(Some(pair.private_key))
}

/// `None` when no entry exists; any other keychain failure, such as a denied
/// prompt, is an error rather than a miss.
async fn read_secret_key(
    network_name: &str,
    account_id: &AccountId,
    public_key: &PublicKey,
) -> anyhow::Result<Option<SecretKey>> {
    let handle = AccessKeyHandle::from_public_key(public_key);
    let Some(pair) = read_entry_key_pair(network_name, account_id, &handle).await? else {
        return Ok(None);
    };
    anyhow::ensure!(
        pair.private_key.public_key() == *public_key,
        "the keychain entry for {account_id}:{handle} holds a different key",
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
    use near_api::{
        signer::{keystore::KeystoreSigner, SignerTrait as _},
        types::{crypto::secret_key::MlDsa65SecretKey, Signature},
    };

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

        let read = read_secret_key("testnet", &account_id, &secret_key.public_key())
            .await
            .expect("readable");

        assert_eq!(read, Some(secret_key));
    }

    /// Known-Answer Test pinned against `near-crypto 0.39.1`'s `KAT_PUBKEY` and
    /// independently computed with Python's `hashlib.sha3_256`. Guards the exact
    /// domain tag (`near:ml-dsa-65-pubkey-hash:v1`), hash algorithm, and base58
    /// encoding shared with nearcore and near-cli-rs.
    #[test]
    fn ml_dsa_handle_matches_near_crypto_known_answer() {
        const NEAR_CRYPTO_KAT_PUBKEY: &str = "ml-dsa-65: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";
        const EXPECTED_HANDLE: &str = "ml-dsa-65-hash:8cUHv6GMQBn2tQRkqS6eGaPq8kuReqXXFY5qNQquSa5j";

        let public_key: PublicKey = NEAR_CRYPTO_KAT_PUBKEY.parse().expect("valid ML-DSA pubkey");
        let handle = AccessKeyHandle::from_public_key(&public_key);
        assert_eq!(handle.to_string(), EXPECTED_HANDLE);
        assert_eq!(handle.trie_id_len(), 33);
        assert_eq!(
            EXPECTED_HANDLE
                .parse::<AccessKeyHandle>()
                .expect("round-trip parse"),
            handle
        );
        // Full ML-DSA public keys are rejected by `AccessKeyHandle::from_str`.
        assert!(NEAR_CRYPTO_KAT_PUBKEY.parse::<AccessKeyHandle>().is_err());
        // Overlong handle strings are rejected without unbounded allocation.
        assert!(format!("{ML_DSA_65_HASH_PREFIX}{}", "z".repeat(10_000))
            .parse::<AccessKeyHandle>()
            .is_err());
    }

    /// Independent ML-DSA-65 cryptographic Known-Answer Test pinned to a
    /// signature produced by `near-crypto` (`aws-lc-rs`): verifies the valid
    /// signature and rejects a modified message, a wrong key, a tampered
    /// signature byte, and a cross-curve Ed25519 key.
    #[test]
    fn ml_dsa_65_known_answer_signature_verifies_and_rejects_forgeries() {
        const KAT_SEED: [u8; 32] = *b"near-api-rs ml-dsa-65 KAT       ";
        const NEAR_CRYPTO_SIGNATURE: &str = "ml-dsa-65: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";

        let secret_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&KAT_SEED));
        let public_key = secret_key.public_key();
        let message = CryptoHash::hash(b"hello");

        let near_crypto_sig: Signature = NEAR_CRYPTO_SIGNATURE.parse().expect("valid KAT sig");
        assert!(near_crypto_sig.verify(message, public_key.clone()));
        assert!(!near_crypto_sig.verify(CryptoHash::hash(b"hello!"), public_key.clone()));

        let wrong_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[99; 32])).public_key();
        assert!(!near_crypto_sig.verify(message, wrong_key));
        assert!(!near_crypto_sig.verify(message, generated_secret_key().public_key()));

        let local_sig = secret_key.sign(message);
        assert!(local_sig.verify(message, public_key.clone()));
        assert!(!local_sig.verify(CryptoHash::hash(b"tampered"), public_key.clone()));

        let Signature::MLDSA65(mut tampered) = local_sig else {
            panic!("expected ML-DSA-65 signature");
        };
        tampered.0[0] ^= 1;
        assert!(!Signature::MLDSA65(tampered).verify(message, public_key));
    }

    #[tokio::test]
    async fn reads_an_ml_dsa_key_by_on_chain_handle() {
        use_shared_store();
        let account_id: AccountId = "pqc-handle.testnet".parse().expect("valid account");
        let secret_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[9; 32]));
        let handle = AccessKeyHandle::from_public_key(&secret_key.public_key());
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
        let handle = AccessKeyHandle::from_public_key(&expected.public_key());
        let pair = AccountKeyPair {
            public_key: held.public_key(),
            private_key: held.clone(),
        };
        entry_for_handle("testnet", &account_id, &handle)
            .expect("open entry")
            .set_password(&serde_json::to_string(&pair).expect("serialize"))
            .expect("store");

        let error = format!(
            "{:#}",
            read_handle_secret_key("testnet", &account_id, &handle)
                .await
                .expect_err("mismatch")
        );
        assert!(error.contains("holds a different key"), "{error}");
        assert!(!error.contains(&held.to_string()), "{error}");
    }

    #[tokio::test]
    async fn missing_handle_entry_is_a_miss_not_an_error() {
        use_shared_store();
        let account_id: AccountId = "pqc-missing.testnet".parse().expect("valid account");
        let handle = AccessKeyHandle::MlDsa65([0xA5; ML_DSA_65_HASH_LENGTH]);
        assert_eq!(
            read_handle_secret_key("testnet", &account_id, &handle)
                .await
                .expect("miss"),
            None
        );
    }

    #[tokio::test]
    async fn reads_a_stored_ml_dsa_key() {
        use_shared_store();
        let account_id: AccountId = "pqc-stored.testnet".parse().expect("valid account");
        let secret_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[7; 32]));
        store("testnet", &account_id, &secret_key);

        let read = read_secret_key("testnet", &account_id, &secret_key.public_key())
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

        let read = read_secret_key("testnet", &account_id, &secret_key.public_key())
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

        let error = read_secret_key("testnet", &account_id, &expected.public_key())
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
            read_secret_key("testnet", &account_id, &public_key)
                .await
                .expect_err("not a key pair")
        );

        assert!(error.contains("not a NEAR key pair"), "{error}");
        assert!(!error.contains("leaked"), "{error}");
    }

    fn http_response(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    async fn start_rpc_server(
        responses: Vec<String>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut bytes = vec![0; 4096];
                let count = stream.read(&mut bytes).await.expect("read");
                requests.push(String::from_utf8(bytes[..count].to_vec()).expect("utf8"));
                stream.write_all(response.as_bytes()).await.expect("write");
            }
            requests
        });
        (address, server)
    }

    #[tokio::test]
    async fn access_key_list_retries_fails_over_and_preserves_ml_dsa_handles() {
        let ed_key = generated_secret_key().public_key();
        let ml_key = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[3; 32])).public_key();
        let ml_handle = AccessKeyHandle::from_public_key(&ml_key);
        let ok_body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "access-keys",
            "result": {
                "block_hash": "11111111111111111111111111111111",
                "keys": [
                    {
                        "public_key": ml_handle.to_string(),
                        "access_key": { "nonce": 7, "permission": "FullAccess" }
                    },
                    {
                        "public_key": ed_key.to_string(),
                        "access_key": {
                            "nonce": 12,
                            "permission": {
                                "FunctionCall": {
                                    "allowance": "1000",
                                    "receiver_id": "app.testnet",
                                    "method_names": ["ping"]
                                }
                            }
                        }
                    }
                ]
            }
        })
        .to_string();

        let (address, server) = start_rpc_server(vec![
            http_response("200 OK", "{}"),
            http_response("503 Service Unavailable", ""),
            http_response("200 OK", &ok_body),
        ])
        .await;
        let mut network = NetworkConfig::from_rpc_url(
            "testnet",
            format!("http://{address}").parse().expect("url"),
        );
        let url = network.rpc_endpoints[0].url.clone();
        let mut bad_header = RPCEndpoint::new(url.clone()).with_retries(1);
        bad_header.bearer_header = Some("bad\r\nheader".to_owned());
        network.rpc_endpoints = vec![
            bad_header,
            RPCEndpoint::new(url.clone()).with_retries(1),
            RPCEndpoint::new(url)
                .with_api_key("secret".to_owned())
                .with_retries(2),
        ];

        let account_id: AccountId = "pqc.testnet".parse().expect("valid account");
        let page = fetch_access_key_list(&network, &account_id, AccessKeyListTarget::Final)
            .await
            .expect("succeeds after failover and retry");

        assert_eq!(page.keys.len(), 2);
        assert_eq!(page.keys[0].0, ml_handle);
        assert_eq!(page.keys[0].1.nonce, 7.into());
        assert!(matches!(
            page.keys[0].1.permission,
            NearAccessKeyPermission::FullAccess
        ));
        assert_eq!(page.keys[1].0, AccessKeyHandle::Classical(ed_key));
        assert_eq!(page.keys[1].1.nonce, 12.into());

        let requests = server.await.expect("server");
        assert_eq!(requests.len(), 3);
        assert!(requests[2].contains(r#""finality":"final""#));
        assert!(requests[2]
            .to_ascii_lowercase()
            .contains("authorization: bearer secret"));
    }

    #[tokio::test]
    async fn find_secret_key_discovers_ml_dsa_key_without_asserted_public_key() {
        use_shared_store();
        let account_id: AccountId = "pqc-discover.testnet".parse().expect("valid account");
        let missing_ed = generated_secret_key().public_key();
        let held_ml = SecretKey::MLDSA65(MlDsa65SecretKey::from_seed(&[21; 32]));
        let held_handle = AccessKeyHandle::from_public_key(&held_ml.public_key());
        store("testnet", &account_id, &held_ml);

        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "access-keys",
            "result": {
                "block_hash": "11111111111111111111111111111111",
                "keys": [
                    {
                        "public_key": missing_ed.to_string(),
                        "access_key": { "nonce": 1, "permission": "FullAccess" }
                    },
                    {
                        "public_key": held_handle.to_string(),
                        "access_key": { "nonce": 2, "permission": "FullAccess" }
                    }
                ]
            }
        })
        .to_string();
        let (address, server) = start_rpc_server(vec![http_response("200 OK", &body)]).await;
        let network = NetworkConfig::from_rpc_url(
            "testnet",
            format!("http://{address}").parse().expect("url"),
        );

        let found = find_secret_key(&account_id, &network, None)
            .await
            .expect("discovers ML-DSA key after skipping missing classical key");
        assert_eq!(found, held_ml);
        // Exactly one RPC call: no per-candidate `GetAccessKey` round-trips.
        assert_eq!(server.await.expect("server").len(), 1);
    }
}
