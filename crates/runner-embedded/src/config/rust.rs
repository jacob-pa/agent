//! Writes a config out as a Rust expression that builds it. Each struct is taken apart field by
//! field, so a setting added to any of these types fails to compile here until it is written out.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use llm::config::{LlmConfig, ThinkingDisplay};
use llm::providers::Provider;
use runner::clients::ClientsConfig;
use runner::config::AgentConfig;
use runner::tools::ask_agent::PeerSettings;

use super::{
    Config, ExecutorConfig, FilesSettings, NoSettings, RunnerConfig, TimeSettings, ToolsConfig,
};

pub trait ToRust {
    fn to_rust(&self) -> String;
}

impl ToRust for Config {
    fn to_rust(&self) -> String {
        let Config {
            agent,
            runner,
            tools,
        } = self;
        structure(
            "::runner_embedded::config::Config",
            &[("agent", agent), ("runner", runner), ("tools", tools)],
        )
    }
}

impl ToRust for ExecutorConfig {
    fn to_rust(&self) -> String {
        let ExecutorConfig { executor, tools } = self;
        structure(
            "::runner_embedded::config::ExecutorConfig",
            &[("executor", executor), ("tools", tools)],
        )
    }
}

impl ToRust for AgentConfig {
    fn to_rust(&self) -> String {
        let AgentConfig {
            llm,
            max_steps_per_turn,
        } = self;
        structure(
            "::runner::config::AgentConfig",
            &[("llm", llm), ("max_steps_per_turn", max_steps_per_turn)],
        )
    }
}

impl ToRust for LlmConfig {
    fn to_rust(&self) -> String {
        let LlmConfig {
            provider,
            model,
            max_tokens,
            effort,
            thinking_display,
            system_prompt,
            fallbacks,
            api_base,
        } = self;
        structure(
            "::llm::config::LlmConfig",
            &[
                ("provider", provider),
                ("model", model),
                ("max_tokens", max_tokens),
                ("effort", effort),
                ("thinking_display", thinking_display),
                ("system_prompt", system_prompt),
                ("fallbacks", fallbacks),
                ("api_base", api_base),
            ],
        )
    }
}

impl ToRust for RunnerConfig {
    fn to_rust(&self) -> String {
        let RunnerConfig {
            listen_port,
            clients,
        } = self;
        structure(
            "::runner_embedded::config::RunnerConfig",
            &[("listen_port", listen_port), ("clients", clients)],
        )
    }
}

impl ToRust for ClientsConfig {
    fn to_rust(&self) -> String {
        let ClientsConfig { allowed_origins } = self;
        structure(
            "::runner::clients::ClientsConfig",
            &[("allowed_origins", allowed_origins)],
        )
    }
}

impl ToRust for ToolsConfig {
    fn to_rust(&self) -> String {
        let ToolsConfig {
            discover,
            scan,
            sniff,
            status,
            memory,
            files,
            network,
            agents,
            time,
            shutdown,
        } = self;
        structure(
            "::runner_embedded::config::ToolsConfig",
            &[
                ("discover", discover),
                ("scan", scan),
                ("sniff", sniff),
                ("status", status),
                ("memory", memory),
                ("files", files),
                ("network", network),
                ("agents", agents),
                ("time", time),
                ("shutdown", shutdown),
            ],
        )
    }
}

impl ToRust for PeerSettings {
    fn to_rust(&self) -> String {
        let PeerSettings {
            url,
            description,
            deadline_seconds,
        } = self;
        structure(
            "::runner::tools::ask_agent::PeerSettings",
            &[
                ("url", url),
                ("description", description),
                ("deadline_seconds", deadline_seconds),
            ],
        )
    }
}

impl ToRust for FilesSettings {
    fn to_rust(&self) -> String {
        let FilesSettings { serve_ports } = self;
        structure(
            "::runner_embedded::config::FilesSettings",
            &[("serve_ports", serve_ports)],
        )
    }
}

impl ToRust for NoSettings {
    fn to_rust(&self) -> String {
        "::runner_embedded::config::NoSettings {}".into()
    }
}

