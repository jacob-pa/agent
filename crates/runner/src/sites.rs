//! The websites the agent serves from its files, one folder per configured port, and the answer
//! to each request, so both runners only pass requests in and write the answers out. Only `GET`
//! is served: visitors read pages and never reach the agent. A runner listens on a port only
//! while a folder is served there: its task for the port waits in [`Sites::until_served`], says
//! whether it could listen with [`Sites::listening`], which `serve` waits for, and stops when
//! [`Sites::until_unserved`] returns, saying so with [`Sites::stopped`]. What is served is kept in memory, so a
//! restart serves nothing until the agent calls `serve` again.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use anyhow::{anyhow, bail};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

use crate::platform::files::{FilePath, Files, Folder};

// The pages are the agent's own writing, served beside the runner, so they run in a sandbox with
// an opaque origin, and their scripts may not open connections or send forms: a page cannot reach
// the runner's WebSocket or send anything a visitor types anywhere.
// Header names are lowercase, as HTTP/2 requires and HTTP/1.1 allows.
pub const CONTENT_SECURITY_POLICY: &str =
    "sandbox allow-scripts; connect-src 'none'; form-action 'none'";
const SECURITY_HEADERS: [(&str, &str); 4] = [
    ("content-security-policy", CONTENT_SECURITY_POLICY),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("cache-control", "no-cache"),
];

type Wake = Signal<CriticalSectionRawMutex, ()>;

// Each port has one task waiting on `changed`, which wakes it whenever the port is served or
// unserved, and at most one `serve` waiting on `reported`, which wakes it when the task says
// whether it listens. Each checks the state after waking, so a wake-up missed while busy is
// never lost.
pub struct Sites {
    ports: Vec<u16>,
    changed: Vec<Wake>,
    reported: Vec<Wake>,
    served: Mutex<CriticalSectionRawMutex, RefCell<BTreeMap<u16, Folder>>>,
    listeners: Mutex<CriticalSectionRawMutex, RefCell<BTreeMap<u16, Listener>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Listener {
    Listening,
    Failed(String),
}

impl Sites {
    pub fn new(ports: Vec<u16>) -> Self {
        Self {
            changed: ports.iter().map(|_| Signal::new()).collect(),
            reported: ports.iter().map(|_| Signal::new()).collect(),
            ports,
            served: Mutex::new(RefCell::new(BTreeMap::new())),
            listeners: Mutex::new(RefCell::new(BTreeMap::new())),
        }
    }

    /// Waits until the port's task listens, or returns why it could not, in which case the port
    /// is no longer served.
    pub async fn until_listening(&self, port: u16) -> anyhow::Result<()> {
        let reported = &self.reported[self.index_of(port)?];
        loop {
            match self.take_failure_or_state(port) {
                Some(Listener::Listening) => return Ok(()),
                Some(Listener::Failed(error)) => bail!("cannot listen on port {port}: {error}"),
                None => reported.wait().await,
            }
        }
    }

    /// The port's task says whether it could listen; if not, the port is no longer served.
    pub fn listening(&self, port: u16, outcome: Result<(), String>) {
        let Ok(index) = self.index_of(port) else {
            return;
        };
        let listener = match outcome {
            Ok(()) => Listener::Listening,
            Err(error) => {
                self.served.lock(|served| served.borrow_mut().remove(&port));
                Listener::Failed(error)
            }
        };
        self.listeners
            .lock(|listeners| listeners.borrow_mut().insert(port, listener));
        self.reported[index].signal(());
    }

    pub fn stopped(&self, port: u16) {
        self.listeners
            .lock(|listeners| listeners.borrow_mut().remove(&port));
    }

    fn take_failure_or_state(&self, port: u16) -> Option<Listener> {
        self.listeners.lock(|listeners| {
            let mut listeners = listeners.borrow_mut();
            match listeners.get(&port) {
                Some(Listener::Failed(_)) => listeners.remove(&port),
                state => state.cloned(),
            }
        })
    }

    pub fn ports(&self) -> &[u16] {
        &self.ports
    }

