use near_sdk::{
    json_types::{Base58CryptoHash, Base64VecU8, U64},
    near, AccountId,
};

/// Delegated registry authority; Owner bypasses action guards without a synthetic membership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, near_sdk::BorshStorageKey)]
#[near(serializers = [json, borsh(use_discriminant = true)])]
#[repr(u8)]
pub enum Role {
    Uploader = 0,
    Deployer = 1,
}

/// Code approved by the Owner without including WASM bytes in the approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[near(serializers = [json])]
pub enum ApprovedCode {
    Uploaded(Base58CryptoHash),
    Global(Base58CryptoHash),
}

/// Pending upload metadata; views never expose the stored WASM bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[near(serializers = [json])]
pub struct UploadInfo {
    pub uploader: AccountId,
    pub code_len: u32,
}

/// Store the wasm or publish it as a global contract — the only open question once the bytes are
/// in hand, which is why `registry.addArtifactVersion` still takes this.
///
/// [`VersionSource`] supersedes it on the `add_version` wire, where a third answer (a hash for code
/// already on chain) is possible and the bytes are not a given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[near(serializers = [json, borsh])]
pub enum DeployMode {
    Normal,
    GlobalHash,
}

/// Where a version's code comes from, as one value.
///
/// Supersedes the `(DeployMode, Vec<u8>)` pair, which admitted a combination that means nothing:
/// `Normal` alongside bytes already published as a global contract. Modelled on
/// [`crate::upgrade::UpgradeSource`], which draws the same distinction for the upgrade path.
///
/// Borsh tags are pinned via explicit discriminants (`use_discriminant`): `tmplrmgr` plan files
/// persist these args as opaque borsh, so the tag must not track declaration order. Discriminants
/// 0 and 1 match `DeployMode::Normal`/`GlobalHash`, and [`Base64VecU8`] is a transparent borsh
/// newtype over `Vec<u8>` — so `(version_key, Stored(code))` is byte-identical to the older
/// `(version_key, DeployMode::Normal, code)`. `borsh_is_wire_compatible_with_deploy_mode` pins this.
#[derive(Debug, Clone, PartialEq, Eq)]
#[near(serializers = [json, borsh(use_discriminant = true)])]
#[repr(u8)]
pub enum VersionSource {
    /// WASM held in registry state; `deploy` copies it onto each account.
    Stored(Base64VecU8) = 0,
    /// WASM published as a new global contract; the registry keeps only the hash.
    PublishGlobal(Base64VecU8) = 1,
    /// A global contract already on chain, by code hash. No publish cost.
    ExistingGlobal(Base58CryptoHash) = 2,
}

impl std::fmt::Display for DeployMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeployMode::Normal => write!(f, "Normal"),
            DeployMode::GlobalHash => write!(f, "GlobalHash"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[near(serializers = [borsh, json])]
pub struct Deployment {
    pub version_key: String,
    pub code_hash: Base58CryptoHash,
    pub block_height: U64,
}

/// Where a registered version's code lives, and whether `deploy` can still use it.
///
/// `remove_version` soft-deletes by clearing the stored blob but keeping the key, and a
/// `GlobalHash` version never stores one — so "has code" cannot tell the two apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[near(serializers = [json])]
pub enum VersionAvailability {
    /// Held in registry state. `code_len` sizes a chunked read of it.
    Stored { code_len: u32 },
    /// A NEAR global contract, resolvable by [`VersionInfo::code_hash`].
    Global,
    /// `remove_version` cleared the blob; the key remains but `deploy` panics.
    Removed,
}

impl VersionAvailability {
    pub fn is_deployable(self) -> bool {
        matches!(self, Self::Stored { .. } | Self::Global)
    }
}

/// A registered version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[near(serializers = [json])]
pub struct VersionInfo {
    /// `sha256` of the code, computed by the registry when the version was added — unlike the
    /// digest embedded in a version key, which is a convention the registry does not enforce.
    pub code_hash: Base58CryptoHash,
    pub availability: VersionAvailability,
}

/// A name's entry in the deployment map.
///
/// `deploy` refuses any name already present, so `Reserved` blocks a deployment just as
/// `Deployed` does — a distinction [`Deployment`] alone cannot carry.
#[derive(Clone, Debug, PartialEq, Eq)]
#[near(serializers = [json])]
pub enum RegistryEntryView {
    /// Claimed by an in-flight deploy that has not finalized.
    Reserved,
    Deployed(Deployment),
}

impl RegistryEntryView {
    pub fn deployment(&self) -> Option<&Deployment> {
        match self {
            Self::Reserved => None,
            Self::Deployed(deployment) => Some(deployment),
        }
    }
}

#[cfg(test)]
#[path = "../tests/inline/registry.rs"]
mod tests;

#[near(event_json(standard = "templar-registry"))]
pub enum RegistryEvent {
    /// A version became deployable: logged by `add_version` for stored code, and by its finalize
    /// callback once a global contract is confirmed, never for one that turns out not to exist.
    #[event_version("1.0.0")]
    VersionAdded {
        version_key: String,
        #[serde(flatten)]
        info: VersionInfo,
    },
    /// `remove_version` cleared a stored version's code. The key stays registered but `deploy`
    /// refuses it.
    #[event_version("1.0.0")]
    VersionRemoved {
        version_key: String,
        code_hash: Base58CryptoHash,
    },
    /// A deployment's account was created and initialized, and the name now resolves to it.
    /// Legacy in-flight finalizers emit null provenance because they did not carry it.
    #[event_version("1.1.0")]
    Deployed {
        account_id: AccountId,
        #[serde(flatten)]
        deployment: Deployment,
        deployer: Option<AccountId>,
        full_access_keys: Option<Vec<near_sdk::PublicKey>>,
    },
    /// Code was stored pending Owner approval.
    #[event_version("1.0.0")]
    CodeUploaded {
        code_hash: Base58CryptoHash,
        uploader: AccountId,
        code_len: u32,
    },
    /// A pending upload was removed and its storage credit released to the payer.
    #[event_version("1.0.0")]
    UploadRemoved {
        code_hash: Base58CryptoHash,
        uploader: AccountId,
    },
    /// A successful role setter, following the proxy oracle's historical role-set payload.
    #[event_version("1.0.0")]
    RoleSet {
        account_id: AccountId,
        role: Role,
        is_granted: bool,
    },
}
