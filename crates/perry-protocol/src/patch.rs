//! Helper for PATCH bodies. It tells "field missing" from "field is null".
//!
//! Use `Option<Option<T>>` with `#[serde(default, with = "perry_protocol::patch")]`
//! and `skip_serializing_if = "Option::is_none"`.
//!
//! - Missing field: `None` (do not change).
//! - `null`: `Some(None)` (clear the value).
//! - A value: `Some(Some(v))` (set the value).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub fn serialize<T, S>(value: &Option<Option<T>>, s: S) -> Result<S::Ok, S::Error>
where
    T: Serialize,
    S: Serializer,
{
    match value {
        Some(inner) => inner.serialize(s),
        None => s.serialize_none(),
    }
}

pub fn deserialize<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}
