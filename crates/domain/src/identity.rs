use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use uuid::Uuid;

use crate::{DomainError, Result, validation::js_whitespace};

fn is_uuid(input: &str) -> bool {
    if input.len() != 36 {
        return false;
    }
    let Ok(uuid) = Uuid::try_parse(input) else {
        return false;
    };
    let bytes = input.as_bytes();
    if [8, 13, 18, 23]
        .into_iter()
        .any(|offset| bytes[offset] != b'-')
    {
        return false;
    }
    uuid.is_nil()
        || uuid.is_max()
        || ((1..=8).contains(&uuid.get_version_num())
            && uuid.get_variant() == uuid::Variant::RFC4122)
}

fn is_hex(input: &str) -> bool {
    input
        .bytes()
        .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

// Keep the accepted spelling because legacy digests hash the original JSON string.
macro_rules! identity {
    ($(#[$doc:meta])* $name:ident, $len:literal, $label:literal, $accept:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; $len]);

        impl $name {
            /// The original spelling recorded in the journal.
            pub fn as_str(&self) -> &str {
                // Constructors admit only ASCII.
                std::str::from_utf8(&self.0).unwrap_or_default()
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(value: &str) -> Result<Self> {
                let bytes = <[u8; $len]>::try_from(value.as_bytes())
                    .ok()
                    .filter(|_| $accept(value))
                    .ok_or(DomainError::Invalid($label))?;
                Ok(Self(bytes))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str(self.as_str())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.debug_tuple(stringify!($name)).field(&self.as_str()).finish()
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
                let input = String::deserialize(deserializer)?;
                input.parse().map_err(D::Error::custom)
            }
        }
    };
}

macro_rules! uuid_type {
    ($(#[$doc:meta])* $name:ident, $label:literal) => {
        identity!($(#[$doc])* $name, 36, $label, is_uuid);

        impl $name {
            /// Generate a random UUID for this scope.
            pub fn new() -> Self {
                let mut text = [0; 36];
                Uuid::new_v4().hyphenated().encode_lower(&mut text);
                Self(text)
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}

uuid_type!(
    /// A registered project identifier.
    ProjectId, "project identifier"
);
uuid_type!(
    /// A request recorded in a project.
    RunId, "run identifier"
);
uuid_type!(
    /// Scope of a client command and the identity of a standalone check authorization.
    OperationId, "operation identifier"
);
uuid_type!(
    /// A planner reservation or a workflow attempt.
    AttemptId, "attempt identifier"
);
uuid_type!(
    /// An approval bound to an exact candidate.
    GateId, "approval identifier"
);
identity!(
    /// A full lowercase Git SHA-1 object identifier.
    Sha, 40, "Git SHA-1", is_hex
);
identity!(
    /// A lowercase SHA-256 digest.
    Digest, 64, "SHA-256 digest", is_hex
);

impl Digest {
    /// Encode hash bytes as lowercase hexadecimal.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = [0; 64];
        for (pair, byte) in out.as_chunks_mut::<2>().0.iter_mut().zip(bytes) {
            pair[0] = HEX[usize::from(byte >> 4)];
            pair[1] = HEX[usize::from(byte & 15)];
        }
        Self(out)
    }
}

impl From<OperationId> for RunId {
    fn from(id: OperationId) -> Self {
        Self(id.0)
    }
}

/// A branch name accepted by the project journal wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Branch(String);

impl Branch {
    /// The original branch name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Branch {
    type Error = DomainError;

    fn try_from(value: String) -> Result<Self> {
        if value.is_empty()
            || value.encode_utf16().count() > 240
            || value
                .chars()
                .any(|c| js_whitespace(c) || "~^:?*[\\".contains(c))
        {
            return Err(DomainError::Invalid("branch"));
        }
        Ok(Self(value))
    }
}

impl FromStr for Branch {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self> {
        value.to_owned().try_into()
    }
}

impl fmt::Display for Branch {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.as_str())
    }
}