    /// Returns the folder this replaces, if one was served on the port.
    pub fn serve(&self, port: u16, folder: Folder) -> anyhow::Result<Option<Folder>> {
        let changed = self.changed_on(port)?;
        let replaced = self
            .served
            .lock(|served| served.borrow_mut().insert(port, folder));
        changed.signal(());
        Ok(replaced)
    }

    pub fn unserve(&self, port: u16) -> anyhow::Result<Folder> {
        let changed = self.changed_on(port)?;
        let folder = self
            .served
            .lock(|served| served.borrow_mut().remove(&port))
            .ok_or_else(|| anyhow!("nothing is served on port {port}"))?;
        changed.signal(());
        Ok(folder)
    }

    pub async fn until_served(&self, port: u16) -> anyhow::Result<()> {
        self.until(port, true).await
    }

    pub async fn until_unserved(&self, port: u16) -> anyhow::Result<()> {
        self.until(port, false).await
    }

    async fn until(&self, port: u16, served: bool) -> anyhow::Result<()> {
        let changed = self.changed_on(port)?;
        while self.folder_on(port).is_some() != served {
            changed.wait().await;
        }
        Ok(())
    }

    fn changed_on(&self, port: u16) -> anyhow::Result<&Wake> {
        Ok(&self.changed[self.index_of(port)?])
    }

    fn index_of(&self, port: u16) -> anyhow::Result<usize> {
        self.check_port(port)?;
        let index = self.ports.iter().position(|&each| each == port);
        Ok(index.unwrap_or_default())
    }

    pub fn folder_on(&self, port: u16) -> Option<Folder> {
        self.served
            .lock(|served| served.borrow().get(&port).cloned())
    }

    fn check_port(&self, port: u16) -> anyhow::Result<()> {
        if !self.ports.contains(&port) {
            bail!(
                "port {port} is not one of the ports set aside for websites: {}",
                ports_text(&self.ports)
            );
        }
        Ok(())
    }
}

pub fn ports_text(ports: &[u16]) -> String {
    let ports: Vec<String> = ports.iter().map(|port| alloc::format!("{port}")).collect();
    ports.join(", ")
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn headers(&self) -> Vec<(&'static str, &'static str)> {
        let mut headers = SECURITY_HEADERS.to_vec();
        if self.status == 405 {
            headers.push(("allow", "GET"));
        }
        headers
    }

    fn text(status: u16, text: &str) -> Self {
        Self {
            status,
            content_type: PLAIN_TEXT,
            body: text.as_bytes().to_vec(),
        }
    }
}

pub async fn respond<F: Files + ?Sized>(
    sites: &Sites,
    files: &F,
    port: u16,
    method: &str,
    target: &str,
) -> Response {
    if method != "GET" {
        return Response::text(405, "Only GET is served here.\n");
    }
    let Some(folder) = sites.folder_on(port) else {
        return Response::text(404, "Nothing is served on this port.\n");
    };
    let Some(path) = file_for(&folder, target) else {
        return not_found();
    };
    match files.read(&path).await {
        Ok(body) => Response {
            status: 200,
            content_type: content_type(&path),
            body,
        },
        Err(_) => not_found(),
    }
}

fn not_found() -> Response {
    Response::text(404, "Not found.\n")
}

fn file_for(folder: &Folder, target: &str) -> Option<FilePath> {
    let path = target.split(['?', '#']).next().unwrap_or_default();
    let mut relative = percent_decode(path.strip_prefix('/')?)?;
    if relative.is_empty() || relative.ends_with('/') {
        relative.push_str("index.html");
    }
    folder.join(&relative).ok()
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = rest.get(..2)?;
        bytes.push(u8::from_str_radix(core::str::from_utf8(hex).ok()?, 16).ok()?);
        rest = &rest[2..];
    }
    String::from_utf8(bytes).ok()
}

const PLAIN_TEXT: &str = "text/plain; charset=utf-8";

