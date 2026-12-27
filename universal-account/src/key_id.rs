use near_sdk::near;

use crate::authentication::{
    ed25519::{eip191, raw, sep53},
    eip712,
    passkey::VerifyKey,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[near(serializers = [borsh, json])]
pub enum KeyId {
    Passkey(VerifyKey),
    #[serde(rename = "Ed25519RawKey")]
    Ed25519Raw(raw::VerifyKey),
    Eip712(eip712::VerifyKey),
    Sep53(sep53::VerifyKey),
    Eip191(eip191::VerifyKey),
}

impl KeyId {
    /// Returns `true` if this key is cryptographically weak (a low-order
    /// Ed25519 torsion point that permits signature forgery under NEAR's
    /// non-strict `env::ed25519_verify`).
    pub fn is_weak(&self) -> bool {
        match self {
            Self::Ed25519Raw(key) => key.0.is_small_order(),
            Self::Sep53(key) => key.0.is_small_order(),
            Self::Passkey(_) | Self::Eip712(_) | Self::Eip191(_) => false,
        }
    }
}

impl std::fmt::Display for KeyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Passkey(key) => write!(f, "{}", key.0),
            Self::Ed25519Raw(key) => write!(f, "{}", key.0),
            Self::Eip712(key) => write!(f, "{}", key.0),
            Self::Sep53(key) => write!(f, "{}", key.0),
            Self::Eip191(key) => write!(f, "{}", key.0),
        }
    }
}

impl From<VerifyKey> for KeyId {
    fn from(value: VerifyKey) -> Self {
        Self::Passkey(value)
    }
}

impl From<raw::VerifyKey> for KeyId {
    fn from(value: raw::VerifyKey) -> Self {
        Self::Ed25519Raw(value)
    }
}

impl From<sep53::VerifyKey> for KeyId {
    fn from(value: sep53::VerifyKey) -> Self {
        Self::Sep53(value)
    }
}

impl From<eip712::VerifyKey> for KeyId {
    fn from(value: eip712::VerifyKey) -> Self {
        Self::Eip712(value)
    }
}

impl From<eip191::VerifyKey> for KeyId {
    fn from(value: eip191::VerifyKey) -> Self {
        Self::Eip191(value)
    }
}