impl ToRust for TimeSettings {
    fn to_rust(&self) -> String {
        let TimeSettings { server } = self;
        structure(
            "::runner_embedded::config::TimeSettings",
            &[("server", server)],
        )
    }
}

// The derived Debug of a unit variant is its name.
impl ToRust for Provider {
    fn to_rust(&self) -> String {
        format!("::llm::providers::Provider::{self:?}")
    }
}

impl ToRust for ThinkingDisplay {
    fn to_rust(&self) -> String {
        format!("::llm::config::ThinkingDisplay::{self:?}")
    }
}

// Debug writes a str as a Rust string literal, escapes included.
impl ToRust for String {
    fn to_rust(&self) -> String {
        format!("::alloc::string::String::from({self:?})")
    }
}

impl ToRust for u16 {
    fn to_rust(&self) -> String {
        format!("{self}")
    }
}

impl ToRust for u32 {
    fn to_rust(&self) -> String {
        format!("{self}")
    }
}

impl ToRust for u64 {
    fn to_rust(&self) -> String {
        format!("{self}")
    }
}

impl ToRust for bool {
    fn to_rust(&self) -> String {
        format!("{self}")
    }
}

impl<T: ToRust> ToRust for Option<T> {
    fn to_rust(&self) -> String {
        match self {
            Some(value) => format!("::core::option::Option::Some({})", value.to_rust()),
            None => "::core::option::Option::None".into(),
        }
    }
}

impl<T: ToRust> ToRust for Vec<T> {
    fn to_rust(&self) -> String {
        format!("::alloc::vec![{}]", listed(self.iter().map(T::to_rust)))
    }
}

impl<V: ToRust> ToRust for BTreeMap<String, V> {
    fn to_rust(&self) -> String {
        let entries = self
            .iter()
            .map(|(key, value)| format!("({}, {})", key.to_rust(), value.to_rust()));
        format!(
            "::alloc::collections::BTreeMap::from([{}])",
            listed(entries)
        )
    }
}

fn structure(path: &str, fields: &[(&str, &dyn ToRust)]) -> String {
    let fields = fields
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_rust()));
    format!("{path} {{ {} }}", listed(fields))
}

