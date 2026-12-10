use e2e::browser::Browser;
use e2e::chat_page::{ChatPage, RenderedBlock, RenderedChat, RenderedEntry};
use e2e::fake_anthropic::{FakeAnthropic, RecordedRequest, Reply, SIGNATURE};
use e2e::system::{API_KEY, MODEL, System};
use serde_json::{Value, json};

struct Turn {
    question: &'static str,
    thinking: &'static str,
    answer: &'static str,
}

const TURNS: [Turn; 3] = [
    Turn {
        question: "What is 2 + 2?",
        thinking: "The user wants a simple sum.",
        answer: "2 + 2 = 4.",
    },
    Turn {
        question: "And doubled?",
        thinking: "Doubling the previous answer.",
        answer: "Doubled, it is 8.",
    },
    Turn {
        question: "Thanks! Say goodbye.",
        thinking: "A polite farewell is in order.",
        answer: "Goodbye, human!",
    },
];

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_renders_in_the_chat_and_the_browser() {
    let anthropic = FakeAnthropic::start(scripted_replies()).await.unwrap();
    let system = System::start(anthropic.url()).await.unwrap();

    human_chats_in_the_chat_client(&system).await;
    human_continues_in_the_browser(&system).await;
    chat_replays_the_whole_conversation(&system).await;
    anthropic_saw_each_turn_with_its_history(&anthropic.requests());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_asked_message_prints_the_answer_and_the_runner_keeps_running() {
    let turn = &TURNS[0];
    let anthropic = FakeAnthropic::start(vec![Reply::new(turn.thinking, turn.answer)])
        .await
        .unwrap();
    let mut system = System::start(anthropic.url()).await.unwrap();

    let (status, output) = system.ask(turn.question).await.unwrap();
    assert!(status.success());
    assert_eq!(output, format!("{}\n", turn.answer));
    assert!(system.runner_is_running().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sent_message_is_answered_and_then_the_runner_stops() {
    let turn = &TURNS[0];
    let anthropic = FakeAnthropic::start(vec![Reply::new(turn.thinking, turn.answer)])
        .await
        .unwrap();
    let mut system = System::start(anthropic.url()).await.unwrap();

    assert!(system.send(turn.question).await.unwrap().success());
    assert!(system.runner_exit().await.unwrap().success());
    assert_eq!(anthropic.requests().len(), 1);
    let session = system.saved_session().unwrap();
    assert!(session.contains(turn.question));
    assert!(session.contains(turn.answer));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runner_admits_only_its_own_page_among_browser_origins() {
    let anthropic = FakeAnthropic::start(vec![]).await.unwrap();
    let system = System::start(anthropic.url()).await.unwrap();

    assert!(
        !system
            .runner_admits_origin("https://evil.example")
            .await
            .unwrap()
    );
    assert!(
        system
            .runner_admits_origin(&system.web_origin())
            .await
            .unwrap()
    );
}

fn scripted_replies() -> Vec<Reply> {
    TURNS
        .iter()
        .map(|turn| Reply::new(turn.thinking, turn.answer))
        .collect()
}

async fn human_chats_in_the_chat_client(system: &System) {
    let output = system
        .chat(&[TURNS[0].question, TURNS[1].question])
        .await
        .unwrap();
    assert_eq!(output, chat_transcript(&TURNS[..2]));
}

async fn human_continues_in_the_browser(system: &System) {
    let browser = Browser::launch().await.unwrap();
    let mut page = ChatPage::open(browser, &system.web_url()).await.unwrap();
    assert_eq!(
        page.idle_with_entries(4).await.unwrap(),
        rendered_chat(&TURNS[..2])
    );

    page.type_message(TURNS[2].question).await.unwrap();
    assert_eq!(
        page.idle_with_entries(6).await.unwrap(),
        rendered_chat(&TURNS)
    );
}

async fn chat_replays_the_whole_conversation(system: &System) {
    assert_eq!(system.chat(&[]).await.unwrap(), chat_transcript(&TURNS));
}

fn anthropic_saw_each_turn_with_its_history(requests: &[RecordedRequest]) {
    assert_eq!(requests.len(), 3);
    for (turn, request) in requests.iter().enumerate() {
        assert_eq!(request.api_key.as_deref(), Some(API_KEY));
        assert_eq!(request.body["model"], MODEL);
        assert_eq!(request.body["stream"], true);
        assert_eq!(request.body["messages"], json!(conversation_up_to(turn)));
    }
}

fn chat_transcript(turns: &[Turn]) -> String {
    turns
        .iter()
        .map(|turn| {
            format!(
                "> {}\n\n{}\n\n{}\n\n",
                turn.question, turn.thinking, turn.answer
            )
        })
        .collect()
}

fn rendered_chat(turns: &[Turn]) -> RenderedChat {
    RenderedChat {
        status: String::new(),
        entries: turns.iter().flat_map(rendered_turn).collect(),
    }
}

fn rendered_turn(turn: &Turn) -> [RenderedEntry; 2] {
    [
        RenderedEntry {
            class: "entry user".into(),
            blocks: vec![rendered_block("block text", turn.question, "normal")],
        },
        RenderedEntry {
            class: "entry assistant".into(),
            blocks: vec![
                rendered_block("block thinking", turn.thinking, "italic"),
                rendered_block("block text", turn.answer, "normal"),
            ],
        },
    ]
}

fn rendered_block(class: &str, text: &str, font_style: &str) -> RenderedBlock {
    RenderedBlock {
        class: class.into(),
        text: text.into(),
        font_style: font_style.into(),
    }
}

fn conversation_up_to(turn: usize) -> Vec<Value> {
    let mut messages: Vec<Value> = TURNS[..turn].iter().flat_map(sent_turn).collect();
    messages.push(user_message(TURNS[turn].question));
    messages
}

fn sent_turn(turn: &Turn) -> [Value; 2] {
    [
        user_message(turn.question),
        json!({"role": "assistant", "content": [
            {"type": "thinking", "thinking": turn.thinking, "signature": SIGNATURE},
            {"type": "text", "text": turn.answer},
        ]}),
    ]
}

fn user_message(text: &str) -> Value {
    json!({"role": "user", "content": text})
}
