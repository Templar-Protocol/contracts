use std::{fmt::Display, ops::Deref, sync::Arc};

use near_sdk::near;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[near(serializers = [json, borsh])]
pub struct FeedId(Arc<str>);

impl Deref for FeedId {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Clone for FeedId {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl AsRef<str> for FeedId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for FeedId {
    fn from(value: &str) -> Self {
        Self(Arc::from(value))
    }
}

impl From<String> for FeedId {
    fn from(value: String) -> Self {
        Self(Arc::from(value))
    }
}

impl Display for FeedId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<redstone::FeedId> for FeedId {
    fn from(id: redstone::FeedId) -> Self {
        let bytes = id.to_array();

        let mut end = bytes.len();
        while end > 0 && bytes[end - 1] == 0 {
            end -= 1;
        }

        // Feed IDs from RedStone are expected to be valid UTF-8 (ASCII strings).
        // Using lossy conversion here is intentional - invalid bytes would indicate
        // a misconfigured or corrupted feed ID from the oracle.
        Self(Arc::from(String::from_utf8_lossy(&bytes[..end])))
    }
}

#[cfg(test)]
#[path = "../../../tests/inline/oracle/redstone/feed_id.rs"]
mod tests;
