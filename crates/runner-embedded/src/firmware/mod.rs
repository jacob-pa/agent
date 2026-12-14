//! Builds the agent and its servers from what a [`Board`] provides, so a chip's crate only opens
//! its peripherals and gives each server a task.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use embassy_net::Stack;
use llm::Transport;
use runner::agent::Agent;
use runner::platform::files::Files;
use runner::platform::memory::Memory;
use runner::platform::store::MemoryStore;
use runner::platform::wall_clock::WallClock;
use runner::session::Session;
use runner::sites::Sites;
use runner::tools::ask_agent::{agent_tools, peers};
use runner::tools::files::{Access, file_tools, site_tools};
use runner::tools::get_time::GetTimeTool;
use runner::tools::memory::memory_tools;
use runner::tools::shutdown::RestartableShutdownTool;
use runner::tools::wake_after::WakeAfterTool;
use runner::tools::wake_at::WakeAtTool;
use runner::tools::{AnyTool, Toolbox};
use runner::{Hub, leak};

use crate::agents::{LINK_SOCKETS, PeerLink, Requests};
use crate::config::{Config, ExecutorConfig, TimeSettings, ToolsConfig};
use crate::executor::ToolServer;
use crate::platform::clock::EmbassyClock;
use crate::platform::credentials::ApiKey;
use crate::platform::entropy::Entropy;
use crate::platform::http::EmbassyHttp;
use crate::platform::multicast::EmbassyMulticast;
use crate::platform::network::EmbassyNetwork;
use crate::platform::time_server::SntpServer;
use crate::platform::timer::EmbassyTimer;
use crate::radio::Radio;
use crate::secrets::Secrets;
use crate::site::SiteServer;
use crate::time::SntpClock;
use crate::tools::discover::DiscoverTool;
use crate::tools::scan::ScanTool;
use crate::tools::sniff::{SniffTool, Sniffer};
use crate::tools::status::{Chip, StatusTool};
use crate::websocket::ClientServer;

#[cfg(test)]
mod tests;

const EVENT_BACKLOG: usize = 256;
const DHCP_AND_DNS_SOCKETS: usize = 2;

/// The sockets the board's stack needs room for: one for each that the firmware may open at once.
pub const SOCKETS: usize = DHCP_AND_DNS_SOCKETS
    + crate::websocket::SOCKETS
    + crate::site::SOCKETS
    + crate::platform::http::SOCKETS
    + crate::platform::multicast::SOCKETS
    + crate::platform::network::SOCKETS
    + crate::platform::time_server::SOCKETS
    + LINK_SOCKETS;

/// What a chip gives the firmware. Each `open_*` is called at most once, and only when the
/// config turns on the tools that need it.
#[async_trait::async_trait(?Send)]
pub trait Board {
    type Memory: Memory + 'static;
    type Files: Files + 'static;
    type Chip: Chip + 'static;
    type Sniffer: Sniffer + 'static;

    fn stack(&self) -> Stack<'static>;
    fn entropy(&self) -> &'static dyn Entropy;
    /// Answered by the chip's Wi-Fi task.
    fn radio(&self) -> &'static Radio;
    async fn open_memory(&mut self) -> anyhow::Result<&'static Self::Memory>;
    async fn open_files(&mut self) -> anyhow::Result<&'static Self::Files>;
    fn open_chip(&mut self) -> anyhow::Result<Self::Chip>;
    fn open_sniffer(&mut self) -> anyhow::Result<Self::Sniffer>;
}

/// The agent, and the servers the chip's crate runs each in a task of its own.
pub struct Firmware {
    pub agent: Agent,
    pub clients: ClientServer,
    pub sites: Vec<SiteServer>,
    pub peers: Vec<PeerLink>,
    pub time: Option<TimeKeeper>,
}

/// The tool server and the servers beside it, for a device that only runs tools for a host.
pub struct ExecutorFirmware {
    pub tools: ToolServer,
    pub sites: Vec<SiteServer>,
    pub time: Option<TimeKeeper>,
}

/// Keeps the agent's wall clock in step with an SNTP server.
#[derive(Clone, Copy)]
pub struct TimeKeeper {
    pub clock: &'static SntpClock,
    pub server: &'static SntpServer,
}

