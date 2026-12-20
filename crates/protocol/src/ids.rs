//! Opaque IDs, open names and the credential secret. Each kind is a separate type, so the compiler
//! rejects a mix-up.

use std::fmt;

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

/// The text breaks the rule of its type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{type_name} must have 1 to 64 characters from {allowed}")]
pub struct InvalidTextError {
    /// The name of the type that refused the text.
    type_name: &'static str,
    /// The characters that the type allows.
    allowed: &'static str,
}

/// Defines a string type with 1 to 64 bytes that each match a pattern.
///
/// `macro_rules!` generates the same code for each type. `try_from` makes serde call the check when
/// it decodes a value, so no path creates an invalid one.
macro_rules! text_type {
    ($(#[$doc:meta])* $name:ident, $allowed:literal, $pattern:pat) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[cfg_attr(test, derive(specta::Type), specta(type = String))]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            /// Checks `text` and wraps it.
            ///
            /// # Errors
            ///
            /// Returns an error when the length or a character is not valid.
            pub fn new(text: impl Into<String>) -> Result<Self, InvalidTextError> {
                let text = text.into();
                let valid = matches!(text.len(), 1..=64)
                    && text.bytes().all(|byte| matches!(byte, $pattern));
                valid.then_some(Self(text)).ok_or(InvalidTextError {
                    type_name: stringify!($name),
                    allowed: $allowed,
                })
            }

            /// Returns the text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidTextError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                Self::new(text)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
    // Every opaque ID has the same characters.
    ($(#[$doc:meta])* $name:ident) => {
        text_type!(
            $(#[$doc])* $name,
            "A-Z, a-z, 0-9, '_' and '-'",
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'
        );
    };
}

text_type!(
    /// Names a request. The sender selects it and the reply repeats it.
    RequestId
);
text_type!(
    /// Names a workspace that the user created.
    WorkspaceId
);
text_type!(
    /// Names a process that the engine selected. It is never a process ID.
    TargetId
);
text_type!(
    /// Names a capture.
    CaptureId
);
text_type!(
    /// Names a subscription of one connection.
    SubscriptionId
);
text_type!(
    /// Names one run of the engine. A restarted engine has a new ID.
    EngineInstanceId
);
text_type!(
    /// Names one boot of the operating system. Process IDs and start IDs repeat after a boot.
    BootId
);
text_type!(
    /// The start of a process, in a form that the operating system defines. Only compare it.
    StartId
);
text_type!(
    /// Names one runtime instance. It changes when a process replaces its program but keeps its ID.
    RuntimeCookie
);
text_type!(
    /// Names a grant, which is the access that the user gave to one agent. It is not a secret.
    GrantId
);
text_type!(
    /// Names the kind of state that a client can subscribe to.
    TopicName,
    "a-z, 0-9 and '_'",
    b'a'..=b'z' | b'0'..=b'9' | b'_'
);
text_type!(
    /// Names an optional part of a schema that both peers must support.
    Feature,
    "a-z, 0-9 and '_'",
    b'a'..=b'z' | b'0'..=b'9' | b'_'
);
text_type!(
    /// A code from a peer with a newer minor version.
    UnknownCode,
    "a-z, 0-9 and '_'",
    b'a'..=b'z' | b'0'..=b'9' | b'_'
);

/// The text is not a secret. The error never repeats the text, because it can be almost correct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a secret must have {} characters from 0-9 and a-f", Secret::LENGTH)]
pub struct InvalidSecretError;

/// The secret of a credential: 32 random bytes as 64 lowercase hexadecimal characters.
// The type has no `Display`, and its `Debug` hides the value, so that no log or error shows it. Only
// serde and `expose` give the value. `text_type!` does not fit here, because
// its `Debug`, `Display` and equality are not safe for a secret.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type), specta(type = String))]
#[serde(try_from = "String")]
pub struct Secret(String);

impl Secret {
    /// The number of characters in a secret.
    const LENGTH: usize = 64;

    /// Checks `text` and wraps it.
    ///
    /// # Errors
    ///
    /// Returns an error when the length or a character is not valid.
    pub fn new(text: impl Into<String>) -> Result<Self, InvalidSecretError> {
        let text = text.into();
        let valid = text.len() == Self::LENGTH
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        valid.then_some(Self(text)).ok_or(InvalidSecretError)
    }

    /// Makes a secret from random bytes.
    pub fn from_random(bytes: [u8; 32]) -> Self {
        // `{:02x}` writes one byte as two lowercase hexadecimal characters.
        Self(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// Returns the value. Use it only to write the secret to a private file.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Secret {
    type Error = InvalidSecretError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(text)
    }
}

// Every message type derives `Debug`, so a derived one here would put the secret in any log of a
// request.
impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret(<hidden>)")
    }
}

// A derived `==` can stop at the first difference. Its duration then tells an attacker how many
// characters are correct. `ct_eq` always reads both texts to the end.
impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }
}

// `Eq` has no methods. It promises that each value is equal to itself, and the message types that
// hold a secret need it for their own `Eq`.
impl Eq for Secret {}
