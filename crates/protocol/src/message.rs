//! The steps between a frame payload and a checked message. Every schema uses them.

use std::{fmt, str};

use serde::de::{self, DeserializeOwned, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::ids::RequestId;
use crate::sequence::Sequence;
use crate::strict_json;

/// The outer object of a message in one direction of one schema.
///
/// Each schema defines its own envelopes. This trait gives [`encode`] and [`decode`] the parts that
/// differ.
pub trait Envelope: Serialize + DeserializeOwned {
    /// The `schema` header.
    const SCHEMA: &'static str;
    /// The `major` header.
    const MAJOR: u32;
    /// The name of the field that holds the message.
    const MESSAGE_FIELD: &'static str;
    /// The enum of messages, tagged with a `type` field.
    type Message: DeserializeOwned;

    /// Checks the rules that the types do not express.
    ///
    /// # Errors
    ///
    /// Returns the first rule that the message breaks.
    fn validate(&self) -> Result<(), InvalidMessageError>;
}

/// A rule between the fields of a message that the message breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidMessageError(pub &'static str);

/// The reason that a message cannot become a payload.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    /// The message breaks a rule of its schema.
    #[error("the message is not valid: {0}")]
    InvalidMessage(InvalidMessageError),
    /// The message has no JSON form.
    #[error("the message has no JSON form: {0}")]
    Json(String),
}

/// A payload that does not hold a valid message. The stream stays usable.
///
/// The text of the error can repeat values from the payload. Do not log it without a check.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct DecodeError {
    /// The first step that failed.
    pub reason: DecodeFailure,
    /// The ID of the refused request, if the header has a valid one. Use it to answer the sender.
    pub request_id: Option<RequestId>,
    /// The position of the refused message, if the header has a valid one. Give it to the
    /// [`SequenceTracker`](crate::sequence::SequenceTracker), or the next message shows a gap.
    pub sequence: Option<Sequence>,
}

/// The decode steps that can fail, in order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeFailure {
    /// The payload is not one JSON object in UTF-8.
    #[error("the payload is not a JSON object: {0}")]
    MalformedJson(String),
    /// The schema or the major version is missing, repeated or of the wrong type.
    #[error("the message header is not valid: {0}")]
    InvalidHeader(String),
    /// The message belongs to a different schema.
    #[error("the message has the schema {0:?}")]
    WrongSchema(String),
    /// The message has a major version that this process cannot read.
    #[error("the message has the unsupported major version {0}")]
    UnsupportedMajor(u32),
    /// The message type does not exist in this minor version.
    #[error("the message type {0:?} is unknown")]
    UnknownType(String),
    /// A field is missing, repeated, of the wrong type or out of range.
    #[error("the message body is not valid: {0}")]
    InvalidBody(String),
    /// The fields are valid one by one, but not together.
    #[error("the message is not valid: {0}")]
    InvalidMessage(InvalidMessageError),
}

impl DecodeFailure {
    /// Returns the name of the failure in `contracts/`. It is the same in every language.
    pub const fn category(&self) -> &'static str {
        match self {
            Self::MalformedJson(_) => "malformed_json",
            Self::InvalidHeader(_) => "invalid_header",
            Self::WrongSchema(_) => "wrong_schema",
            Self::UnsupportedMajor(_) => "unsupported_major",
            Self::UnknownType(_) => "unknown_type",
            Self::InvalidBody(_) => "invalid_body",
            Self::InvalidMessage(_) => "invalid_message",
        }
    }
}

/// The fields that every major version of every schema has.
///
/// `'a` is the lifetime of the payload, which the raw fields borrow.
struct Header<'a> {
    /// The name of the schema.
    schema: String,
    /// The major version of the schema.
    major: u32,
    /// The request ID as JSON text. Any JSON value is possible, because another major version can
    /// change it. A [`Value`] refuses some of them, for example `1e999`, before the version check.
    request_id: Option<&'a RawValue>,
    /// The sequence, with the same rule.
    sequence: Option<&'a RawValue>,
}

// Derived code reads each key as a string. It fails on an unknown key with an unpaired surrogate,
// which must not stop the version check.
impl<'de> Deserialize<'de> for Header<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(HeaderVisitor)
    }
}

/// Collects the header fields and skips the others.
struct HeaderVisitor;

impl<'de> Visitor<'de> for HeaderVisitor {
    type Value = Header<'de>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a message header")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
        let [mut schema, mut major, mut request_id, mut sequence] = [None; 4];
        while let Some(key) = access.next_key()? {
            let field = match key {
                HeaderKey::Schema => &mut schema,
                HeaderKey::Major => &mut major,
                HeaderKey::RequestId => &mut request_id,
                HeaderKey::Sequence => &mut sequence,
                HeaderKey::Other => {
                    access.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            if field.replace(access.next_value()?).is_some() {
                return Err(de::Error::custom("a header field occurs two times"));
            }
        }
        Ok(Header {
            schema: required("schema", schema)?,
            major: required("major", major)?,
            request_id,
            sequence,
        })
    }
}

/// Decodes a header field that must be present.
fn required<T: DeserializeOwned, E: de::Error>(
    name: &'static str,
    field: Option<&RawValue>,
) -> Result<T, E> {
    let json = field.ok_or_else(|| E::missing_field(name))?;
    serde_json::from_str(json.get()).map_err(|error| E::custom(format_args!("{name}: {error}")))
}

/// The name of a field in the outer object.
enum HeaderKey {
    /// `schema`.
    Schema,
    /// `major`.
    Major,
    /// `request_id`.
    RequestId,
    /// `sequence`.
    Sequence,
    /// A name that is not part of the header.
    Other,
}

impl<'de> Deserialize<'de> for HeaderKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `serde_json` accepts an unpaired surrogate when the caller asks for bytes.
        deserializer.deserialize_bytes(HeaderKeyVisitor)
    }
}

