use anyhow::anyhow;
use serde_json::Value;

pub fn string<'a>(input: &'a Value, field: &str) -> anyhow::Result<&'a str> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{field} must be a string"))
}

pub fn positive(input: &Value, field: &str, default: usize) -> anyhow::Result<usize> {
    match input.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|&number| number >= 1)
            .and_then(|number| usize::try_from(number).ok())
            .ok_or_else(|| anyhow!("{field} must be a whole number of at least 1")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn limit_of(input: Value) -> anyhow::Result<usize> {
        positive(&input, "limit", 7)
    }

    #[test]
    fn strings_are_taken() {
        assert_eq!(string(&json!({"name": "web"}), "name").unwrap(), "web");
    }

    #[test]
    fn missing_or_other_values_are_not_strings() {
        for input in [json!({}), json!({"name": 1}), json!({"name": null})] {
            let error = string(&input, "name").unwrap_err();
            assert_eq!(error.to_string(), "name must be a string");
        }
    }

    #[test]
    fn missing_field_gives_the_default() {
        assert_eq!(limit_of(json!({})).unwrap(), 7);
    }

    #[test]
    fn null_gives_the_default() {
        assert_eq!(limit_of(json!({"limit": null})).unwrap(), 7);
    }

    #[test]
    fn whole_numbers_are_taken() {
        assert_eq!(limit_of(json!({"limit": 3})).unwrap(), 3);
    }

    #[test]
    fn zero_is_rejected() {
        let error = limit_of(json!({"limit": 0})).unwrap_err();
        assert_eq!(
            error.to_string(),
            "limit must be a whole number of at least 1"
        );
    }

    #[test]
    fn other_values_are_rejected() {
        for value in [json!(-1), json!(1.5), json!("2"), json!(true)] {
            assert!(limit_of(json!({ "limit": value })).is_err());
        }
    }
}
