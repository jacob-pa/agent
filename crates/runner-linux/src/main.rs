#[tokio::main]
async fn main() -> anyhow::Result<()> {
    runner_linux::main_with(std::env::args()).await
}
