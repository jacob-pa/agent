use e2e::browser::Browser;
use e2e::chat_page::ChatPage;
use e2e::demo::{Demo, Front};

#[tokio::test(flavor = "multi_thread")]
async fn the_demo_acts_on_keywords_and_cleans_up_when_stopped() {
    let demo = Demo::start(Front::Web).await.unwrap();

    let (status, reply) = demo.ask("list the files").await.unwrap();
    assert!(status.success());
    assert!(reply.contains("Let me read ."), "{reply}");
    assert!(reply.contains("`read` returned"), "{reply}");
    assert!(reply.contains("Cargo.toml"), "{reply}");

    let (_, reply) = demo.ask("read your status").await.unwrap();
    assert!(reply.contains("`service_status`"), "{reply}");
    let (_, reply) = demo.ask("status of sshd").await.unwrap();
    assert!(
        reply.contains("sshd is not a service the agent may look at"),
        "{reply}"
    );

    let (_, reply) = demo.ask("ask the helper to list the files").await.unwrap();
    assert!(
        reply.contains("Let me hand \"list the files\" to helper."),
        "{reply}"
    );
    assert!(reply.contains("Waiting for helper to answer."), "{reply}");
    assert!(reply.contains("helper answered:"), "{reply}");
    assert!(reply.contains("Cargo.toml"), "{reply}");

    let (_, reply) = demo.ask("remember wifi is channel 6").await.unwrap();
    assert!(reply.contains("Saved \"wifi\" (9 bytes)."), "{reply}");
    let (_, reply) = demo.ask("list your memories").await.unwrap();
    assert!(reply.contains("wifi (9 bytes)"), "{reply}");
    let (_, reply) = demo.ask("recall wifi").await.unwrap();
    assert!(
        reply.contains("`memory_get` returned:\n\n```\nchannel 6\n```"),
        "{reply}"
    );
    let (_, reply) = demo.ask("forget wifi").await.unwrap();
    assert!(reply.contains("Deleted \"wifi\"."), "{reply}");

    let (_, reply) = demo.ask("resolve localhost").await.unwrap();
    assert!(reply.contains("localhost resolves to"), "{reply}");
    let (_, reply) = demo.ask("ping 127.0.0.1").await.unwrap();
    assert!(
        reply.contains("127.0.0.1: 1 of 1 echo requests answered"),
        "{reply}"
    );
    let (_, reply) = demo.ask("what time is it?").await.unwrap();
    assert!(reply.contains("`get_time` returned"), "{reply}");
    assert!(reply.contains("(UTC, from the system clock)"), "{reply}");
    let (_, reply) = demo
        .ask("schedule a wake-up in 1 minute to stretch")
        .await
        .unwrap();
    assert!(reply.contains("You will be woken at"), "{reply}");

    let (_, reply) = demo.ask("hello").await.unwrap();
    assert!(reply.contains("Try:"), "{reply}");

    let dir = demo.dir().to_owned();
    let ports = demo.ports();
    demo.stop().await.unwrap();
    assert!(!dir.exists());
    for port in ports {
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_terminal_demo_chats_without_serving_the_page() {
    let demo = Demo::start(Front::Terminal).await.unwrap();
    let mut chat = demo.chat();
    chat.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let mut chat = chat.spawn().unwrap();
    let mut stdin = chat.stdin.take().unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut stdin, b"list the files\n")
        .await
        .unwrap();
    drop(stdin);
    let output = chat.wait_with_output().await.unwrap();
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("Cargo.toml"), "{shown}");

    let [_, _, web] = demo.ports();
    assert!(std::net::TcpStream::connect(("127.0.0.1", web)).is_err());
    demo.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_the_session_on_the_page_stops_the_demo() {
    let mut demo = Demo::start(Front::Web).await.unwrap();
    let browser = Browser::launch().await.unwrap();
    let mut page = ChatPage::open(browser, &demo.url()).await.unwrap();
    page.idle_with_entries(0).await.unwrap();

    page.click_confirmed("end").await.unwrap();

    let stopped = tokio::time::timeout(std::time::Duration::from_secs(10), demo.first_to_stop());
    assert_eq!(stopped.await.unwrap(), "runner");
    demo.stop().await.unwrap();
}
