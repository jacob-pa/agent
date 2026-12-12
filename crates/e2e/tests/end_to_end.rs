use e2e::browser::Browser;
use e2e::chat_page::{ChatPage, RenderedBlock, RenderedChat, RenderedEntry};
use e2e::fake_anthropic::FakeAnthropic;
use e2e::system::{API_KEY, MODEL, Model, System};
use llm::conversation::{Content, Message, ToolCall};
use llm::stub::{Call, Reply};
use serde_json::json;

struct Turn {
    question: &'static str,
    thinking: &'static str,
    answer: &'static str,
}

const PAGE_ENDED: &str =
    "Session ended. The runner stops once it has finished; you can close this tab.";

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
    let system = System::start(Model::Stub(scripted_replies(&TURNS)))
        .await
        .unwrap();

    human_chats_in_the_chat_client(&system).await;
    human_continues_in_the_browser(&system).await;
    chat_replays_the_whole_conversation(&system).await;
    the_model_saw_each_turn_with_its_history(&system.stub_calls().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_asked_message_goes_to_the_provider_api_and_its_answer_is_printed() {
    let turn = &TURNS[0];
    let reply = e2e::fake_anthropic::Reply::new(turn.thinking, turn.answer);
    let anthropic = FakeAnthropic::start(vec![reply]).await.unwrap();
    let base_url = anthropic.url().to_owned();
    let mut system = System::start(Model::Api { base_url }).await.unwrap();

    let (status, output) = system.ask(turn.question).await.unwrap();
    assert!(status.success());
    assert_eq!(output, format!("{}\n", turn.answer));
    assert!(system.runner_is_running().unwrap());
    let request = anthropic.requests().remove(0);
    assert_eq!(request.api_key.as_deref(), Some(API_KEY));
    assert_eq!(request.body["model"], MODEL);
    assert_eq!(request.body["stream"], true);
    assert_eq!(
        request.body["messages"],
        json!([{"role": "user", "content": turn.question}])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sent_message_is_answered_and_then_the_runner_stops() {
    let turn = &TURNS[0];
    let mut system = System::start(Model::Stub(scripted_replies(&TURNS[..1])))
        .await
        .unwrap();

    assert!(system.send(turn.question).await.unwrap().success());
    assert!(system.runner_exit().await.unwrap().success());
    assert_eq!(system.stub_calls().unwrap().len(), 1);
    let session = system.saved_session().unwrap();
    assert!(session.contains(turn.question));
    assert!(session.contains(turn.answer));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_buttons_start_a_new_session_and_end_it() {
    let mut system = System::start(Model::Stub(scripted_replies(&TURNS[..2])))
        .await
        .unwrap();
    let browser = Browser::launch().await.unwrap();
    let mut page = ChatPage::open(browser, &system.web_url()).await.unwrap();
    page.idle_with_entries(0).await.unwrap();
    page.type_message(TURNS[0].question).await.unwrap();
    page.idle_with_entries(2).await.unwrap();

    page.click_confirmed("reset").await.unwrap();
    page.idle_with_entries(0).await.unwrap();
    page.type_message(TURNS[1].question).await.unwrap();
    page.idle_with_entries(2).await.unwrap();
    let calls = system.stub_calls().unwrap();
    assert_eq!(
        calls.last().unwrap().messages,
        [Message::user_text(TURNS[1].question)]
    );

    page.click_confirmed("end").await.unwrap();
    page.with_status(PAGE_ENDED).await.unwrap();
    assert!(system.runner_exit().await.unwrap().success());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_runner_admits_only_its_own_page_among_browser_origins() {
    let system = System::start(Model::Stub(vec![])).await.unwrap();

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

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_can_shut_the_runner_down() {
    let mut system = System::start(Model::Stub(vec![shutdown()])).await.unwrap();

    let (status, _) = system.ask("Please shut down.").await.unwrap();
    assert!(status.success());
    assert!(system.runner_exit().await.unwrap().success());
    let calls = system.stub_calls().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].tools.iter().any(|tool| tool.name == "shutdown"));
    assert!(system.saved_session().unwrap().contains("Shutting down."));
}

fn shutdown() -> Reply {
    Reply {
        content: vec![Content::ToolCall(ToolCall {
            id: "s1".into(),
            name: "shutdown".into(),
            input: json!({}),
            extra: None,
        })],
    }
}

fn scripted_replies(turns: &[Turn]) -> Vec<Reply> {
    turns.iter().map(answer).collect()
}

fn answer(turn: &Turn) -> Reply {
    Reply {
        content: vec![Content::thinking(turn.thinking), Content::text(turn.answer)],
    }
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

fn the_model_saw_each_turn_with_its_history(calls: &[Call]) {
    assert_eq!(calls.len(), 3);
    for (turn, call) in calls.iter().enumerate() {
        assert_eq!(call.messages, conversation_up_to(turn));
        assert_eq!(call.reply, Some(answer(&TURNS[turn])));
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

fn conversation_up_to(turn: usize) -> Vec<Message> {
    let mut messages: Vec<Message> = TURNS[..turn].iter().flat_map(sent_turn).collect();
    messages.push(Message::user_text(TURNS[turn].question));
    messages
}

fn sent_turn(turn: &Turn) -> [Message; 2] {
    [
        Message::user_text(turn.question),
        Message::assistant(answer(turn).content),
    ]
}
