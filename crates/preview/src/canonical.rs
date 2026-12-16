//! Canonical v1 JSON with sorted object keys and safe integers.

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};

use crate::{Refusal, Result, wire::MAX_SAFE};

pub(crate) fn encode<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    let value = serde_json::to_value(value).map_err(|_| Refusal::IncompatibleReplay)?;
    let mut buffer = String::new();
    format(&value, &mut buffer)?;
    Ok(buffer)
}

fn format(value: &Value, out: &mut String) -> Result<()> {
    match value {
        Value::Array(values) => {
            out.push('[');
            for (index, item) in values.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                format(item, out)?;
            }
            out.push(']');
        }
        Value::Object(object) => {
            out.push('{');
            let mut keys: Vec<_> = object.keys().collect();
            keys.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                format(&Value::String(key.clone()), out)?;
                out.push(':');
                format(&object[key], out)?;
            }
            out.push('}');
        }
        Value::Number(number)
            if !number.as_u64().is_some_and(|number| number <= MAX_SAFE)
                && !number
                    .as_i64()
                    .is_some_and(|number| number.unsigned_abs() <= MAX_SAFE) =>
        {
            return Err(Refusal::IncompatibleReplay);
        }
        scalar => {
            let encoded = serde_json::to_string(scalar).map_err(|_| Refusal::IncompatibleReplay)?;
            out.push_str(&encoded);
        }
    }
    Ok(())
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    let StrictJson(value) = serde_json::from_slice(bytes)?;
    serde_json::from_value(value)
}

struct StrictJson(Value);

impl<'de> Deserialize<'de> for StrictJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = StrictJson;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("JSON without duplicate keys and with safe integers")
    }

    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<Self::Value, E> {
        Ok(StrictJson(Value::Null))
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> std::result::Result<Self::Value, E> {
        Ok(StrictJson(Value::Bool(value)))
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<Self::Value, E> {
        Ok(StrictJson(Value::String(value.to_owned())))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> std::result::Result<Self::Value, E> {
        if value.unsigned_abs() > MAX_SAFE {
            return Err(E::custom("unsafe JSON integer"));
        }
        Ok(StrictJson(Value::from(value)))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> std::result::Result<Self::Value, E> {
        if value > MAX_SAFE {
            return Err(E::custom("unsafe JSON integer"));
        }
        Ok(StrictJson(Value::from(value)))
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> std::result::Result<Self::Value, E> {
        // JavaScript accepts 1.0, 1e0 and -0 as safe integer inputs.
        if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
            self.visit_i64(value as i64)
        } else {
            Err(E::custom("unsafe JSON integer"))
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut source: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut vec = Vec::new();
        while let Some(StrictJson(value)) = source.next_element()? {
            vec.push(value);
        }
        Ok(StrictJson(Value::Array(vec)))
    }

    fn visit_map<A: MapAccess<'de>>(
        self,
        mut source: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut map = Map::new();
        while let Some((key, StrictJson(value))) = source.next_entry::<String, StrictJson>()? {
            if map.insert(key, value).is_some() {
                return Err(serde::de::Error::custom("duplicate JSON binding"));
            }
        }
        Ok(StrictJson(Value::Object(map)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{decode, encode};

    #[test]
    fn integer_domain_and_key_order() {
        let source = br#"{"2": -0, "10": [1.0, 1e0, -2, null], "n": 9007199254740991}"#;
        let parsed: Value = decode(source).unwrap();
        assert_eq!(
            encode(&parsed).unwrap(),
            r#"{"10":[1,1,-2,null],"2":0,"n":9007199254740991}"#
        );
        assert_eq!(
            encode(&serde_json::json!({"": 1, "𐀀": 2})).unwrap(),
            r#"{"𐀀":2,"":1}"#
        );
        for invalid in [
            br#"{"x":{"a":1,"\u0061":2}}"#.as_slice(),
            b"9007199254740992",
            b"1.5",
        ] {
            assert!(decode::<Value>(invalid).is_err());
        }
    }
}