pub fn content_type(path: &FilePath) -> &'static str {
    let extension = path.extension().map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("xml") => "application/xml",
        Some("csv") => "text/csv; charset=utf-8",
        _ => PLAIN_TEXT,
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use anyhow::anyhow;

    use super::*;
    use crate::platform::files::FilesSpy;

    fn sites() -> Sites {
        Sites::new(vec![8080, 8081])
    }

    fn folder(text: &str) -> Folder {
        Folder::parse(text).unwrap()
    }

    fn path(text: &str) -> FilePath {
        FilePath::parse(text).unwrap()
    }

    fn files_holding(body: &'static str) -> FilesSpy {
        let files = FilesSpy::default();
        files
            .read
            .returns
            .set_fn(move |_| Ok(body.as_bytes().to_vec()));
        files
    }

    fn serving(folder_text: &str) -> Sites {
        let sites = sites();
        sites.serve(8080, folder(folder_text)).unwrap();
        sites
    }

    async fn get(sites: &Sites, files: &FilesSpy, target: &str) -> Response {
        respond(sites, files, 8080, "GET", target).await
    }

    #[test]
    fn serves_a_folder_on_a_configured_port() {
        let sites = sites();
        assert_eq!(sites.ports(), [8080, 8081]);
        assert_eq!(sites.serve(8080, folder("site")).unwrap(), None);
        assert_eq!(sites.folder_on(8080), Some(folder("site")));
        assert_eq!(sites.folder_on(8081), None);
    }

    #[test]
    fn serving_again_replaces_the_folder_and_says_which() {
        let sites = serving("old");
        assert_eq!(
            sites.serve(8080, folder("new")).unwrap(),
            Some(folder("old"))
        );
        assert_eq!(sites.folder_on(8080), Some(folder("new")));
    }

    #[test]
    fn other_ports_are_refused_and_the_configured_ones_named() {
        let error = sites().serve(80, Folder::TOP).unwrap_err();
        assert_eq!(
            error.to_string(),
            "port 80 is not one of the ports set aside for websites: 8080, 8081"
        );
        assert!(sites().unserve(80).is_err());
    }

    #[test]
    fn unserving_stops_the_site_and_says_which_folder() {
        let sites = serving("site");
        assert_eq!(sites.unserve(8080).unwrap(), folder("site"));
        assert_eq!(sites.folder_on(8080), None);
    }

    #[test]
    fn unserving_an_idle_port_is_an_error() {
        let error = sites().unserve(8081).unwrap_err();
        assert_eq!(error.to_string(), "nothing is served on port 8081");
    }

    #[tokio::test]
    async fn a_port_waits_until_it_is_served_and_then_until_it_is_not() {
        let sites = crate::leak(sites());
        let waiting = tokio::spawn(async { sites.until_served(8081).await.unwrap() });
        tokio::task::yield_now().await;
        sites.serve(8080, folder("other")).unwrap();
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        sites.serve(8081, folder("site")).unwrap();
        waiting.await.unwrap();
        sites.until_served(8081).await.unwrap();

        let waiting = tokio::spawn(async { sites.until_unserved(8081).await.unwrap() });
        sites.serve(8081, folder("again")).unwrap();
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        sites.unserve(8081).unwrap();
        waiting.await.unwrap();
    }

    #[tokio::test]
    async fn waiting_on_a_port_not_set_aside_is_an_error() {
        assert!(sites().until_served(80).await.is_err());
        assert!(sites().until_unserved(80).await.is_err());
        assert!(sites().until_listening(80).await.is_err());
        sites().listening(80, Ok(()));
    }

    #[tokio::test]
    async fn serving_waits_until_the_task_listens() {
        let sites = crate::leak(sites());
        let waiting = tokio::spawn(async { sites.until_listening(8080).await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        sites.listening(8080, Ok(()));
        waiting.await.unwrap().unwrap();
        sites.until_listening(8080).await.unwrap();
        sites.stopped(8080);
        let waiting = tokio::spawn(async { sites.until_listening(8080).await });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        waiting.abort();
    }

    #[tokio::test]
    async fn a_task_that_cannot_listen_fails_the_wait_once_and_unserves_the_port() {
        let sites = serving("site");
        sites.listening(8080, Err("address in use".into()));
        assert_eq!(sites.folder_on(8080), None);
        let error = sites.until_listening(8080).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot listen on port 8080: address in use"
        );
        sites.listening(8080, Ok(()));
        sites.until_listening(8080).await.unwrap();
    }

    #[tokio::test]
    async fn the_root_serves_the_folders_index_page() {
        let files = files_holding("<h1>hi</h1>");
        let response = get(&serving("site"), &files, "/").await;
        assert_eq!(
            response,
            Response {
                status: 200,
                content_type: "text/html; charset=utf-8",
                body: b"<h1>hi</h1>".to_vec(),
            }
        );
        assert_eq!(files.read.arguments, [path("site/index.html")]);
    }

    #[tokio::test]
    async fn a_subfolder_with_a_slash_serves_its_index_page() {
        let files = files_holding("");
        get(&serving(""), &files, "/blog/").await;
        assert_eq!(files.read.arguments, [path("blog/index.html")]);
    }

    #[tokio::test]
    async fn the_query_and_fragment_are_ignored_and_escapes_decoded() {
        let files = files_holding("body{}");
        let response = get(&serving("site"), &files, "/my%20style.css?v=2#top").await;
        assert_eq!(response.content_type, "text/css; charset=utf-8");
        assert_eq!(files.read.arguments, [path("site/my style.css")]);
    }

    #[tokio::test]
    async fn a_missing_file_is_not_found() {
        let files = FilesSpy::default();
        files.read.returns.set_fn(|_| Err(anyhow!("no such file")));
        let response = get(&serving("site"), &files, "/nope.html").await;
        assert_eq!(response.status, 404);
        assert_eq!(response.body, b"Not found.\n");
    }

    #[tokio::test]
    async fn paths_that_climb_out_are_not_found_without_reading() {
        let files = files_holding("secret");
        let sites = serving("site");
        for target in [
            "/../secret",
            "/%2e%2e/secret",
            "/a//b",
            "no-slash",
            "/%zz",
            "/%2",
            "/%ff",
        ] {
            assert_eq!(get(&sites, &files, target).await.status, 404, "{target}");
        }
        assert!(files.read.arguments.is_empty());
    }

    #[tokio::test]
    async fn an_idle_port_serves_nothing() {
        let files = files_holding("x");
        let response = get(&sites(), &files, "/").await;
        assert_eq!(response.status, 404);
        assert_eq!(response.body, b"Nothing is served on this port.\n");
        assert!(files.read.arguments.is_empty());
    }

    #[tokio::test]
    async fn only_get_is_served() {
        let files = files_holding("x");
        let response = respond(&serving("site"), &files, 8080, "POST", "/").await;
        assert_eq!(response.status, 405);
        assert!(response.headers().contains(&("allow", "GET")));
        assert!(files.read.arguments.is_empty());
    }

    #[test]
    fn every_response_carries_the_sandboxing_headers() {
        let headers = not_found().headers();
        assert!(headers.contains(&(
            "content-security-policy",
            "sandbox allow-scripts; connect-src 'none'; form-action 'none'"
        )));
        assert!(headers.contains(&("x-content-type-options", "nosniff")));
        assert!(!headers.iter().any(|(name, _)| *name == "allow"));
    }

    #[test]
    fn the_content_type_follows_the_extension() {
        for (name, expected) in [
            ("a.HTM", "text/html; charset=utf-8"),
            ("a.mjs", "text/javascript; charset=utf-8"),
            ("a.json", "application/json"),
            ("a.svg", "image/svg+xml"),
            ("a.xml", "application/xml"),
            ("a.csv", "text/csv; charset=utf-8"),
            ("a.md", PLAIN_TEXT),
            ("README", PLAIN_TEXT),
        ] {
            assert_eq!(content_type(&path(name)), expected, "{name}");
        }
    }
}
