use serde::{Deserialize, Deserializer, Serializer, de::Error};

use crate::{DomainError, Result};

pub(crate) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub(crate) fn require(condition: bool, error: DomainError) -> Result<()> {
    if condition { Ok(()) } else { Err(error) }
}

pub(crate) fn nonnegative(value: u64) -> bool {
    value <= MAX_SAFE_INTEGER
}

pub(crate) fn positive(value: u64) -> bool {
    value != 0 && nonnegative(value)
}

// ECMAScript whitespace, including the BOM and excluding U+0085.
pub(crate) fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(js_whitespace)
}

pub(crate) fn nonblank(text: &str) -> bool {
    !trim(text).is_empty()
}

pub(crate) fn text(value: &str) -> bool {
    value.encode_utf16().count() <= 4000 && nonblank(value)
}

pub(crate) fn note(value: &str) -> bool {
    value.encode_utf16().count() <= 2000
}

pub(crate) fn example(value: &str) -> bool {
    value.chars().count() <= 80
        && value.chars().all(|c| {
            matches!(c, '-' | ' ' | 'A'..='Z' | 'a'..='z' | '0'..='9' |
            'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ÿ')
        })
}

pub(crate) fn name(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 80
        && bytes.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && bytes.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

pub(crate) fn add_time(at: u64, interval: u64) -> Option<u64> {
    at.checked_add(interval).filter(|time| nonnegative(*time))
}

pub(crate) fn require_option<T>(option: Option<T>, error: DomainError) -> Result<T> {
    option.ok_or(error)
}

// Derived Option fields accept JSON null. Legacy optional fields accept omission only.
pub(crate) fn optional<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

// Keep frozen numeric contract versions explicit, including in canonical JSON bytes.
macro_rules! wire_number {
    ($module:ident, $number:literal) => {
        pub(crate) mod $module {
            use super::*;
            pub(crate) fn serialize<S: Serializer>(
                _value: &(),
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.serialize_u8($number)
            }
            pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<(), D::Error> {
                if u8::deserialize(deserializer)? == $number {
                    Ok(())
                } else {
                    Err(D::Error::custom("unsupported literal number"))
                }
            }
        }
    };
}

wire_number!(one, 1);
wire_number!(two, 2);
