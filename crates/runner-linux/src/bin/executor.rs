#[tokio::main]
async fn main() -> anyhow::Result<()> {
    runner_linux::executor_main(std::env::args()).await
}
