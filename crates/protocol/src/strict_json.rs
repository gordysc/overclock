//! JSON checks that serde does not make, so that every language accepts the same messages.

use std::fmt;
use std::iter;
use std::mem;

use serde::de::value::MapDeserializer;
use serde::de::{self, DeserializeOwned, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// The largest number of objects and arrays that can contain each other, the outer one included.
///
/// 64 is the default limit of `System.Text.Json` in the collector.
const MAX_DEPTH: usize = 64;

/// Parses `text` and refuses a repeated key in any object, deep nesting and a number out of range.
pub(crate) fn parse(text: &str) -> serde_json::Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = StrictValue { depth: MAX_DEPTH }.deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

/// Reads one JSON value. `depth` is the number of levels that can still open.
///
/// A seed is a serde deserializer with state. `Value` has no state, and it keeps the last of two
/// equal keys without an error.
#[derive(Clone, Copy)]
struct StrictValue {
    /// The number of levels that can still open.
    depth: usize,
}

impl StrictValue {
    /// Returns the reader for the content of an object or an array.
    fn nested<E: de::Error>(self) -> Result<Self, E> {
        let depth = self.depth.checked_sub(1);
        depth
            .map(|depth| Self { depth })
            .ok_or_else(|| E::custom("the JSON has too many levels"))
    }
}

// `'de` is the lifetime of the input text.
impl<'de> DeserializeSeed<'de> for StrictValue {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

// serde calls the method that matches the next JSON value.
impl<'de> Visitor<'de> for StrictValue {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        let number = Number::from_f64(value).map(Value::Number);
        number.ok_or_else(|| E::custom("a number is out of range"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let nested = self.nested()?;
        let mut items = Vec::new();
        while let Some(item) = access.next_element_seed(nested)? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let nested = self.nested()?;
        let mut fields = Map::new();
        while let Some(key) = access.next_key::<String>()? {
            if fields.contains_key(&key) {
                return Err(de::Error::custom("an object repeats a key"));
            }
            fields.insert(key, access.next_value_seed(nested)?);
        }
        Ok(Value::Object(fields))
    }
}

/// Tells whether `received` has the JSON type of `understood` everywhere that both have a value.
///
/// `understood` is the decoded message in JSON form. serde also decodes an object from an array and
/// an enum from an index. Other languages do not, so the contract refuses those forms.
pub(crate) fn conforms(understood: &Value, received: &Value) -> bool {
    match (understood, received) {
        (Value::Object(understood), Value::Object(received)) => understood
            .iter()
            .all(|(key, value)| received.get(key).is_none_or(|other| conforms(value, other))),
        (Value::Array(understood), Value::Array(received)) => iter::zip(understood, received)
            .all(|(understood, received)| conforms(understood, received)),
        // The discriminant identifies the enum variant, which here is the JSON type.
        _ => mem::discriminant(understood) == mem::discriminant(received),
    }
}

/// Tells whether the enum `T` has a variant with this value in its `type` field.
///
/// The function decodes an object that has the `type` field only. For an unknown variant serde
/// calls [`de::Error::unknown_variant`], and other errors prove that the variant exists.
pub(crate) fn knows_type<T: DeserializeOwned>(name: &str) -> bool {
    let tag_only = MapDeserializer::new(iter::once(("type", name)));
    !matches!(T::deserialize(tag_only), Err(TagError::UnknownVariant))
}

/// Separates an unknown variant from all other errors without a check of the error text.
#[derive(Debug, thiserror::Error)]
enum TagError {
    /// No variant has the name.
    #[error("unknown variant")]
    UnknownVariant,
    /// The variant exists, but the object does not have all of its fields.
    #[error("incomplete variant")]
    Other,
}

impl de::Error for TagError {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self::Other
    }

    fn unknown_variant(_variant: &str, _expected: &'static [&'static str]) -> Self {
        Self::UnknownVariant
    }
}
