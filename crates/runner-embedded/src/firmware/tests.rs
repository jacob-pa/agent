use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use anyhow::anyhow;
use embassy_futures::select::{Either3, select3};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

use super::*;
use crate::files::FlashFiles;
use crate::loopback::{on_stack, serve_udp};
use crate::memory::FlashMemory;
use crate::ram_flash::RamFlash;
use crate::tools::sniff::SnifferSpy;
use crate::tools::status::ChipSpy;

const MINIMAL: &str = "[agent]\nmodel = \"m\"\nmax_tokens = 4096\n[runner]\nlisten_port = 7801\n";
const EVERY_KIT: &str = "
[tools.discover]
[tools.scan]
[tools.sniff]
[tools.network]
[tools.status]
[tools.time]
server = \"pool.ntp.org\"
[tools.memory]
[tools.files]
serve_ports = [80, 8080]
[tools.shutdown]
[tools.agents.pi]
url = \"ws://10.0.0.1:7800/ws\"
description = \"The Pi.\"
[tools.agents.nas]
url = \"ws://10.0.0.2:7800/ws\"
description = \"The NAS.\"
";

struct FixedEntropy;

impl Entropy for FixedEntropy {
    fn random(&self) -> u32 {
        4
    }
}

#[derive(Default)]
struct Failures {
    memory: bool,
    files: bool,
    chip: bool,
    sniffer: bool,
}

struct FakeBoard {
    stack: Stack<'static>,
    failures: Failures,
    opened: &'static RefCell<Vec<&'static str>>,
}

#[async_trait::async_trait(?Send)]
impl Board for FakeBoard {
    type Memory = FlashMemory<RamFlash>;
    type Files = FlashFiles<RamFlash>;
    type Chip = ChipSpy;
    type Sniffer = SnifferSpy;

    fn stack(&self) -> Stack<'static> {
        self.stack
    }

    fn entropy(&self) -> &'static dyn Entropy {
        &FixedEntropy
    }

    fn radio(&self) -> &'static Radio {
        leak(Radio::new())
    }

    async fn open_memory(&mut self) -> anyhow::Result<&'static Self::Memory> {
        self.open("memory", self.failures.memory)?;
        Ok(leak(FlashMemory::new(RamFlash::new(4))?))
    }

    async fn open_files(&mut self) -> anyhow::Result<&'static Self::Files> {
        self.open("files", self.failures.files)?;
        Ok(leak(FlashFiles::new(RamFlash::new(8))?))
    }

    fn open_chip(&mut self) -> anyhow::Result<Self::Chip> {
        self.open("chip", self.failures.chip)?;
        Ok(ChipSpy::default())
    }

    fn open_sniffer(&mut self) -> anyhow::Result<Self::Sniffer> {
        self.open("sniffer", self.failures.sniffer)?;
        Ok(SnifferSpy::default())
    }
}

impl FakeBoard {
    fn new(stack: Stack<'static>, failures: Failures) -> Self {
        Self {
            stack,
            failures,
            opened: leak(RefCell::new(Vec::new())),
        }
    }

    fn open(&self, part: &'static str, fails: bool) -> anyhow::Result<()> {
        self.opened.borrow_mut().push(part);
        match fails {
            true => Err(anyhow!("the {part} would not open")),
            false => Ok(()),
        }
    }
}

fn config(tools: &str) -> Config {
    toml::from_str(&format!("{MINIMAL}{tools}")).unwrap()
}

fn secrets() -> Secrets {
    Secrets {
        wifi_ssid: "home",
        wifi_password: "secret",
        api_key: "key",
        ca_certificate: b"certificate",
    }
}

/// Starts the firmware with `tools` and `failures`, giving what it started and the parts opened.
async fn started(
    tools: &str,
    failures: Failures,
) -> (anyhow::Result<Firmware>, Vec<&'static str>) {
    let config = config(tools);
    on_stack(async |stack| {
        let board = FakeBoard::new(stack, failures);
        let opened = board.opened;
        let firmware = start(board, config, &secrets()).await;
        (firmware, opened.take())
    })
    .await
}

