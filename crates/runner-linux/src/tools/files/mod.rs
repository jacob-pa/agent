//! The `[tools.files]` kit: the agent's text files in `folder`, and, when `serve_on` lists
//! addresses, websites served from them with `serve` and `unserve`. `read_only` leaves the agent
//! only `file_list` and `file_read`, and the folder must then exist already.

mod folder;
mod site;

use std::net::SocketAddr;
use std::path::PathBuf;

use runner::sites::Sites;
use runner::tools::files::{Access, file_tools, site_tools};
use serde::Deserialize;

use crate::tools::{Deps, ToolKit, Tools};
use folder::FolderFiles;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesKit {
    folder: PathBuf,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    serve_on: Vec<SocketAddr>,
}

impl ToolKit for FilesKit {
    const NAME: &'static str = "files";

    fn build(self, _: &Deps) -> anyhow::Result<Tools> {
        let files = runner::leak(FolderFiles::open(&self.folder, !self.read_only)?);
        tracing::info!(folder = %self.folder.display(), read_only = self.read_only, "the agent's files are in this folder");
        let mut tools = file_tools(files, self.access());
        tools.extend(site_tools(files, serve_sites(&self.serve_on, files)?));
        Ok(tools)
    }
}

impl FilesKit {
    fn access(&self) -> Access {
        match self.read_only {
            true => Access::ReadOnly,
            false => Access::ReadWrite,
        }
    }
}

fn serve_sites(
    addresses: &[SocketAddr],
    files: &'static FolderFiles,
) -> anyhow::Result<&'static Sites> {
    let sites = runner::leak(Sites::new(site::ports(addresses)?));
    for &address in addresses {
        site::spawn(address, sites, files);
    }
    Ok(sites)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::log_capture::Logs;
    use crate::tools::tests::{deps, names, section};

    fn kit(text: &str) -> FilesKit {
        section(text).try_into().unwrap()
    }

    async fn build(text: &str) -> anyhow::Result<Tools> {
        kit(text).build(&deps().await)
    }

    async fn call(tools: &Tools, name: &str, input: serde_json::Value) -> anyhow::Result<String> {
        let tool = tools.iter().find(|tool| tool.spec().name == name).unwrap();
        tool.call(&input).await
    }

    #[test]
    fn the_folder_must_be_named() {
        assert!(section("").try_into::<FilesKit>().is_err());
        assert!(
            section("folder = \"f\"\nwrite = true")
                .try_into::<FilesKit>()
                .is_err()
        );
    }

    #[tokio::test]
    async fn gives_every_file_tool_in_a_folder_it_makes_and_logs() {
        let logs = Logs::capture();
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("files");
        let tools = build(&format!("folder = \"{}\"", folder.display()))
            .await
            .unwrap();
        assert_eq!(
            names(&tools),
            [
                "file_list",
                "file_read",
                "file_write",
                "file_edit",
                "file_delete"
            ]
        );
        assert!(folder.is_dir());
        assert!(logs.text().contains("the agent's files are in this folder"));
    }

    #[tokio::test]
    async fn read_only_gives_list_and_read_and_needs_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let text = format!("folder = \"{}\"\nread_only = true", folder.path().display());
        assert_eq!(
            names(&build(&text).await.unwrap()),
            ["file_list", "file_read"]
        );
        let missing = format!(
            "folder = \"{}/x\"\nread_only = true",
            folder.path().display()
        );
        assert!(build(&missing).await.is_err());
    }

    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    fn serving_on(folder: &std::path::Path, port: u16) -> String {
        format!(
            "folder = \"{}\"\nserve_on = [\"127.0.0.1:{port}\"]",
            folder.display()
        )
    }

    fn listening(port: u16) -> bool {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    }

    async fn eventually(condition: impl Fn() -> bool) {
        for _ in 0..200 {
            if condition() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the condition never held");
    }

    #[tokio::test]
    async fn each_address_needs_a_fixed_port_of_its_own() {
        let folder = tempfile::tempdir().unwrap();
        for addresses in ["\"127.0.0.1:0\"", "\"127.0.0.1:7\", \"[::1]:7\""] {
            let text = format!(
                "folder = \"{}\"\nserve_on = [{addresses}]",
                folder.path().display()
            );
            let error = build(&text).await.err().unwrap();
            assert!(
                error.to_string().starts_with("serve_on needs a fixed port"),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn serving_on_a_port_another_program_holds_fails_and_leaves_it_unserved() {
        let logs = Logs::capture();
        let folder = tempfile::tempdir().unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let tools = build(&serving_on(folder.path(), port)).await.unwrap();
        let error = call(&tools, "serve", json!({"folder": "", "port": port})).await;
        let error = error.unwrap_err().to_string();
        assert!(
            error.starts_with(&format!("cannot listen on port {port}: ")),
            "{error}"
        );
        assert!(
            logs.text()
                .contains("cannot listen for the agent's website")
        );
        let error = call(&tools, "unserve", json!({"port": port}))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("nothing is served on port {port}")
        );
    }

    #[tokio::test]
    async fn listens_only_while_a_folder_is_served_over_http_with_the_sandbox() {
        let folder = tempfile::tempdir().unwrap();
        let port = free_port();
        let tools = build(&serving_on(folder.path(), port)).await.unwrap();
        assert_eq!(names(&tools)[5..], ["serve", "unserve"]);
        assert!(
            tools[5]
                .spec()
                .description
                .contains(&format!("websites: {port}."))
        );
        let page = format!("http://127.0.0.1:{port}/");
        let input = json!({"path": "site/index.html", "text": "<h1>Hello</h1>"});
        call(&tools, "file_write", input).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!listening(port));

        call(&tools, "serve", json!({"folder": "site", "port": port}))
            .await
            .unwrap();
        eventually(|| listening(port)).await;
        let served = reqwest::get(&page).await.unwrap();
        assert_eq!(served.status(), 200);
        assert_eq!(served.headers()["content-type"], "text/html; charset=utf-8");
        assert_eq!(
            served.headers()["content-security-policy"],
            runner::sites::CONTENT_SECURITY_POLICY
        );
        assert_eq!(served.text().await.unwrap(), "<h1>Hello</h1>");

        let posted = reqwest::Client::new().post(&page).send().await.unwrap();
        assert_eq!(posted.status(), 405);
        assert_eq!(posted.headers()["allow"], "GET");

        call(&tools, "unserve", json!({"port": port}))
            .await
            .unwrap();
        eventually(|| !listening(port)).await;
        call(&tools, "serve", json!({"folder": "site", "port": port}))
            .await
            .unwrap();
        eventually(|| listening(port)).await;
    }
}
