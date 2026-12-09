use e2e::browser::Browser;
use e2e::chat_page::{ChatPage, RenderedBlock, RenderedChat, RenderedEntry};
use e2e::fake_anthropic::{FakeAnthropic, RecordedRequest, Reply, SIGNATURE};
use e2e::system::{API_KEY, MODEL, System};
use serde_json::{Value, json};

const SUM_QUESTION: &str = "What is 2 + 2?";
const SUM_THINKING: &str = "The user wants a simple sum.";
const SUM_ANSWER: &str = "2 + 2 = 4.";

const DOUBLE_QUESTION: &str = "And doubled?";
const DOUBLE_THINKING: &str = "Doubling the previous answer.";
const DOUBLE_ANSWER: &str = "Doubled, it is 8.";

const BYE_QUESTION: &str = "Thanks! Say goodbye.";
const BYE_THINKING: &str = "A polite farewell is in order.";
const BYE_ANSWER: &str = "Goodbye, human!";

const TERMINAL_AFTER_TWO_TURNS: &str = "\
> What is 2 + 2?

The user wants a simple sum.

2 + 2 = 4.

> And doubled?

Doubling the previous answer.

Doubled, it is 8.

";

const TERMINAL_REPLAY_OF_ALL_TURNS: &str = "\
> What is 2 + 2?

The user wants a simple sum.

2 + 2 = 4.

> And doubled?

Doubling the previous answer.

Doubled, it is 8.

> Thanks! Say goodbye.

A polite farewell is in order.

Goodbye, human!

";

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_renders_in_the_terminal_and_the_browser() {
    let anthropic = FakeAnthropic::start(scripted_replies()).await.unwrap();
    let system = System::start(anthropic.url()).await.unwrap();

    human_chats_in_the_terminal(&system).await;
    human_continues_in_the_browser(&system).await;
    terminal_replays_the_whole_conversation(&system).await;
    anthropic_saw_each_turn_with_its_history(&anthropic.requests());
}

fn scripted_replies() -> Vec<Reply> {
    vec![
        Reply::new(SUM_THINKING, SUM_ANSWER),
        Reply::new(DOUBLE_THINKING, DOUBLE_ANSWER),
        Reply::new(BYE_THINKING, BYE_ANSWER),
    ]
}

async fn human_chats_in_the_terminal(system: &System) {
    let output = system
        .terminal(&[SUM_QUESTION, DOUBLE_QUESTION])
        .await
        .unwrap();
    assert_eq!(output, TERMINAL_AFTER_TWO_TURNS);
}

async fn human_continues_in_the_browser(system: &System) {
    let browser = Browser::launch().await.unwrap();
    let mut page = ChatPage::open(browser, &system.web_url()).await.unwrap();
    assert_eq!(
        page.idle_with_entries(4).await.unwrap(),
        rendered_chat(&two_turns())
    );

    page.type_message(BYE_QUESTION).await.unwrap();
    assert_eq!(
        page.idle_with_entries(6).await.unwrap(),
        rendered_chat(&all_turns())
    );
    page.close().await.unwrap();
}

async fn terminal_replays_the_whole_conversation(system: &System) {
    assert_eq!(
        system.terminal(&[]).await.unwrap(),
        TERMINAL_REPLAY_OF_ALL_TURNS
    );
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

struct Turn {
    question: &'static str,
    thinking: &'static str,
    answer: &'static str,
}

fn all_turns() -> [Turn; 3] {
    [
        Turn {
            question: SUM_QUESTION,
            thinking: SUM_THINKING,
            answer: SUM_ANSWER,
        },
        Turn {
            question: DOUBLE_QUESTION,
            thinking: DOUBLE_THINKING,
            answer: DOUBLE_ANSWER,
        },
        Turn {
            question: BYE_QUESTION,
            thinking: BYE_THINKING,
            answer: BYE_ANSWER,
        },
    ]
}

fn two_turns() -> Vec<Turn> {
    all_turns().into_iter().take(2).collect()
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
    let turns = all_turns();
    let mut messages: Vec<Value> = turns[..turn].iter().flat_map(sent_turn).collect();
    messages.push(user_message(turns[turn].question));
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
