use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::platform::files::{EntryKind, FileEntry, Files, Folder};
use crate::sites::{Sites, ports_text};
use crate::tools::Tool;
use crate::tools::input::WholeNumber;

type Port = WholeNumber<1, { u16::MAX as u64 }>;

pub struct ServeTool<F: 'static> {
    files: &'static F,
    sites: &'static Sites,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServeToolConfig {
    #[schemars(description = "The folder of your files to serve; \"\" for the top folder.")]
    folder: Folder,
    #[schemars(description = "One of the ports set aside for websites.")]
    port: Port,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<F: Files> Tool for ServeTool<F> {
    type Input = ServeToolConfig;

    const NAME: &'static str = "serve";

    fn description(&self) -> String {
        format!(
            "Serve a folder of your files as a static website on one of the ports set aside for \
            websites: {}. Visitors can only read the files (HTTP GET); a path ending in / gets \
            that folder's index.html. Pages run sandboxed: their scripts run, but cannot open \
            connections or send forms. Pages change as soon as you write the files. Serving lasts \
            until unserve or a restart; serving another folder on the same port replaces it.",
            ports_text(self.sites.ports())
        )
    }

    async fn run(&self, input: ServeToolConfig) -> anyhow::Result<String> {
        let port = input.port.get() as u16;
        let entries = self.files.list(&input.folder).await?;
        let replaced = self.sites.serve(port, input.folder.clone())?;
        if replaced.is_none() {
            self.sites.until_listening(port).await?;
        }
        let mut output = format!("Serving {} on port {port}.", input.folder);
        if let Some(replaced) = replaced {
            output += &format!(" It replaces {replaced}.");
        }
        if !has_index(&entries) {
            output += " It has no index.html yet, so / shows nothing until you write one.";
        }
        Ok(output)
    }
}

impl<F: Files> ServeTool<F> {
    pub fn new(files: &'static F, sites: &'static Sites) -> Self {
        Self { files, sites }
    }
}

fn has_index(entries: &[FileEntry]) -> bool {
    entries
        .iter()
        .any(|entry| entry.name == "index.html" && matches!(entry.kind, EntryKind::File { .. }))
}

pub struct UnserveTool {
    sites: &'static Sites,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnserveToolConfig {
    #[schemars(description = "The port to stop serving.")]
    port: Port,
}

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl Tool for UnserveTool {
    type Input = UnserveToolConfig;

    const NAME: &'static str = "unserve";

    fn description(&self) -> String {
        "Stop serving the website on a port; its files stay as they are.".into()
    }

    async fn run(&self, input: UnserveToolConfig) -> anyhow::Result<String> {
        let port = input.port.get() as u16;
        let folder = self.sites.unserve(port)?;
        Ok(format!("Stopped serving {folder} on port {port}."))
    }
}

impl UnserveTool {
    pub fn new(sites: &'static Sites) -> Self {
        Self { sites }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;

    use anyhow::anyhow;
    use serde_json::{Value, json};

    use super::super::tests::files;
    use super::*;
    use crate::platform::files::FilesSpy;
    use crate::tools::AnyTool;

    // As if each port's task listened as soon as asked.
    fn sites() -> &'static Sites {
        let sites = crate::leak(Sites::new(vec![8080, 8081]));
        sites.listening(8080, Ok(()));
        sites.listening(8081, Ok(()));
        sites
    }

    fn folder(text: &str) -> Folder {
        Folder::parse(text).unwrap()
    }