fn listed(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn llm_config() -> LlmConfig {
        LlmConfig {
            provider: Provider::OpenAi,
            model: "m".into(),
            max_tokens: 7,
            effort: Some("low".into()),
            thinking_display: ThinkingDisplay::Omitted,
            system_prompt: "s".into(),
            fallbacks: false,
            api_base: None,
        }
    }

    #[test]
    fn a_string_is_a_literal_with_its_escapes() {
        assert_eq!(
            String::from("say \"hi\"\n").to_rust(),
            r#"::alloc::string::String::from("say \"hi\"\n")"#
        );
    }

    #[test]
    fn numbers_and_bools_are_written_as_literals() {
        assert_eq!(7u16.to_rust(), "7");
        assert_eq!(4096u32.to_rust(), "4096");
        assert_eq!(600u64.to_rust(), "600");
        assert_eq!(true.to_rust(), "true");
    }

    #[test]
    fn an_option_is_some_or_none() {
        assert_eq!(Some(1u16).to_rust(), "::core::option::Option::Some(1)");
        assert_eq!(None::<u16>.to_rust(), "::core::option::Option::None");
    }

    #[test]
    fn a_vec_lists_its_items() {
        assert_eq!(alloc::vec![1u16, 2].to_rust(), "::alloc::vec![1, 2]");
        assert_eq!(Vec::<u16>::new().to_rust(), "::alloc::vec![]");
    }

    #[test]
    fn a_map_lists_its_entries_in_order() {
        let map = BTreeMap::from([(String::from("b"), 2u16), (String::from("a"), 1)]);
        assert_eq!(
            map.to_rust(),
            "::alloc::collections::BTreeMap::from([\
             (::alloc::string::String::from(\"a\"), 1), \
             (::alloc::string::String::from(\"b\"), 2)])"
        );
    }

    #[test]
    fn an_agent_is_written_field_by_field() {
        let peer = PeerSettings {
            url: "ws://a".into(),
            description: "d".into(),
            deadline_seconds: 5,
        };
        assert_eq!(
            peer.to_rust(),
            "::runner::tools::ask_agent::PeerSettings { \
             url: ::alloc::string::String::from(\"ws://a\"), \
             description: ::alloc::string::String::from(\"d\"), deadline_seconds: 5 }"
        );
    }

    #[test]
    fn every_provider_is_written_as_its_variant() {
        assert_eq!(
            Provider::Anthropic.to_rust(),
            "::llm::providers::Provider::Anthropic"
        );
        assert_eq!(
            Provider::OpenAi.to_rust(),
            "::llm::providers::Provider::OpenAi"
        );
        assert_eq!(
            Provider::Gemini.to_rust(),
            "::llm::providers::Provider::Gemini"
        );
    }

    #[test]
    fn thinking_display_is_written_as_its_variant() {
        assert_eq!(
            ThinkingDisplay::Summarized.to_rust(),
            "::llm::config::ThinkingDisplay::Summarized"
        );
        assert_eq!(
            ThinkingDisplay::Omitted.to_rust(),
            "::llm::config::ThinkingDisplay::Omitted"
        );
    }

    #[test]
    fn the_model_settings_are_written_field_by_field() {
        assert_eq!(
            llm_config().to_rust(),
            "::llm::config::LlmConfig { \
             provider: ::llm::providers::Provider::OpenAi, \
             model: ::alloc::string::String::from(\"m\"), \
             max_tokens: 7, \
             effort: ::core::option::Option::Some(::alloc::string::String::from(\"low\")), \
             thinking_display: ::llm::config::ThinkingDisplay::Omitted, \
             system_prompt: ::alloc::string::String::from(\"s\"), \
             fallbacks: false, \
             api_base: ::core::option::Option::None }"
        );
    }

    #[test]
    fn the_whole_config_nests_its_sections() {
        let config = Config {
            agent: AgentConfig {
                llm: llm_config(),
                max_steps_per_turn: 3,
            },
            runner: RunnerConfig {
                listen_port: 80,
                clients: ClientsConfig {
                    allowed_origins: alloc::vec!["http://a".into()],
                },
            },
            tools: ToolsConfig {
                sniff: Some(NoSettings {}),
                files: Some(FilesSettings {
                    serve_ports: alloc::vec![8080],
                }),
                time: Some(TimeSettings { server: "t".into() }),
                ..ToolsConfig::default()
            },
        };
        let none = "::core::option::Option::None";
        let expected = format!(
            "::runner_embedded::config::Config {{ \
             agent: ::runner::config::AgentConfig {{ llm: {}, max_steps_per_turn: 3 }}, \
             runner: ::runner_embedded::config::RunnerConfig {{ listen_port: 80, \
             clients: ::runner::clients::ClientsConfig {{ \
             allowed_origins: ::alloc::vec![::alloc::string::String::from(\"http://a\")] }} }}, \
             tools: ::runner_embedded::config::ToolsConfig {{ discover: {none}, scan: {none}, \
             sniff: ::core::option::Option::Some(::runner_embedded::config::NoSettings {{}}), \
             status: {none}, memory: {none}, \
             files: ::core::option::Option::Some(::runner_embedded::config::FilesSettings {{ \
             serve_ports: ::alloc::vec![8080] }}), network: {none}, agents: {none}, \
             time: ::core::option::Option::Some(::runner_embedded::config::TimeSettings {{ \
             server: ::alloc::string::String::from(\"t\") }}), shutdown: {none} }} }}",
            llm_config().to_rust()
        );
        assert_eq!(config.to_rust(), expected);
    }

    #[test]
    fn an_executor_config_is_written_field_by_field() {
        let config = ExecutorConfig {
            executor: RunnerConfig {
                listen_port: 7821,
                clients: ClientsConfig::default(),
            },
            tools: ToolsConfig::default(),
        };
        let rust = config.to_rust();
        assert!(rust.starts_with("::runner_embedded::config::ExecutorConfig { executor: "));
        assert!(rust.contains("listen_port: 7821"));
        assert!(rust.contains("tools: ::runner_embedded::config::ToolsConfig {"));
    }
}
