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
    let listeners = site::bind(addresses)?;
    let mut ports: Vec<u16> = listeners.iter().map(site::port_of).collect();
    ports.dedup();
    let sites = runner::leak(Sites::new(ports));
    for listener in listeners {
        site::spawn(listener, sites, files);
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

    fn port_in(output: &str) -> u16 {
        let ports = output.split("websites: ").nth(1).unwrap();
        ports.split('.').next().unwrap().parse().unwrap()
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

    #[tokio::test]
    async fn an_address_that_cannot_be_listened_on_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let text = format!(
            "folder = \"{}\"\nserve_on = [\"{}\"]",
            folder.path().display(),
            taken.local_addr().unwrap()
        );
        let error = build(&text).await.err().unwrap();
        assert!(
            error
                .to_string()
                .starts_with("listening for websites on 127.0.0.1:")
        );
    }

    #[tokio::test]
    async fn serves_a_folder_it_was_told_to_over_http_with_the_sandbox() {
        let folder = tempfile::tempdir().unwrap();
        let text = format!(
            "folder = \"{}\"\nserve_on = [\"127.0.0.1:0\"]",
            folder.path().display()
        );
        let tools = build(&text).await.unwrap();
        assert_eq!(names(&tools)[5..], ["serve", "unserve"]);
        let description = tools[5].spec().description;
        let port = port_in(&description);
        let page = format!("http://127.0.0.1:{port}/");
        let input = json!({"path": "site/index.html", "text": "<h1>Hello</h1>"});
        call(&tools, "file_write", input).await.unwrap();

        let idle = reqwest::get(&page).await.unwrap();
        assert_eq!(idle.status(), 404);

        call(&tools, "serve", json!({"folder": "site", "port": port}))
            .await
            .unwrap();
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
        assert_eq!(reqwest::get(&page).await.unwrap().status(), 404);
    }
}
