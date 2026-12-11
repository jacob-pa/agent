//! The demo behind `script/demo.sh`: the real runner and web page (or, with `term`, the terminal
//! chat) without an API key. The runner's model is a fake, [`e2e::keyword_model`], that calls the
//! tool a keyword names as if it had decided to, and then shows the tool's output; `TRY` below
//! lists what it understands. A second runner on the same fake, `helper`, is the first one's peer,
//! to show `ask_agent` and `wait_for_agents`. Ctrl-C, or any process of the demo stopping (such
//! as the runner when the page ends the session), stops every process and removes their
//! temporary files. The web page needs `trunk`.

use e2e::demo::{Demo, Front};
use tokio::signal::unix::{Signal, SignalKind, signal};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let front = Front::named(std::env::args().nth(1).as_deref())?;
    let mut stop_requests = StopRequests::listen()?;
    println!("Building and starting the demo...");
    let mut demo = tokio::select! {
        demo = Demo::start(front) => demo?,
        () = stop_requests.next() => return Ok(()),
    };
    match front {
        Front::Web => show_page(&mut demo, &mut stop_requests).await,
        Front::Terminal => chat(&mut demo, &mut stop_requests).await?,
    }
    println!("\nStopping...");
    demo.stop().await?;
    Ok(())
}

async fn show_page(demo: &mut Demo, stop_requests: &mut StopRequests) {
    println!(
        "The demo is running at {}\nPress Ctrl-C to stop.",
        demo.url()
    );
    tokio::select! {
        name = demo.first_to_stop() => println!("\nThe {name} stopped."),
        () = stop_requests.next() => {}
    }
}

async fn chat(demo: &mut Demo, stop_requests: &mut StopRequests) -> anyhow::Result<()> {
    let mut chat = demo.chat().spawn()?;
    tokio::select! {
        status = chat.wait() => { status?; }
        name = demo.first_to_stop() => println!("\nThe {name} stopped."),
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
