use crate::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Stateless positions detect a changed query without echoing search text.
/// A position never replaces authorization or the database predicates.
pub struct CursorScope(Sha256);

impl CursorScope {
    pub fn new(scope: Value) -> Self {
        let mut digest = Sha256::new();
        digest.update(scope.to_string().as_bytes());
        Self(digest)
    }

    pub fn encode(&self, position: i64) -> String {
        let mut digest = self.0.clone();
        digest.update(position.to_be_bytes());
        format!("{position}.{:x}", digest.finalize())
    }

    pub fn decode(&self, cursor: Option<&str>) -> Result<Option<i64>> {
        let Some(token) = cursor else { return Ok(None) };
        token
            .split_once('.')
            .and_then(|(key, _)| key.parse::<i64>().ok())
            .filter(|&key| key > 0 && self.encode(key) == token)
            .map(Some)
            .ok_or_else(|| Error::InvalidInput("invalid cursor for this search".into()))
    }
}
