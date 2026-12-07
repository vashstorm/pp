//! Strict JSON parsers that reject duplicate object keys and non-finite numbers.

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::{collections::HashSet, fmt, marker::PhantomData};

trait StrictTarget: Sized {
    const EXPECTING: &'static str;

    fn null() -> Self;
    fn bool(v: bool) -> Self;
    fn number(n: Number) -> Self;
    fn string(s: String) -> Self;
    fn array(items: Vec<Self>) -> Self;
    fn parse_map<'de, A: MapAccess<'de>>(map: A) -> Result<Self, A::Error>;
}

struct StrictAdapter<T>(T);

impl<T: StrictTarget> StrictTarget for StrictAdapter<T> {
    const EXPECTING: &'static str = T::EXPECTING;
    fn null() -> Self {
        Self(T::null())
    }
    fn bool(v: bool) -> Self {
        Self(T::bool(v))
    }
    fn number(n: Number) -> Self {
        Self(T::number(n))
    }
    fn string(s: String) -> Self {
        Self(T::string(s))
    }
    fn array(items: Vec<Self>) -> Self {
        Self(T::array(items.into_iter().map(|i| i.0).collect()))
    }
    fn parse_map<'de, A: MapAccess<'de>>(map: A) -> Result<Self, A::Error> {
        T::parse_map(map).map(Self)
    }
}

impl<'de, T: StrictTarget> Deserialize<'de> for StrictAdapter<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct StrictVisitor<T>(PhantomData<T>);

        impl<'de, T: StrictTarget> Visitor<'de> for StrictVisitor<T> {
            type Value = StrictAdapter<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(T::EXPECTING)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(StrictAdapter::bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(StrictAdapter::number(Number::from(value)))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(StrictAdapter::number(Number::from(value)))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Number::from_f64(value)
                    .map(StrictAdapter::number)
                    .ok_or_else(|| E::custom("non-finite number"))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(StrictAdapter::string(value.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(StrictAdapter::string(value))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(StrictAdapter::null())
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(StrictAdapter::null())
            }

            fn visit_some<D2: Deserializer<'de>>(
                self,
                deserializer: D2,
            ) -> Result<Self::Value, D2::Error> {
                StrictAdapter::<T>::deserialize(deserializer)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(elem) = seq.next_element::<StrictAdapter<T>>()? {
                    items.push(elem);
                }
                Ok(StrictAdapter::array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                StrictAdapter::parse_map(map)
            }
        }

        deserializer.deserialize_any(StrictVisitor::<T>(PhantomData))
    }
}

impl StrictTarget for Value {
    const EXPECTING: &'static str = "a JSON value without duplicate keys";

    fn null() -> Self {
        Value::Null
    }
    fn bool(v: bool) -> Self {
        Value::Bool(v)
    }
    fn number(n: Number) -> Self {
        Value::Number(n)
    }
    fn string(s: String) -> Self {
        Value::String(s)
    }
    fn array(items: Vec<Self>) -> Self {
        Value::Array(items)
    }
    fn parse_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
        let mut entries = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if entries.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate key `{key}`")));
            }
            entries.insert(key, map.next_value::<StrictAdapter<Value>>()?.0);
        }
        Ok(Value::Object(entries))
    }
}

/// Parse a JSON document into [`serde_json::Value`], rejecting duplicate object keys, non-finite
/// numbers, and trailing non-whitespace tokens.
pub fn parse_value(text: &str) -> Result<Value, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let parsed = StrictAdapter::<Value>::deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(parsed.0)
}

/// JSON AST that preserves object key insertion order while rejecting duplicate keys.
#[derive(Clone, Debug, PartialEq)]
pub enum OrderedValue {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<OrderedValue>),
    Object(Vec<(String, OrderedValue)>),
}

impl OrderedValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            OrderedValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            OrderedValue::Number(number) => number.as_u64(),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            OrderedValue::Null => Value::Null,
            OrderedValue::Bool(value) => Value::Bool(*value),
            OrderedValue::Number(number) => Value::Number(number.clone()),
            OrderedValue::String(text) => Value::String(text.clone()),
            OrderedValue::Array(items) => {
                Value::Array(items.iter().map(OrderedValue::to_json).collect())
            }
            OrderedValue::Object(entries) => {
                let mut map = Map::new();
                for (key, value) in entries {
                    map.insert(key.clone(), value.to_json());
                }
                Value::Object(map)
            }
        }
    }
}

impl StrictTarget for OrderedValue {
    const EXPECTING: &'static str = "a JSON value";

    fn null() -> Self {
        OrderedValue::Null
    }
    fn bool(v: bool) -> Self {
        OrderedValue::Bool(v)
    }
    fn number(n: Number) -> Self {
        OrderedValue::Number(n)
    }
    fn string(s: String) -> Self {
        OrderedValue::String(s)
    }
    fn array(items: Vec<Self>) -> Self {
        OrderedValue::Array(items)
    }
    fn parse_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<Self, A::Error> {
        let mut entries: Vec<(String, OrderedValue)> = Vec::new();
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("duplicate key `{key}`")));
            }
            entries.push((key, map.next_value::<StrictAdapter<OrderedValue>>()?.0));
        }
        Ok(OrderedValue::Object(entries))
    }
}

impl<'de> Deserialize<'de> for OrderedValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        StrictAdapter::<OrderedValue>::deserialize(deserializer).map(|wrapped| wrapped.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_value_rejects_duplicate_keys_and_trailing_tokens() {
        assert!(parse_value(r#"{"a": 1, "b": {"x": 2}}"#).is_ok());

        let dup = parse_value(r#"{"a": 1, "a": 2}"#).unwrap_err();
        assert!(dup.to_string().contains("duplicate key"));

        let nested_dup = parse_value(r#"{"a": {"k": 1, "k": 2}}"#).unwrap_err();
        assert!(nested_dup.to_string().contains("duplicate key"));

        assert!(parse_value(r#"{"a": 1} {"b": 2}"#).is_err());
    }

    #[test]
    fn ordered_value_preserves_key_order_and_rejects_duplicates() {
        let val: OrderedValue = serde_json::from_str(r#"{"z": 1, "a": 2, "m": 3}"#).unwrap();
        let OrderedValue::Object(entries) = &val else {
            panic!("expected object");
        };
        let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["z", "a", "m"]);

        let dup: Result<OrderedValue, _> = serde_json::from_str(r#"{"k": 1, "k": 2}"#);
        assert!(dup.unwrap_err().to_string().contains("duplicate key `k`"));
    }
}
