//! Types generated from the zod protocol schema.
//!
//! Regenerate with `npm run generate:rust --workspace=@frogg/protocol`. CI fails
//! if these are stale, so the Rust and TypeScript views of the wire format
//! cannot drift.

pub mod inbound;
pub mod outbound;
pub mod release_version;

/// Serde for an optional nullable field: absent is `None`, `null` is `Some(None)`.
pub mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}
