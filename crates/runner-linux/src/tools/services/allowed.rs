use anyhow::bail;
use serde::Deserialize;

use crate::tools::services::unit_name::ServiceName;

const UNIT_TYPES: [&str; 11] = [
    "service",
    "socket",
    "device",
    "mount",
    "automount",
    "swap",
    "target",
    "path",
    "timer",
    "slice",
    "scope",
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Listed")]
pub enum AllowedServices {
    All,
    Only(Vec<String>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Listed {
    Word(String),
    Names(Vec<ServiceName>),
}

impl TryFrom<Listed> for AllowedServices {
    type Error = anyhow::Error;

    fn try_from(listed: Listed) -> anyhow::Result<Self> {
        match listed {
            Listed::Word(word) if word == "all" => Ok(Self::All),
            Listed::Word(word) => {
                bail!("services must be \"all\" or a list of names, not {word:?}")
            }
            Listed::Names(names) => Ok(Self::Only(names.iter().map(full_unit_name).collect())),
        }
    }
}

impl AllowedServices {
    pub fn check(&self, service: &ServiceName) -> anyhow::Result<()> {
        if self.permits(service) {
            return Ok(());
        }
        bail!(
            "{service} is not a service the agent may look at; it may look at {}",
            self.summary()
        )
    }

    pub fn summary(&self) -> String {
        match self {
            Self::All => "any service".into(),
            Self::Only(names) if names.is_empty() => "no services".into(),
            Self::Only(names) => format!("only {}", names.join(", ")),
        }
    }

    pub fn describe(&self, description: &str) -> String {
        match self {
            Self::All => description.into(),
            Self::Only(names) if names.is_empty() => {
                format!("{description} No service is allowed.")
            }
            Self::Only(names) => format!("{description} Allowed services: {}.", names.join(", ")),
        }
    }

    fn permits(&self, service: &ServiceName) -> bool {
        match self {
            Self::All => true,
            Self::Only(names) => names.contains(&full_unit_name(service)),
        }
    }
}

fn full_unit_name(service: &ServiceName) -> String {
    let name = service.as_str();
    match name.rsplit_once('.') {
        Some((_, unit_type)) if UNIT_TYPES.contains(&unit_type) => name.into(),
        _ => format!("{name}.service"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Section {
        services: AllowedServices,
    }

    fn parse(text: &str) -> Result<AllowedServices, toml::de::Error> {
        toml::from_str::<Section>(text).map(|section| section.services)
    }

    fn only(names: &[&str]) -> AllowedServices {
        parse(&format!("services = {names:?}")).unwrap()
    }

    #[test]
    fn all_allows_every_service() {
        let allowed = parse("services = \"all\"").unwrap();
        assert_eq!(allowed, AllowedServices::All);
        assert!(allowed.check(&"anything".into()).is_ok());
    }

    #[test]
    fn another_word_is_refused() {
        let error = parse("services = \"any\"").unwrap_err().to_string();
        assert!(
            error.contains("services must be \"all\" or a list of names, not \"any\""),
            "{error}"
        );
    }

    #[test]
    fn an_invalid_name_in_the_list_is_refused() {
        assert!(parse("services = [\"--root=/\"]").is_err());
    }

    #[test]
    fn a_value_of_another_type_is_refused() {
        assert!(parse("services = 1").is_err());
    }

    #[test]
    fn bare_names_in_the_list_mean_services() {
        assert_eq!(
            only(&["nginx", "getty@tty1", "web.timer", "a.b"]),
            AllowedServices::Only(vec![
                "nginx.service".into(),
                "getty@tty1.service".into(),
                "web.timer".into(),
                "a.b.service".into(),
            ])
        );
    }

    #[test]
    fn a_listed_service_is_allowed_with_or_without_its_suffix() {
        let allowed = only(&["nginx"]);
        assert!(allowed.check(&"nginx".into()).is_ok());
        assert!(allowed.check(&"nginx.service".into()).is_ok());
    }

    #[test]
    fn other_unit_types_must_match_in_full() {
        let allowed = only(&["web.timer"]);
        assert!(allowed.check(&"web.timer".into()).is_ok());
        assert!(allowed.check(&"web".into()).is_err());
    }

    #[test]
    fn an_unlisted_service_is_refused_naming_the_allowed_ones() {
        let error = only(&["nginx", "web"]).check(&"sshd".into()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "sshd is not a service the agent may look at; it may look at only nginx.service, \
             web.service"
        );
    }

    #[test]
    fn an_empty_list_allows_no_service() {
        let error = only(&[]).check(&"nginx".into()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "nginx is not a service the agent may look at; it may look at no services"
        );
    }

    #[test]
    fn all_is_summed_up_as_any_service() {
        assert_eq!(AllowedServices::All.summary(), "any service");
    }

    #[test]
    fn all_leaves_a_description_as_it_is() {
        assert_eq!(AllowedServices::All.describe("Reads."), "Reads.");
    }

    #[test]
    fn a_list_is_named_in_the_description() {
        assert_eq!(
            only(&["nginx", "web.timer"]).describe("Reads."),
            "Reads. Allowed services: nginx.service, web.timer."
        );
    }

    #[test]
    fn an_empty_list_is_stated_in_the_description() {
        assert_eq!(
            only(&[]).describe("Reads."),
            "Reads. No service is allowed."
        );
    }
}
