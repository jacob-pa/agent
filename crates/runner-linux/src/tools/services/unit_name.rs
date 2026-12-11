use anyhow::bail;

const MAX_SERVICE_NAME: usize = 256;

pub fn check_service_name(name: &str) -> anyhow::Result<()> {
    if name.is_empty() || name.len() > MAX_SERVICE_NAME {
        bail!("the service name must be 1 to {MAX_SERVICE_NAME} characters long");
    }
    if name.starts_with('-') || !name.chars().all(allowed_in_unit_name) {
        bail!("the service name may only hold letters, digits and : - _ . @ \\");
    }
    Ok(())
}

fn allowed_in_unit_name(character: char) -> bool {
    character.is_ascii_alphanumeric() || ":-_.@\\".contains(character)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_for(name: &str) -> String {
        check_service_name(name).unwrap_err().to_string()
    }

    #[test]
    fn unit_names_with_every_allowed_character_pass() {
        assert!(check_service_name("getty@tty1.service").is_ok());
        assert!(check_service_name("a-b_c:d\\x2de").is_ok());
    }

    #[test]
    fn empty_names_are_rejected() {
        assert_eq!(
            error_for(""),
            "the service name must be 1 to 256 characters long"
        );
    }

    #[test]
    fn overlong_names_are_rejected() {
        assert_eq!(
            error_for(&"a".repeat(MAX_SERVICE_NAME + 1)),
            "the service name must be 1 to 256 characters long"
        );
    }

    #[test]
    fn names_that_look_like_options_are_rejected() {
        assert_eq!(
            error_for("--file=/etc/shadow"),
            "the service name may only hold letters, digits and : - _ . @ \\"
        );
    }

    #[test]
    fn globs_spaces_and_paths_are_rejected() {
        for name in ["*", "web?", "[ab]", "a b", "../x", "a/b", "a\nb", "ä"] {
            assert!(check_service_name(name).is_err(), "{name:?}");
        }
    }
}
