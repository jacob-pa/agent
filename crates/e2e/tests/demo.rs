use e2e::demo::Demo;

#[tokio::test(flavor = "multi_thread")]
async fn the_demo_acts_on_keywords_and_cleans_up_when_stopped() {
    let demo = Demo::start().await.unwrap();

    let (status, reply) = demo.ask("list the files").await.unwrap();
    assert!(status.success());
    assert!(reply.contains("Let me read ."), "{reply}");
    assert!(reply.contains("`read` returned"), "{reply}");
    assert!(reply.contains("Cargo.toml"), "{reply}");

    let (_, reply) = demo.ask("read your status").await.unwrap();
    assert!(reply.contains("`service_status`"), "{reply}");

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
