//! Protocol versions, optional features and their negotiation.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::ids::Feature;

/// The version of one schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct ProtocolVersion {
    /// Changes when an older peer cannot read the messages. Peers need the same major version.
    pub major: u32,
    /// Changes when the schema gets optional parts that an older peer can ignore.
    pub minor: u32,
}

/// What one peer can do, or what both peers can do after [`negotiate`](Self::negotiate).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct Capabilities {
    /// The schema version.
    pub version: ProtocolVersion,
    /// The optional parts of the schema. The order has no meaning.
    pub features: BTreeSet<Feature>,
}

/// The peers have different major versions and cannot exchange messages.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("protocol major version {theirs} is not compatible with {ours}")]
pub struct IncompatibleVersionError {
    /// The major version of this process.
    pub ours: u32,
    /// The major version of the peer.
    pub theirs: u32,
}

impl Capabilities {
    /// Returns the lower minor version and the features that both peers have.
    ///
    /// Both peers get the same result, because the order of the operands does not change it. A peer
    /// must not send an optional field or message that the result does not cover.
    ///
    /// # Errors
    ///
    /// Returns an error when the major versions differ.
    pub fn negotiate(&self, theirs: &Self) -> Result<Self, IncompatibleVersionError> {
        if self.version.major != theirs.version.major {
            return Err(IncompatibleVersionError {
                ours: self.version.major,
                theirs: theirs.version.major,
            });
        }
        Ok(Self {
            version: self.version.minor_at_most(theirs.version.minor),
            // `&` on two sets is the intersection.
            features: &self.features & &theirs.features,
        })
    }
}

impl ProtocolVersion {
    /// Returns this version with its minor version limited to `minor`.
    fn minor_at_most(self, minor: u32) -> Self {
        Self {
            minor: self.minor.min(minor),
            ..self
        }
    }
}
