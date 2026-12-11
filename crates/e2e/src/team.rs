use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use anyhow::Context;
use llm::stub::{Call, Reply};
use tempfile::TempDir;
use tokio::process::Child;

use crate::net::wait_for_port;
use crate::system::{
    Binaries, Model, Ports, ask, config_text, recorded_stub_calls, spawn_runner, write_model_config,
};

pub struct Member {
    pub name: String,
    pub replies: Vec<Reply>,
    pub peers: Vec<String>,
}

pub struct Team {
    binaries: Binaries,
    agents: HashMap<String, Agent>,
    _dir: TempDir,
}

struct Agent {
    dir: PathBuf,
    config: PathBuf,
    _runner: Child,
}

impl Team {
    pub async fn start(members: Vec<Member>) -> anyhow::Result<Self> {
        let binaries = Binaries::build().await?;
        let dir = tempfile::tempdir()?;
        let ports = pick_ports(&members)?;
        let mut agents = HashMap::new();
        for member in members {
            let agent = start_agent(&binaries, dir.path(), &member, &ports).await?;
            agents.insert(member.name, agent);
        }
        Ok(Self {
            binaries,
            agents,
            _dir: dir,
        })
    }

    pub async fn ask(&self, agent: &str, message: &str) -> anyhow::Result<(ExitStatus, String)> {
        ask(&self.binaries.ui_linux, &self.agent(agent)?.config, message).await
    }

    pub fn stub_calls(&self, agent: &str) -> anyhow::Result<Vec<Call>> {
        recorded_stub_calls(&self.agent(agent)?.dir)
    }

    fn agent(&self, name: &str) -> anyhow::Result<&Agent> {
        self.agents
            .get(name)
            .with_context(|| format!("there is no agent called {name}"))
    }
}

fn pick_ports(members: &[Member]) -> anyhow::Result<HashMap<String, Ports>> {
    members
        .iter()
        .map(|member| Ok((member.name.clone(), Ports::pick()?)))
        .collect()
}

async fn start_agent(
    binaries: &Binaries,
    team_dir: &Path,
    member: &Member,
    ports: &HashMap<String, Ports>,
) -> anyhow::Result<Agent> {
    let dir = team_dir.join(&member.name);
    std::fs::create_dir(&dir)?;
    let own_ports = &ports[&member.name];
    let model_config = write_model_config(&dir, &Model::Stub(member.replies.clone()))?;
    let config = dir.join("agent.toml");
    let peers = peers_config(&member.peers, ports)?;
    std::fs::write(
        &config,
        config_text(&dir, &model_config, own_ports) + &peers,
    )?;
    let runner = spawn_runner(&binaries.runner, &config)?;
    wait_for_port(own_ports.runner).await?;
    Ok(Agent {
        dir,
        config,
        _runner: runner,
    })
}

fn peers_config(peers: &[String], ports: &HashMap<String, Ports>) -> anyhow::Result<String> {
    peers
        .iter()
        .map(|name| {
            let ports = ports
                .get(name)
                .with_context(|| format!("there is no agent called {name}"))?;
            Ok(peer_config(name, &ports.runner_url()))
        })
        .collect()
}

fn peer_config(name: &str, url: &str) -> String {
    format!(
        "\n[[peers]]\nname = \"{name}\"\nurl = \"{url}\"\ndescription = \"The agent {name}.\"\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports_of(names: &[&str]) -> HashMap<String, Ports> {
        names
            .iter()
            .map(|name| (name.to_string(), Ports::pick().unwrap()))
            .collect()
    }

    #[test]
    fn each_peer_is_listed_with_the_url_of_its_runner() {
        let ports = ports_of(&["a", "b"]);
        let text = peers_config(&["a".into(), "b".into()], &ports).unwrap();
        let config: toml::Table = text.parse().unwrap();
        let peers = config["peers"].as_array().unwrap();
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[1]["name"].as_str(), Some("b"));
        assert_eq!(
            peers[1]["url"].as_str(),
            Some(ports["b"].runner_url().as_str())
        );
        assert_eq!(peers[1]["description"].as_str(), Some("The agent b."));
    }

    #[test]
    fn an_agent_without_peers_has_none_listed() {
        assert_eq!(peers_config(&[], &ports_of(&["a"])).unwrap(), "");
    }

    #[test]
    fn a_peer_outside_the_team_is_an_error() {
        let error = peers_config(&["z".into()], &ports_of(&["a"])).unwrap_err();
        assert_eq!(error.to_string(), "there is no agent called z");
    }
}
