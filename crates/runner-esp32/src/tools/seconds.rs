use anyhow::anyhow;
use serde_json::{Value, json};

pub struct SecondsRange {
    pub default: u64,
    pub max: u64,
}

impl SecondsRange {
    pub fn read(&self, input: &Value) -> anyhow::Result<u64> {
        match input.get("seconds") {
            None | Some(Value::Null) => Ok(self.default),
            Some(value) => value
                .as_u64()
                .filter(|seconds| (1..=self.max).contains(seconds))
                .ok_or_else(|| anyhow!("seconds must be a whole number from 1 to {}", self.max)),
        }
    }

    pub fn schema(&self, description: &str) -> Value {
        json!({
            "type": "object",
            "properties": {
                "seconds": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": self.max,
                    "description": alloc::format!("{description} Defaults to {}.", self.default),
                },
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANGE: SecondsRange = SecondsRange {
        default: 3,
        max: 10,
    };

    fn error_for(input: Value) -> String {
        RANGE.read(&input).unwrap_err().to_string()
    }

    #[test]
    fn missing_seconds_means_the_default() {
        assert_eq!(RANGE.read(&json!({})).unwrap(), 3);
    }

    #[test]
    fn null_seconds_means_the_default() {
        assert_eq!(RANGE.read(&json!({"seconds": null})).unwrap(), 3);
    }

    #[test]
    fn non_object_input_means_the_default() {
        assert_eq!(RANGE.read(&Value::Null).unwrap(), 3);
    }

    #[test]
    fn accepts_the_bounds() {
        assert_eq!(RANGE.read(&json!({"seconds": 1})).unwrap(), 1);
        assert_eq!(RANGE.read(&json!({"seconds": 10})).unwrap(), 10);
    }

    #[test]
    fn rejects_zero() {
        let error = error_for(json!({"seconds": 0}));
        assert_eq!(error, "seconds must be a whole number from 1 to 10");
    }

    #[test]
    fn rejects_more_than_the_maximum() {
        let error = error_for(json!({"seconds": 11}));
        assert_eq!(error, "seconds must be a whole number from 1 to 10");
    }

    #[test]
    fn rejects_fractions_negatives_and_strings() {
        for seconds in [json!(1.5), json!(-1), json!("2")] {
            let error = error_for(json!({ "seconds": seconds }));
            assert_eq!(error, "seconds must be a whole number from 1 to 10");
        }
    }

    #[test]
    fn schema_states_the_bounds_and_default() {
        let schema = RANGE.schema("How long to listen.");
        let seconds = &schema["properties"]["seconds"];
        assert_eq!(seconds["maximum"], 10);
        assert_eq!(seconds["description"], "How long to listen. Defaults to 3.");
        assert!(schema.get("required").is_none());
    }
}
