use e2e::demo::{Demo, Front};
use tokio::signal::unix::{Signal, SignalKind, signal};

const TRY: &str = r#"Try typing:
  read your status
  logs of systemd-journald
  list the files
  read README.md
  remind me in 10 seconds to stretch
  ask the helper to read README.md"#;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let front = Front::named(std::env::args().nth(1).as_deref())?;
    let mut stop_requests = StopRequests::listen()?;
    println!("Building and starting the demo...");
    let demo = tokio::select! {
        demo = Demo::start(front) => demo?,
        () = stop_requests.next() => return Ok(()),
    };
    match front {
        Front::Web => show_page(&demo, &mut stop_requests).await,
        Front::Terminal => chat(&demo, &mut stop_requests).await?,
    }
    println!("\nStopping...");
    demo.stop().await?;
    Ok(())
}

async fn show_page(demo: &Demo, stop_requests: &mut StopRequests) {
    println!(
        "\nThe demo is running. Open {}\n\n{TRY}\n\nPress Ctrl-C to stop.",
        demo.url()
    );
    stop_requests.next().await;
}

async fn chat(demo: &Demo, stop_requests: &mut StopRequests) -> anyhow::Result<()> {
    println!("\nThe demo is running.\n\n{TRY}\n\nPress Ctrl-D or Ctrl-C to stop.\n");
    let mut chat = demo.chat().spawn()?;
    tokio::select! {
        status = chat.wait() => { status?; }
        () = stop_requests.next() => {}
    }
    Ok(())
}

struct StopRequests {
    interrupt: Signal,
    terminate: Signal,
}

impl StopRequests {
    fn listen() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}
