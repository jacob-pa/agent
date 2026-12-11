use e2e::team::{Member, Team};
use llm::conversation::{Content, Message, ToolCall, ToolResult};
use llm::stub::{Call, Reply};
use serde_json::json;

struct Node {
    name: &'static str,
    request: &'static str,
    answer: &'static str,
    helpers: &'static [Node],
}

const fn leaf(name: &'static str, request: &'static str, answer: &'static str) -> Node {
    Node {
        name,
        request,
        answer,
        helpers: &[],
    }
}

const TREE: Node = Node {
    name: "lead",
    request: "How many apples are in all the orchards?",
    answer: "There are 10 apples in all the orchards.",
    helpers: &[
        Node {
            name: "north",
            request: "How many apples are in the north orchards?",
            answer: "The north orchards have 3 apples.",
            helpers: &[
                leaf(
                    "north-east",
                    "How many apples are in the north-east orchard?",
                    "The north-east orchard has 1 apple.",
                ),
                leaf(
                    "north-west",
                    "How many apples are in the north-west orchard?",
                    "The north-west orchard has 2 apples.",
                ),
            ],
        },
        Node {
            name: "south",
            request: "How many apples are in the south orchards?",
            answer: "The south orchards have 7 apples.",
            helpers: &[
                leaf(
                    "south-east",
                    "How many apples are in the south-east orchard?",
                    "The south-east orchard has 3 apples.",
                ),
                leaf(
                    "south-west",
                    "How many apples are in the south-west orchard?",
                    "The south-west orchard has 4 apples.",
                ),
            ],
        },
    ],
};

const ASK_AGENT: &str = "ask_agent";
const WAIT_FOR_AGENTS: &str = "wait_for_agents";

#[tokio::test(flavor = "multi_thread")]
async fn a_request_fans_out_down_a_tree_of_agents_and_the_answers_come_back_up() {
    let team = Team::start(members(&TREE)).await.unwrap();

    let (status, output) = team.ask(TREE.name, TREE.request).await.unwrap();

    assert!(status.success());
    assert_eq!(output, format!("{}\n", TREE.answer));
    for node in all_nodes(&TREE) {
        let calls = team.stub_calls(node.name).unwrap();
        match node.helpers {
            [] => a_leaf_answered_its_request(node, &calls),
            _ => a_lead_asked_its_helpers_and_waited_for_their_answers(node, &calls),
        }
    }
}

fn a_leaf_answered_its_request(node: &Node, calls: &[Call]) {
    assert_eq!(calls.len(), 1, "{}", node.name);
    assert_eq!(calls[0].messages, [Message::user_text(node.request)]);
    assert!(!offers_tool(&calls[0], ASK_AGENT), "{}", node.name);
    assert!(!offers_tool(&calls[0], WAIT_FOR_AGENTS), "{}", node.name);
}

fn a_lead_asked_its_helpers_and_waited_for_their_answers(node: &Node, calls: &[Call]) {
    assert_eq!(calls.len(), 2, "{}", node.name);
    assert_eq!(calls[0].messages, [Message::user_text(node.request)]);
    assert!(offers_tool(&calls[0], ASK_AGENT), "{}", node.name);
    assert!(offers_tool(&calls[0], WAIT_FOR_AGENTS), "{}", node.name);
    let (before_answers, answers) = calls[1].messages.split_at(3);
    assert_eq!(
        before_answers,
        [
            Message::user_text(node.request),
            Message::assistant(delegation(node)),
            Message::user(delegation_results(node)),
        ]
    );
    assert_same_in_any_order(answers, &helper_answers(node));
}

fn offers_tool(call: &Call, name: &str) -> bool {
    call.tools.iter().any(|tool| tool.name == name)
}

// The helpers work in parallel, so their answers may arrive in either order.
fn assert_same_in_any_order(actual: &[Message], expected: &[Message]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for message in expected {
        assert!(actual.contains(message), "{message:?} not in {actual:?}");
    }
}

fn members(root: &Node) -> Vec<Member> {
    all_nodes(root).into_iter().map(member).collect()
}

fn all_nodes(node: &Node) -> Vec<&Node> {
    let below = node.helpers.iter().flat_map(all_nodes);
    std::iter::once(node).chain(below).collect()
}

fn member(node: &Node) -> Member {
    Member {
        name: node.name.into(),
        replies: scripted_replies(node),
        peers: node
            .helpers
            .iter()
            .map(|helper| helper.name.into())
            .collect(),
    }
}

fn scripted_replies(node: &Node) -> Vec<Reply> {
    let answer = Reply {
        content: vec![Content::text(node.answer)],
    };
    match node.helpers {
        [] => vec![answer],
        _ => vec![
            Reply {
                content: delegation(node),
            },
            answer,
        ],
    }
}

fn delegation(node: &Node) -> Vec<Content> {
    let asks = node.helpers.iter().map(ask);
    asks.chain([wait_for_helpers()]).collect()
}

fn ask(helper: &Node) -> Content {
    tool_call(
        &ask_id(helper),
        ASK_AGENT,
        json!({"agent": helper.name, "message": helper.request}),
    )
}

fn wait_for_helpers() -> Content {
    tool_call("wait", WAIT_FOR_AGENTS, json!({}))
}

fn tool_call(id: &str, name: &str, input: serde_json::Value) -> Content {
    Content::ToolCall(ToolCall {
        id: id.into(),
        name: name.into(),
        input,
        extra: None,
    })
}

fn ask_id(helper: &Node) -> String {
    format!("ask-{}", helper.name)
}

fn delegation_results(node: &Node) -> Vec<Content> {
    let sent = node.helpers.iter().map(|helper| {
        tool_result(
            &ask_id(helper),
            ASK_AGENT,
            &format!(
                "Sent to {}. Its reply will arrive later as a message from it; carry on meanwhile.",
                helper.name
            ),
        )
    });
    let waited = tool_result(
        "wait",
        WAIT_FOR_AGENTS,
        &format!(
            "Answered: {}. The replies follow as messages from them.",
            helper_names(node).join(" and ")
        ),
    );
    sent.chain([waited]).collect()
}

fn tool_result(call_id: &str, name: &str, output: &str) -> Content {
    Content::ToolResult(ToolResult {
        call_id: call_id.into(),
        name: name.into(),
        output: output.into(),
        is_error: false,
    })
}

fn helper_names(node: &Node) -> Vec<&str> {
    node.helpers.iter().map(|helper| helper.name).collect()
}

fn helper_answers(node: &Node) -> Vec<Message> {
    let answer = |helper: &Node| Message::from_peer(helper.name, helper.answer);
    node.helpers.iter().map(answer).collect()
}
