use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;

use anyhow::anyhow;
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub fn parse<T: DeserializeOwned>(input: &Value) -> anyhow::Result<T> {
    T::deserialize(input).map_err(|error| anyhow!("invalid input: {error}"))
}

pub fn schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft2020_12().with(|settings| {
        settings.meta_schema = None;
        settings.inline_subschemas = true;
    });
    let mut schema = settings.into_generator().into_root_schema_for::<T>();
    schema.remove("title");
    schema.to_value()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoToolConfig {}

impl JsonSchema for NoToolConfig {
    fn schema_name() -> Cow<'static, str> {
        "NoToolConfig".into()
    }

    // OpenAI refuses an object schema without `properties`, which the derive leaves out.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "object", "properties": {}, "additionalProperties": false})
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "u64")]
pub struct WholeNumber<const MIN: u64, const MAX: u64>(u64);

impl<const MIN: u64, const MAX: u64> WholeNumber<MIN, MAX> {
    pub fn get(self) -> u64 {
        self.0
    }

    fn range() -> String {
        match MAX {
            u64::MAX => format!("of at least {MIN}"),
            _ => format!("from {MIN} to {MAX}"),
        }
    }
}

impl<const MIN: u64, const MAX: u64> TryFrom<u64> for WholeNumber<MIN, MAX> {
    type Error = String;

    fn try_from(number: u64) -> Result<Self, String> {
        if !(MIN..=MAX).contains(&number) {
            return Err(format!(
                "expected a whole number {}, got {number}",
                Self::range()
            ));
        }
        Ok(Self(number))
    }
}

impl<const MIN: u64, const MAX: u64> JsonSchema for WholeNumber<MIN, MAX> {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        format!("WholeNumber_{MIN}_{MAX}").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        let mut schema = json_schema!({"type": "integer", "minimum": MIN});
        if MAX != u64::MAX {
            schema.insert("maximum".into(), MAX.into());
        }
        schema
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    type Small = WholeNumber<1, 10>;
    type Positive = WholeNumber<1, { u64::MAX }>;

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Counted {
        count: Option<Small>,
    }

    fn error_for<T: DeserializeOwned + core::fmt::Debug>(input: Value) -> String {
        parse::<T>(&input).unwrap_err().to_string()
    }

    #[test]
    fn numbers_in_range_are_taken() {
        assert_eq!(parse::<Small>(&json!(1)).unwrap().get(), 1);
        assert_eq!(parse::<Small>(&json!(10)).unwrap().get(), 10);
    }

    #[test]
    fn numbers_out_of_range_are_refused_with_the_range() {
        for number in [0, 11] {
            assert_eq!(
                error_for::<Small>(json!(number)),
                format!("invalid input: expected a whole number from 1 to 10, got {number}")
            );
        }
    }

    #[test]
    fn unbounded_numbers_are_refused_with_their_minimum() {
        assert_eq!(
            error_for::<Positive>(json!(0)),
            "invalid input: expected a whole number of at least 1, got 0"
        );
    }

    #[test]
    fn fractions_negatives_and_strings_are_refused() {
        for value in [json!(1.5), json!(-1), json!("2"), Value::Null] {
            assert!(parse::<Small>(&value).is_err(), "{value}");
        }
    }

    #[test]
    fn a_bounded_number_states_both_bounds_in_its_schema() {
        assert_eq!(
            schema::<Small>(),
            json!({"type": "integer", "minimum": 1, "maximum": 10})
        );
    }

    #[test]
    fn an_unbounded_number_states_only_its_minimum() {
        assert_eq!(
            schema::<Positive>(),
            json!({"type": "integer", "minimum": 1})
        );
    }

    #[test]
    fn each_range_has_its_own_schema_name() {
        assert_eq!(Small::schema_name(), "WholeNumber_1_10");
        assert_eq!(NoToolConfig::schema_name(), "NoToolConfig");
    }

    #[test]
    fn optional_fields_may_be_missing_or_null() {
        assert!(parse::<Counted>(&json!({})).unwrap().count.is_none());
        let counted = parse::<Counted>(&json!({"count": null})).unwrap();
        assert!(counted.count.is_none());
    }

    #[test]
    fn schemas_are_inlined_without_a_title_or_meta_schema() {
        assert_eq!(
            schema::<Counted>(),
            json!({
                "type": "object",
                "properties": {"count": {"type": ["integer", "null"], "minimum": 1, "maximum": 10}},
                "additionalProperties": false,
            })
        );
    }

    #[test]
    fn no_input_takes_an_empty_object_only() {
        assert!(parse::<NoToolConfig>(&json!({})).is_ok());
        assert_eq!(
            error_for::<NoToolConfig>(json!({"x": 1})),
            "invalid input: unknown field `x`, there are no fields"
        );
        assert_eq!(
            schema::<NoToolConfig>(),
            json!({"type": "object", "properties": {}, "additionalProperties": false})
        );
    }
}