/// Compares a key with the names of the header fields.
struct HeaderKeyVisitor;

impl Visitor<'_> for HeaderKeyVisitor {
    type Value = HeaderKey;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a field name")
    }

    fn visit_bytes<E>(self, name: &[u8]) -> Result<HeaderKey, E> {
        Ok(match name {
            b"schema" => HeaderKey::Schema,
            b"major" => HeaderKey::Major,
            b"request_id" => HeaderKey::RequestId,
            b"sequence" => HeaderKey::Sequence,
            _ => HeaderKey::Other,
        })
    }
}

/// An envelope together with its header.
#[derive(Serialize)]
struct WithHeader<'a, E> {
    /// The name of the schema.
    schema: &'static str,
    /// The major version of the schema.
    major: u32,
    /// The envelope. `flatten` puts its fields beside the header fields.
    #[serde(flatten)]
    envelope: &'a E,
}

/// Checks `envelope` and converts it to a frame payload.
///
/// The payload can be larger than a frame. [`write_frame`](crate::frame::write_frame) refuses it
/// then, and the caller must split the message.
///
/// # Errors
///
/// Returns an error when the message breaks a rule of its schema.
pub fn encode<E: Envelope>(envelope: &E) -> Result<Vec<u8>, EncodeError> {
    envelope.validate().map_err(EncodeError::InvalidMessage)?;
    let message = WithHeader {
        schema: E::SCHEMA,
        major: E::MAJOR,
        envelope,
    };
    serde_json::to_vec(&message).map_err(|error| EncodeError::Json(error.to_string()))
}

/// Converts a frame payload to a checked envelope.
///
/// The function reads the schema and the major version before it interprets the rest. A message from
/// an incompatible peer therefore never reports an error about its body.
///
/// # Errors
///
/// Returns the first step that failed, with the request ID and the sequence when they are readable.
pub fn decode<E: Envelope>(payload: &[u8]) -> Result<E, DecodeError> {
    let (text, header) = read_header(payload).map_err(|reason| DecodeError {
        reason,
        request_id: None,
        sequence: None,
    })?;
    decode_body(text, &header).map_err(|reason| DecodeError {
        reason,
        request_id: header
            .request_id
            .and_then(|id| serde_json::from_str(id.get()).ok()),
        sequence: header
            .sequence
            .and_then(|value| serde_json::from_str(value.get()).ok()),
    })
}

/// Makes sure that `payload` is a JSON object and reads its header fields.
fn read_header(payload: &[u8]) -> Result<(&str, Header<'_>), DecodeFailure> {
    let malformed = |error: String| DecodeFailure::MalformedJson(error);
    let text = str::from_utf8(payload).map_err(|error| malformed(error.to_string()))?;
    // `IgnoredAny` checks the grammar of the whole text. It stores nothing and does not recurse, so
    // deep nesting cannot overflow the stack.
    serde_json::from_str::<IgnoredAny>(text).map_err(|error| malformed(error.to_string()))?;
    if !text.trim_start().starts_with('{') {
        return Err(malformed("the JSON value is not an object".to_owned()));
    }
    let header = serde_json::from_str(text)
        .map_err(|error| DecodeFailure::InvalidHeader(error.to_string()))?;
    Ok((text, header))
}

/// Checks the header and then decodes the envelope.
fn decode_body<E: Envelope>(text: &str, header: &Header<'_>) -> Result<E, DecodeFailure> {
    if header.schema != E::SCHEMA {
        return Err(DecodeFailure::WrongSchema(header.schema.clone()));
    }
    if header.major != E::MAJOR {
        return Err(DecodeFailure::UnsupportedMajor(header.major));
    }

    let invalid = |error: serde_json::Error| DecodeFailure::InvalidBody(error.to_string());
    let received = strict_json::parse(text).map_err(invalid)?;
    let message_type = received
        .get(E::MESSAGE_FIELD)
        .and_then(|message| message.get("type"));
    if let Some(Value::String(name)) = message_type
        && !strict_json::knows_type::<E::Message>(name)
    {
        return Err(DecodeFailure::UnknownType(name.clone()));
    }

    let envelope = E::deserialize(&received).map_err(invalid)?;
    let understood = serde_json::to_value(&envelope).map_err(invalid)?;
    if !strict_json::conforms(&understood, &received) {
        let error = "a field has the wrong JSON type".to_owned();
        return Err(DecodeFailure::InvalidBody(error));
    }
    envelope.validate().map_err(DecodeFailure::InvalidMessage)?;
    Ok(envelope)
}
