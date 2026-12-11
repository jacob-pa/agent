use e2e::demo::Demo;
use tokio::signal::unix::{Signal, SignalKind, signal};

const TRY: &str = r#"Try typing:
  read your status
  logs of systemd-journald
  list the files
  read README.md
  remind me in 10 seconds to stretch"#;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut stop_requests = StopRequests::listen()?;
    println!("Building and starting the demo...");
    let demo = tokio::select! {
        demo = Demo::start() => demo?,
        () = stop_requests.next() => return Ok(()),
    };
    println!(
        "\nThe demo is running. Open {}\n\n{TRY}\n\nPress Ctrl-C to stop.",
        demo.url()
    );
    stop_requests.next().await;
    println!("\nStopping...");
    demo.stop().await?;
    println!("Stopped the runner, the web server and the fake model, and removed their files.");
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
