use std::time::Duration;

use anyhow::Context;
use serde::Deserialize;

use crate::browser::Browser;

const RENDER_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

const READ_RENDERED_CHAT: &str = r#"JSON.stringify({
  status: document.getElementById("status").textContent,
  entries: Array.from(document.getElementById("log").children, entry => ({
    class: entry.className,
    blocks: Array.from(entry.children, block => ({
      class: block.className,
      text: block.textContent,
      font_style: getComputedStyle(block).fontStyle,
    })),
  })),
})"#;

const FOCUS_INPUT: &str = r#"document.getElementById("input").focus()"#;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RenderedChat {
    pub status: String,
    pub entries: Vec<RenderedEntry>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RenderedEntry {
    pub class: String,
    pub blocks: Vec<RenderedBlock>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RenderedBlock {
    pub class: String,
    pub text: String,
    pub font_style: String,
}

pub struct ChatPage {
    browser: Browser,
}

impl ChatPage {
    pub async fn open(mut browser: Browser, url: &str) -> anyhow::Result<Self> {
        browser.navigate(url).await?;
        Ok(Self { browser })
    }

    pub async fn type_message(&mut self, text: &str) -> anyhow::Result<()> {
        self.browser.evaluate(FOCUS_INPUT).await?;
        self.browser.type_text(&format!("{text}\n")).await
    }

    // The page asks before acting on either session button, so the question is answered yes first.
    pub async fn click_confirmed(&mut self, button: &str) -> anyhow::Result<()> {
        let script =
            format!(r#"window.confirm = () => true; document.getElementById("{button}").click()"#);
        self.browser.evaluate(&script).await.map(drop)
    }

    pub async fn idle_with_entries(&mut self, count: usize) -> anyhow::Result<RenderedChat> {
        tokio::time::timeout(
            RENDER_TIMEOUT,
            self.poll_until(|chat| chat.is_idle_with(count)),
        )
        .await
        .with_context(|| format!("the page never showed {count} entries while idle"))?
    }

    pub async fn with_status(&mut self, status: &str) -> anyhow::Result<RenderedChat> {
        tokio::time::timeout(
            RENDER_TIMEOUT,
            self.poll_until(|chat| chat.status == status),
        )
        .await
        .with_context(|| format!("the page never showed the status {status:?}"))?
    }

    async fn poll_until(
        &mut self,
        done: impl Fn(&RenderedChat) -> bool,
    ) -> anyhow::Result<RenderedChat> {
        loop {
            let chat = self.rendered().await?;
            if done(&chat) {
                return Ok(chat);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    async fn rendered(&mut self) -> anyhow::Result<RenderedChat> {
        let json = self.browser.evaluate(READ_RENDERED_CHAT).await?;
        Ok(serde_json::from_str(
            json.as_str().context("rendered chat")?,
        )?)
    }
}

impl RenderedChat {
    fn is_idle_with(&self, count: usize) -> bool {
        self.status.is_empty() && self.entries.len() == count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(status: &str, count: usize) -> RenderedChat {
        let entry = RenderedEntry {
            class: "entry user".into(),
            blocks: vec![],
        };
        RenderedChat {
            status: status.into(),
            entries: vec![entry; count],
        }
    }

    #[test]
    fn idle_needs_empty_status_and_the_entry_count() {
        assert!(chat("", 2).is_idle_with(2));
        assert!(!chat("Working…", 2).is_idle_with(2));
        assert!(!chat("", 1).is_idle_with(2));
    }

    #[test]
    fn rendered_chat_parses_from_the_page_script_shape() {
        let json = r#"{"status":"","entries":[{"class":"entry assistant","blocks":[{"class":"block text","text":"hi","font_style":"normal"}]}]}"#;
        let chat: RenderedChat = serde_json::from_str(json).unwrap();
        assert_eq!(chat.entries[0].blocks[0].text, "hi");
    }
}