/// The names of the tools the firmware gives the agent for `tools`.
async fn tool_names(tools: &str) -> Vec<String> {
    let config = config(tools);
    on_stack(async |stack| {
        let mut board = FakeBoard::new(stack, Failures::default());
        let hub = start_hub().await.unwrap();
        let time = start_clock(stack, &config.tools);
        let clock = time.map(|time| time.clock as &'static dyn WallClock);
        let sites = leak(Sites::new(config.site_ports().to_vec()));
        let parts = open_parts(&mut board, &config.tools).await.unwrap();
        let mut tools = device_tools(&board, hub, &config.tools, parts, sites, clock);
        peer_links(&board, hub, &config.tools, &mut tools).unwrap();
        Toolbox::new(tools)
            .definitions()
            .into_iter()
            .map(|spec| spec.name)
            .collect()
    })
    .await
}

#[tokio::test]
async fn without_kits_the_agent_can_only_wake_itself() {
    assert_eq!(tool_names("").await, ["wake_after"]);
}

#[tokio::test]
async fn every_kit_gives_the_agent_its_tools() {
    let mut names = tool_names(EVERY_KIT).await;
    names.sort();
    let mut expected = vec![
        "discover_devices",
        "dns_lookup",
        "ping",
        "scan_wifi",
        "sniff_stations",
        "chip_status",
        "wake_after",
        "shutdown",
        "wake_at",
        "get_time",
        "memory_list",
        "memory_get",
        "memory_set",
        "memory_delete",
        "file_list",
        "file_read",
        "file_write",
        "file_edit",
        "file_delete",
        "serve",
        "unserve",
        "ask_agent",
        "wait_for_agents",
    ];
    expected.sort();
    assert_eq!(names, expected);
}

#[tokio::test]
async fn without_kits_no_part_is_opened_and_only_clients_are_served() {
    let (firmware, opened) = started("", Failures::default()).await;
    let firmware = firmware.unwrap();
    assert!(opened.is_empty());
    assert_eq!(firmware.clients.port, 7801);
    assert!(firmware.sites.is_empty());
    assert!(firmware.peers.is_empty());
    assert!(firmware.time.is_none());
}

#[tokio::test]
async fn every_kit_opens_its_part_and_starts_its_servers() {
    let (firmware, opened) = started(EVERY_KIT, Failures::default()).await;
    let firmware = firmware.unwrap();
    assert_eq!(opened, ["memory", "files", "chip", "sniffer"]);
    let ports: Vec<u16> = firmware.sites.iter().map(|site| site.port).collect();
    assert_eq!(ports, [80, 8080]);
    let peers: Vec<&str> = firmware
        .peers
        .iter()
        .map(|link| link.peer.name.as_str())
        .collect();
    assert_eq!(peers, ["nas", "pi"]);
    assert!(firmware.time.is_some());
}

#[tokio::test]
async fn ports_to_serve_are_not_listened_on_without_the_files_kit() {
    let config = config("[tools.files]\nserve_ports = [80]\n");
    let sites = leak(Sites::new(config.site_ports().to_vec()));
    let servers = on_stack(async |stack| site_servers::<FlashFiles<RamFlash>>(stack, sites, None))
        .await;
    assert!(servers.is_empty());
}

async fn start_error(tools: &str, failures: Failures) -> String {
    let (firmware, _) = started(tools, failures).await;
    firmware.err().unwrap().to_string()
}

#[tokio::test]
async fn memory_that_will_not_open_stops_the_start() {
    let failures = Failures {
        memory: true,
        ..Failures::default()
    };
    assert_eq!(
        start_error("[tools.memory]\n", failures).await,
        "the memory would not open"
    );
}

#[tokio::test]
async fn files_that_will_not_open_stop_the_start() {
    let failures = Failures {
        files: true,
        ..Failures::default()
    };
    assert_eq!(
        start_error("[tools.files]\n", failures).await,
        "the files would not open"
    );
}

#[tokio::test]
async fn a_chip_that_will_not_open_stops_the_start() {
    let failures = Failures {
        chip: true,
        ..Failures::default()
    };
    assert_eq!(
        start_error("[tools.status]\n", failures).await,
        "the chip would not open"
    );
}

#[tokio::test]
async fn a_sniffer_that_will_not_open_stops_the_start() {
    let failures = Failures {
        sniffer: true,
        ..Failures::default()
    };
    assert_eq!(
        start_error("[tools.sniff]\n", failures).await,
        "the sniffer would not open"
    );
}

#[tokio::test]
async fn an_agents_kit_naming_no_agent_stops_the_start() {
    let error = start_error("[tools.agents]\n", Failures::default()).await;
    assert!(error.contains("names no agents"));
}

#[test]
fn the_socket_count_leaves_room_for_every_server() {
    assert_eq!(SOCKETS, 2 + 2 + 2 + 1 + 1 + 1 + 1 + 4);
}

#[tokio::test]
async fn the_chip_status_without_the_time_kit_tells_no_time() {
    assert_eq!(
        tool_names("[tools.status]\n").await,
        ["chip_status", "wake_after"]
    );
}

#[tokio::test]
async fn the_time_keeper_asks_its_server_for_the_time() {
    let config = config("[tools.time]\nserver = \"10.0.0.1\"\n");
    let asked = on_stack(async |stack| {
        let keeper = start_clock(stack, &config.tools).unwrap();
        let asked = Signal::<CriticalSectionRawMutex, usize>::new();
        let server = serve_udp(stack, crate::time::sntp::PORT, |request| {
            asked.signal(request.len());
            Vec::new()
        });
        match select3(keeper.keep(), server, asked.wait()).await {
            Either3::Third(length) => length,
        }
    })
    .await;
    assert_eq!(asked, crate::time::sntp::PACKET_BYTES);
}