impl TimeKeeper {
    pub async fn keep(self) -> ! {
        crate::time::keep_synced(self.clock, self.server).await
    }
}

pub async fn start<B: Board>(
    mut board: B,
    config: Config,
    secrets: &Secrets,
) -> anyhow::Result<Firmware> {
    let hub = start_hub().await?;
    let stack = board.stack();
    let time = start_clock(stack, &config.tools);
    let sites = leak(Sites::new(config.site_ports().to_vec()));
    let parts = open_parts(&mut board, &config.tools).await?;
    let site_files = parts.files;
    let clock = time.map(|time| time.clock as &'static dyn WallClock);
    let mut tools = device_tools(&board, &config.tools, parts, sites, clock);
    tools.extend(agent_tools_of_the_hub(hub, &config.tools, clock));
    let peers = peer_links(&board, hub, &config.tools, &mut tools)?;
    Ok(Firmware {
        clients: ClientServer {
            stack,
            hub,
            clients: leak(config.runner.clients.clone()),
            port: config.runner.listen_port,
        },
        sites: site_servers(stack, sites, site_files),
        peers,
        time,
        agent: build_agent(&board, hub, config, secrets, Toolbox::new(tools)),
    })
}

pub async fn start_executor<B: Board>(
    mut board: B,
    config: ExecutorConfig,
) -> anyhow::Result<ExecutorFirmware> {
    let stack = board.stack();
    let time = start_clock(stack, &config.tools);
    let sites = leak(Sites::new(config.site_ports().to_vec()));
    let parts = open_parts(&mut board, &config.tools).await?;
    let site_files = parts.files;
    let clock = time.map(|time| time.clock as &'static dyn WallClock);
    let tools = device_tools(&board, &config.tools, parts, sites, clock);
    Ok(ExecutorFirmware {
        tools: ToolServer {
            stack,
            toolbox: leak(Toolbox::new(tools)),
            clients: leak(config.executor.clients),
            port: config.executor.listen_port,
        },
        sites: site_servers(stack, sites, site_files),
        time,
    })
}

async fn start_hub() -> anyhow::Result<&'static Hub> {
    let session = Session::load(Box::new(MemoryStore::default())).await?;
    Ok(Hub::start(session, EVENT_BACKLOG))
}

fn start_clock(stack: Stack<'static>, kits: &ToolsConfig) -> Option<TimeKeeper> {
    let TimeSettings { server } = kits.time.as_ref()?;
    Some(TimeKeeper {
        clock: leak(SntpClock::new(server.clone(), leak(EmbassyClock))),
        server: leak(SntpServer::new(stack, server.clone())),
    })
}

/// The parts of the board the config asks for, opened.
struct Parts<B: Board> {
    memory: Option<&'static B::Memory>,
    files: Option<&'static B::Files>,
    chip: Option<B::Chip>,
    sniffer: Option<B::Sniffer>,
}

async fn open_parts<B: Board>(board: &mut B, kits: &ToolsConfig) -> anyhow::Result<Parts<B>> {
    let memory = match kits.memory {
        Some(_) => Some(board.open_memory().await?),
        None => None,
    };
    let files = match kits.files {
        Some(_) => Some(board.open_files().await?),
        None => None,
    };
    Ok(Parts {
        memory,
        files,
        chip: kits
            .status
            .as_ref()
            .map(|_| board.open_chip())
            .transpose()?,
        sniffer: kits
            .sniff
            .as_ref()
            .map(|_| board.open_sniffer())
            .transpose()?,
    })
}

fn device_tools<B: Board>(
    board: &B,
    kits: &ToolsConfig,
    parts: Parts<B>,
    sites: &'static Sites,
    clock: Option<&'static dyn WallClock>,
) -> Vec<Box<dyn AnyTool>> {
    let mut tools = network_tools(board, kits);
    tools.extend(radio_tools(board, kits, parts.sniffer));
    if let Some(chip) = parts.chip {
        tools.push(Box::new(status_tool(chip, clock)));
    }
    if let Some(clock) = clock {
        tools.push(Box::new(GetTimeTool::new(clock)));
    }
    if let Some(memory) = parts.memory {
        tools.extend(memory_tools(memory));
    }
    if let Some(files) = parts.files {
        tools.extend(file_tools(files, Access::ReadWrite));
        tools.extend(site_tools(files, sites));
    }
    tools
}

// The tools that need the agent's session: they stay with the agent, so a host has its own.
fn agent_tools_of_the_hub(
    hub: &'static Hub,
    kits: &ToolsConfig,
    clock: Option<&'static dyn WallClock>,
) -> Vec<Box<dyn AnyTool>> {
    let mut tools: Vec<Box<dyn AnyTool>> = vec![Box::new(WakeAfterTool::new(hub))];
    if kits.shutdown.is_some() {
        tools.push(Box::new(RestartableShutdownTool::new(hub)));
    }
    if let Some(clock) = clock {
        tools.push(Box::new(WakeAtTool::new(hub, clock)));
    }
    tools
}

fn network_tools<B: Board>(board: &B, kits: &ToolsConfig) -> Vec<Box<dyn AnyTool>> {
    let mut tools: Vec<Box<dyn AnyTool>> = Vec::new();
    if kits.discover.is_some() {
        tools.push(Box::new(DiscoverTool::new(EmbassyMulticast::new(
            board.stack(),
        ))));
    }
    if kits.network.is_some() {
        let network = leak(EmbassyNetwork::new(board.stack()));
        tools.extend(runner::tools::network::network_tools(network));
    }
    tools
}

fn radio_tools<B: Board>(
    board: &B,
    kits: &ToolsConfig,
    sniffer: Option<B::Sniffer>,
) -> Vec<Box<dyn AnyTool>> {
    let mut tools: Vec<Box<dyn AnyTool>> = Vec::new();
    if kits.scan.is_some() {
        tools.push(Box::new(ScanTool::new(board.radio())));
    }
    if let Some(sniffer) = sniffer {
        tools.push(Box::new(SniffTool::new(sniffer)));
    }
    tools
}

fn status_tool<C: Chip>(chip: C, clock: Option<&'static dyn WallClock>) -> StatusTool<C> {
    let tool = StatusTool::new(chip);
    match clock {
        Some(clock) => tool.with_time(clock),
        None => tool,
    }
}

// Each agent gets a link that talks to it when it is asked.
fn peer_links<B: Board>(
    board: &B,
    hub: &'static Hub,
    kits: &ToolsConfig,
    tools: &mut Vec<Box<dyn AnyTool>>,
) -> anyhow::Result<Vec<PeerLink>> {
    let Some(settings) = &kits.agents else {
        return Ok(Vec::new());
    };
    let peers = peers(settings)?;
    let requests = leak(Requests::new(&peers));
    let links = peers
        .iter()
        .map(|peer| PeerLink::new(hub, board.stack(), requests, peer.clone(), board.entropy()))
        .collect();
    tools.extend(agent_tools(hub, peers, Box::new(requests)));
    Ok(links)
}

// Without the files kit there is nothing to serve, so no port is listened on.
fn site_servers<F: Files + 'static>(
    stack: Stack<'static>,
    sites: &'static Sites,
    files: Option<&'static F>,
) -> Vec<SiteServer> {
    let Some(files) = files else {
        return Vec::new();
    };
    sites
        .ports()
        .iter()
        .map(|&port| SiteServer {
            stack,
            port,
            sites,
            files,
        })
        .collect()
}

fn build_agent<B: Board>(
    board: &B,
    hub: &'static Hub,
    config: Config,
    secrets: &Secrets,
    tools: Toolbox,
) -> Agent {
    let http = EmbassyHttp::new(board.stack(), secrets.ca_certificate, board.entropy());
    let transport = Transport::new(
        Box::new(http),
        Box::new(ApiKey(secrets.api_key)),
        Box::new(EmbassyTimer),
    );
    Agent::new(
        hub,
        llm::build_model(config.agent.llm, transport),
        tools,
        Box::new(EmbassyClock),
        config.agent.max_steps_per_turn,
    )
    .with_power_saving(Box::new(board.radio()))
}
