use e2e::browser::Browser;
use e2e::chat_page::ChatPage;
use e2e::demo::{Demo, Front};

#[tokio::test(flavor = "multi_thread")]
async fn the_demo_acts_on_keywords_and_cleans_up_when_stopped() {
    let demo = Demo::start(Front::Web).await.unwrap();

    let (status, reply) = demo
        .ask("write site/index.html saying Hello from the demo")
        .await
        .unwrap();
    assert!(status.success());
    assert!(
        reply.contains("Wrote site/index.html (29 bytes)."),
        "{reply}"
    );
    let (_, reply) = demo.ask("list the files").await.unwrap();
    assert!(reply.contains("`file_list` returned"), "{reply}");
    assert!(reply.contains("site/"), "{reply}");
    let (_, reply) = demo.ask("read site/index.html").await.unwrap();
    assert!(reply.contains("<h1>Hello from the demo</h1>"), "{reply}");
    let (_, reply) = demo
        .ask("change Hello to Goodbye in site/index.html")
        .await
        .unwrap();
    assert!(reply.contains("replaced 1 occurrence"), "{reply}");

    let port = demo.site_port();
    let page = format!("http://127.0.0.1:{port}/");
    assert!(!listening(port));
    let (_, reply) = demo.ask(&format!("serve site on {port}")).await.unwrap();
    assert!(
        reply.contains(&format!("Serving site/ on port {port}.")),
        "{reply}"
    );
    let served = reqwest::get(&page).await.unwrap();
    assert_eq!(served.status(), 200);
    assert!(
        served.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .starts_with("sandbox")
    );
    assert_eq!(
        served.text().await.unwrap(),
        "<h1>Goodbye from the demo</h1>\n"
    );
    let (_, reply) = demo.ask(&format!("unserve {port}")).await.unwrap();
    assert!(
        reply.contains(&format!("Stopped serving site/ on port {port}.")),
        "{reply}"
    );
    for _ in 0..200 {
        if !listening(port) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!listening(port));
    let (_, reply) = demo.ask("delete site/index.html").await.unwrap();
    assert!(reply.contains("Deleted site/index.html."), "{reply}");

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
    assert!(reply.contains("the top folder is empty."), "{reply}");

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
async fn a_host_drives_the_tools_of_two_executors_and_keeps_its_own() {
    let demo = Demo::start(Front::Terminal).await.unwrap();

    let (status, reply) = demo.driven_ask("list the files on alpha").await.unwrap();
    assert!(status.success());
    assert!(reply.contains("`alpha_file_list` returned"), "{reply}");
    assert!(reply.contains("the top folder is empty."), "{reply}");
    let (_, reply) = demo.driven_ask("what time is it on beta?").await.unwrap();
    assert!(reply.contains("`beta_get_time` returned"), "{reply}");
    assert!(reply.contains("(UTC, from the system clock)"), "{reply}");
    let (_, reply) = demo.driven_ask("remember wifi is channel 6").await.unwrap();
    assert!(reply.contains("Saved \"wifi\" (9 bytes)."), "{reply}");
    let (_, reply) = demo.driven_ask("list the files").await.unwrap();
    assert!(reply.contains("Try:"), "{reply}");
    assert!(!reply.contains("- \"list the files\" or"), "{reply}");

    let ports = demo.driven_ports();
    demo.stop().await.unwrap();
    for port in ports {
        assert!(!listening(port));
    }
}

fn listening(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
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
    assert!(shown.contains("the top folder is empty."), "{shown}");

    let [_, _, web, _] = demo.ports();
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