    fn listing(entries: Vec<(&'static str, EntryKind)>) -> &'static FilesSpy {
        let files = files();
        files.list.returns.set_fn(move |_| {
            Ok(entries
                .iter()
                .map(|(name, kind)| FileEntry {
                    name: (*name).into(),
                    kind: *kind,
                })
                .collect())
        });
        files
    }

    fn with_index() -> &'static FilesSpy {
        listing(vec![("index.html", EntryKind::File { bytes: 3 })])
    }

    async fn serve(
        files: &'static FilesSpy,
        sites: &'static Sites,
        input: Value,
    ) -> anyhow::Result<String> {
        ServeTool::new(files, sites).call(&input).await
    }

    #[test]
    fn names_the_ports_in_its_description() {
        let spec = ServeTool::new(files(), sites()).spec();
        assert_eq!(spec.name, "serve");
        assert!(
            spec.description
                .contains("set aside for websites: 8080, 8081.")
        );
        assert_eq!(spec.input_schema["required"], json!(["folder", "port"]));
    }

    #[tokio::test]
    async fn serves_the_folder_on_the_port() {
        let (files, sites) = (with_index(), sites());
        let output = serve(files, sites, json!({"folder": "site", "port": 8080})).await;
        assert_eq!(output.unwrap(), "Serving site/ on port 8080.");
        assert_eq!(sites.folder_on(8080), Some(folder("site")));
        assert_eq!(files.list.arguments, [folder("site")]);
    }

    #[tokio::test]
    async fn says_which_folder_it_replaces() {
        let sites = sites();
        sites.serve(8080, folder("old")).unwrap();
        let output = serve(with_index(), sites, json!({"folder": "", "port": 8080})).await;
        assert_eq!(
            output.unwrap(),
            "Serving the top folder on port 8080. It replaces old/."
        );
    }

    #[tokio::test]
    async fn warns_when_there_is_no_index_page() {
        let files = listing(vec![
            ("index.html", EntryKind::Folder),
            ("a.html", EntryKind::File { bytes: 1 }),
        ]);
        let output = serve(files, sites(), json!({"folder": "site", "port": 8081})).await;
        assert!(
            output
                .unwrap()
                .ends_with("It has no index.html yet, so / shows nothing until you write one.")
        );
    }

    #[tokio::test]
    async fn a_missing_folder_is_not_served() {
        let (files, sites) = (files(), sites());
        files
            .list
            .returns
            .set_fn(|_| Err(anyhow!("no such folder")));
        let error = serve(files, sites, json!({"folder": "x", "port": 8080})).await;
        assert_eq!(error.unwrap_err().to_string(), "no such folder");
        assert_eq!(sites.folder_on(8080), None);
    }

    #[tokio::test]
    async fn waits_for_the_port_to_listen_and_fails_if_it_cannot() {
        let sites = crate::leak(Sites::new(vec![8080]));
        tokio::spawn(async {
            sites.until_served(8080).await.unwrap();
            sites.listening(8080, Err("address in use".into()));
        });
        let error = serve(with_index(), sites, json!({"folder": "site", "port": 8080})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "cannot listen on port 8080: address in use"
        );
        assert_eq!(sites.folder_on(8080), None);
    }

    #[tokio::test]
    async fn a_port_not_set_aside_is_refused() {
        let error = serve(with_index(), sites(), json!({"folder": "", "port": 80})).await;
        assert!(
            error
                .unwrap_err()
                .to_string()
                .starts_with("port 80 is not one of the ports")
        );
    }

    #[tokio::test]
    async fn a_port_out_of_range_never_reaches_the_sites() {
        let files = with_index();
        let error = serve(files, sites(), json!({"folder": "", "port": 70000})).await;
        assert!(error.unwrap_err().to_string().contains("from 1 to 65535"));
        assert!(files.list.arguments.is_empty());
    }

    #[tokio::test]
    async fn unserve_stops_the_site() {
        let sites = sites();
        sites.serve(8081, folder("site")).unwrap();
        let tool = UnserveTool::new(sites);
        assert_eq!(tool.spec().name, "unserve");
        let output = tool.call(&json!({"port": 8081})).await;
        assert_eq!(output.unwrap(), "Stopped serving site/ on port 8081.");
        assert_eq!(sites.folder_on(8081), None);
    }

    #[tokio::test]
    async fn unserving_an_idle_port_is_an_error() {
        let error = UnserveTool::new(sites()).call(&json!({"port": 8080})).await;
        assert_eq!(
            error.unwrap_err().to_string(),
            "nothing is served on port 8080"
        );
    }
}
