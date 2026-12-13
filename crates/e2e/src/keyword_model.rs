use std::time::{SystemTime, UNIX_EPOCH};

use runner::calendar::format_utc;
use serde_json::{Value, json};

use crate::fake_anthropic::{Reply, Responder, ToolCall};

pub const HELPER: &str = "helper";
pub const ALPHA: &str = "alpha";
pub const BETA: &str = "beta";
const ALPHA_FILE_LIST: &str = "alpha_file_list";
const BETA_GET_TIME: &str = "beta_get_time";
const ASK_AGENT: &str = "ask_agent";
const WAIT_FOR_AGENTS: &str = "wait_for_agents";
const PEER_HEADER: &str = "[Reply from agent \"";
const DEFAULT_UNIT: &str = "systemd-journald";
const DEFAULT_WAKE_SECONDS: u64 = 10;
const LOG_LINES: u64 = 20;
const WAKE_UP_HEADER: &str = "[The wake-up you set";
const DEFAULT_MEMORY_KEY: &str = "note";
const REMEMBER: &[&str] = &["remember", "save"];
const RECALL: &[&str] = &["recall"];
const FORGET: &[&str] = &["forget"];
const RESOLVE: &[&str] = &["resolve", "dns"];
const PING: &[&str] = &["ping"];
const DEFAULT_HOST: &str = "localhost";
const DEFAULT_PAGE_TEXT: &str = "Hello from the demo";
const VALUE_JOINERS: [&str; 4] = ["is", "are", "as", "="];
const FILLER_WORDS: [&str; 6] = ["the", "your", "my", "a", "service", "unit"];
const UNIT_SUFFIXES: [&str; 6] = [
    ".service", ".socket", ".timer", ".target", ".mount", ".scope",
];

pub struct KeywordModel;

impl Responder for KeywordModel {
    fn reply(&self, request: &Value) -> Option<Reply> {
        Some(respond(request))
    }
}

struct Rule {
    keywords: &'static [&'static str],
    tool: &'static str,
    example: &'static str,
    plan: fn(&[String]) -> Plan,
}

struct Plan {
    intent: String,
    input: Value,
}

const RULES: [Rule; 21] = [
    Rule {
        keywords: &[ALPHA],
        tool: ALPHA_FILE_LIST,
        example: "\"list the files on alpha\" lists a folder of the alpha executor",
        plan: plan_list,
    },
    Rule {
        keywords: &[BETA],
        tool: BETA_GET_TIME,
        example: "\"what time is it on beta?\" reads the clock of the beta executor",
        plan: plan_get_time,
    },
    Rule {
        keywords: &["ask", "helper", "delegate"],
        tool: ASK_AGENT,
        example: "\"ask the helper to list the files\" hands a request to the helper agent",
        plan: plan_ask,
    },
    Rule {
        keywords: &["status"],
        tool: "service_status",
        example: "\"status of sshd\" checks a service",
        plan: plan_status,
    },
    Rule {
        keywords: &["log"],
        tool: "service_logs",
        example: "\"logs of sshd\" reads a service's latest logs",
        plan: plan_logs,
    },
    Rule {
        keywords: &["schedule"],
        tool: "wake_at",
        example: "\"schedule a wake-up in 1 minute to stretch\" sets one for a time of day",
        plan: plan_wake_at,
    },
    Rule {
        keywords: &["remind", "wake", "alarm", "timer"],
        tool: "wake_after",
        example: "\"remind me in 1 minute to stretch\" sets a wake-up",
        plan: plan_wake_up,
    },
    Rule {
        keywords: &["time", "clock", "date"],
        tool: "get_time",
        example: "\"what time is it?\" reads the clock",
        plan: plan_get_time,
    },
    Rule {
        keywords: &["memories", "memory"],
        tool: "memory_list",
        example: "\"list your memories\" shows the notes kept across restarts",
        plan: plan_memory_list,
    },
    Rule {
        keywords: REMEMBER,
        tool: "memory_set",
        example: "\"remember wifi is channel 6\" saves a note",
        plan: plan_remember,
    },
    Rule {
        keywords: RECALL,
        tool: "memory_get",
        example: "\"recall wifi\" reads a note back",
        plan: plan_recall,
    },
    Rule {
        keywords: FORGET,
        tool: "memory_delete",
        example: "\"forget wifi\" deletes a note",
        plan: plan_forget,
    },
    Rule {
        keywords: RESOLVE,
        tool: "dns_lookup",
        example: "\"resolve localhost\" looks up a host's addresses",
        plan: plan_resolve,
    },
    Rule {
        keywords: PING,
        tool: "ping",
        example: "\"ping localhost\" checks that a host answers",
        plan: plan_ping,
    },
    Rule {
        keywords: &["unserve"],
        tool: "unserve",
        example: "\"unserve 7810\" stops serving the website on a port",
        plan: plan_unserve,
    },
    Rule {
        keywords: &["serve"],
        tool: "serve",
        example: "\"serve site on 7810\" serves a folder as a website on a port",
        plan: plan_serve,
    },
    Rule {
        keywords: &["write"],
        tool: "file_write",
        example: "\"write site/index.html saying Hello\" writes a file",
        plan: plan_write,
    },
    Rule {
        keywords: &["change", "replace", "edit"],
        tool: "file_edit",
        example: "\"change Hello to Goodbye in site/index.html\" edits a file",
        plan: plan_edit,
    },
    Rule {
        keywords: &["delete", "remove"],
        tool: "file_delete",
        example: "\"delete site/index.html\" deletes a file",
        plan: plan_delete,
    },
    Rule {
        keywords: &["read"],
        tool: "file_read",
        example: "\"read site/index.html\" reads a file",
        plan: plan_read,
    },
    Rule {
        keywords: &["list", "file", "folder"],
        tool: "file_list",
        example: "\"list the files\" or \"list the files in site\" lists a folder",
        plan: plan_list,
    },
];

fn respond(request: &Value) -> Reply {
    let messages = messages(request);
    let latest = blocks(messages.last());
    let text = last_text(&latest);
    let results = tool_results(&latest);
    let offered = offered_tools(request);
    if let Some(reply) = arrival(&text) {
        reply
    } else if results.is_empty() {
        decide(&text, &offered, messages.len())
    } else if delegated(&results, messages) && offers(&offered, WAIT_FOR_AGENTS) {
        wait_for_helper(messages.len())
    } else {
        report(&results, messages)
    }
}

fn arrival(text: &str) -> Option<Reply> {
    wake_up_note(text)
        .map(woken)
        .or_else(|| peer_reply(text).map(|(agent, answer)| relay(agent, answer)))
}

fn delegated(results: &[&Value], messages: &[Value]) -> bool {
    results.iter().any(|result| {
        let id = result["tool_use_id"].as_str().unwrap_or_default();
        result["is_error"] != true && tool_name(messages, id).as_deref() == Some(ASK_AGENT)
    })
}

fn wait_for_helper(call_number: usize) -> Reply {
    let tool_call = ToolCall {
        id: format!("toolu_demo_{call_number}"),
        name: WAIT_FOR_AGENTS.into(),
        input: json!({}),
    };
    Reply::calling(
        "The helper has the request, so I'll wait for its answer.",
        &format!("Waiting for {HELPER} to answer."),
        tool_call,
    )
}

fn relay(agent: &str, answer: &str) -> Reply {
    Reply::new(
        &format!("{agent} has answered, so I'll pass its answer on."),
        &format!("{agent} answered:\n\n{answer}"),
    )
}

fn peer_reply(text: &str) -> Option<(&str, &str)> {
    let (agent, answer) = text.strip_prefix(PEER_HEADER)?.split_once("\"]\n")?;
    Some((agent, answer.trim()))
}

fn decide(text: &str, offered: &[String], call_number: usize) -> Reply {
    let words = words(text);
    RULES
        .iter()
        .filter(|rule| offers(offered, rule.tool))
        .find_map(|rule| Some((rule, matched_keyword(rule, &words)?)))
        .map(|(rule, keyword)| call(rule, keyword, &words, call_number))
        .unwrap_or_else(|| help(offered))
}

fn matched_keyword(rule: &Rule, words: &[String]) -> Option<&'static str> {
    rule.keywords.iter().copied().find(|keyword| {
        words
            .iter()
            .any(|word| word.to_lowercase().starts_with(keyword))
    })
}

fn call(rule: &Rule, keyword: &str, words: &[String], call_number: usize) -> Reply {
    let plan = (rule.plan)(words);
    let thinking = format!(
        "The message mentions \"{keyword}\", so I'll {} with the {} tool.",
        plan.intent, rule.tool
    );
    let tool_call = ToolCall {
        id: format!("toolu_demo_{call_number}"),
        name: rule.tool.into(),
        input: plan.input,
    };
    Reply::calling(&thinking, &format!("Let me {}.", plan.intent), tool_call)
}

fn plan_ask(words: &[String]) -> Plan {
    let request = request_for_helper(words);
    Plan {
        intent: format!("hand \"{request}\" to {HELPER}"),
        input: json!({"agent": HELPER, "message": request}),
    }
}

fn request_for_helper(words: &[String]) -> String {
    let after_to = words
        .iter()
        .position(|word| word.eq_ignore_ascii_case("to"))
        .map_or(&[][..], |at| &words[at + 1..]);
    match after_to {
        [] => words.join(" "),
        request => request.join(" "),
    }
}

fn plan_status(words: &[String]) -> Plan {
    let unit = unit(words);
    Plan {
        intent: format!("check the status of {unit}"),
        input: json!({"service": unit}),
    }
}

fn plan_logs(words: &[String]) -> Plan {
    let unit = unit(words);
    Plan {
        intent: format!("read the latest logs of {unit}"),
        input: json!({"service": unit, "limit": LOG_LINES}),
    }
}

fn plan_wake_up(words: &[String]) -> Plan {
    let seconds = seconds(words);
    Plan {
        intent: format!("set a wake-up in {seconds} seconds"),
        input: json!({"seconds": seconds, "note": words.join(" ")}),
    }
}

fn plan_wake_at(words: &[String]) -> Plan {
    let time = format_utc(now_unix_seconds() + seconds(words));
    Plan {
        intent: format!("set a wake-up at {time}"),
        input: json!({"time": time, "note": words.join(" ")}),
    }
}

fn now_unix_seconds() -> u64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
    since_epoch.map_or(0, |since| since.as_secs())
}

fn plan_get_time(_: &[String]) -> Plan {
    Plan {
        intent: "read the clock".into(),
        input: json!({}),
    }
}

fn plan_read(words: &[String]) -> Plan {
    let path = path(words);
    Plan {
        intent: format!("read {path}"),
        input: json!({"path": path}),
    }
}

fn plan_list(words: &[String]) -> Plan {
    let folder = path(words);
    Plan {
        intent: format!("list {folder}"),
        input: json!({"folder": folder}),
    }
}

fn plan_write(words: &[String]) -> Plan {
    let path = path(words);
    let text =
        word_after_all(words, &["saying", "with"]).unwrap_or_else(|| DEFAULT_PAGE_TEXT.into());
    let text = match path.ends_with(".html") {
        true => format!("<h1>{text}</h1>\n"),
        false => format!("{text}\n"),
    };
    Plan {
        intent: format!("write {path}"),
        input: json!({"path": path, "text": text}),
    }
}

fn plan_edit(words: &[String]) -> Plan {
    let path = path(words);
    let old = word_after(words, &["change", "replace", "edit"]).unwrap_or_default();
    let new = word_after(words, &["to", "with"]).unwrap_or_default();
    Plan {
        intent: format!("change {old} to {new} in {path}"),
        input: json!({"path": path, "old_text": old, "new_text": new}),
    }
}

fn plan_delete(words: &[String]) -> Plan {
    let path = path(words);
    Plan {
        intent: format!("delete {path}"),
        input: json!({"path": path}),
    }
}

fn plan_serve(words: &[String]) -> Plan {
    let folder = word_after(words, &["serve"])
        .filter(|word| word.parse::<u64>().is_err() && !word.eq_ignore_ascii_case("on"))
        .unwrap_or_else(|| ".".into());
    let port = number(words);
    Plan {
        intent: format!("serve {folder} on port {port}"),
        input: json!({"folder": folder, "port": port}),
    }
}

fn plan_unserve(words: &[String]) -> Plan {
    let port = number(words);
    Plan {
        intent: format!("stop serving port {port}"),
        input: json!({"port": port}),
    }
}

fn number(words: &[String]) -> u64 {
    words
        .iter()
        .find_map(|word| word.parse().ok())
        .unwrap_or_default()
}

fn word_after_all(words: &[String], markers: &[&str]) -> Option<String> {
    let marker = words
        .iter()
        .position(|word| markers.contains(&word.to_lowercase().as_str()))?;
    let rest = &words[marker + 1..];
    (!rest.is_empty()).then(|| rest.join(" "))
}

fn plan_memory_list(_: &[String]) -> Plan {
    Plan {
        intent: "list the notes in my memory".into(),
        input: json!({}),
    }
}

fn plan_remember(words: &[String]) -> Plan {
    let key = memory_key(words, REMEMBER);
    let value = memory_value(words, REMEMBER);
    Plan {
        intent: format!("save \"{value}\" under {key}"),
        input: json!({"key": key, "value": value}),
    }
}

fn plan_recall(words: &[String]) -> Plan {
    let key = memory_key(words, RECALL);
    Plan {
        intent: format!("read the note under {key}"),
        input: json!({"key": key}),
    }
}

fn plan_forget(words: &[String]) -> Plan {
    let key = memory_key(words, FORGET);
    Plan {
        intent: format!("delete the note under {key}"),
        input: json!({"key": key}),
    }
}

fn plan_resolve(words: &[String]) -> Plan {
    let host = host(words, RESOLVE);
    Plan {
        intent: format!("look up the addresses of {host}"),
        input: json!({"host": host}),
    }
}

fn plan_ping(words: &[String]) -> Plan {
    let host = host(words, PING);
    Plan {
        intent: format!("ping {host}"),
        input: json!({"host": host, "count": 1}),
    }
}

fn host(words: &[String], keywords: &[&str]) -> String {
    after_keyword(words, keywords)
        .first()
        .cloned()
        .unwrap_or_else(|| DEFAULT_HOST.into())
}

fn memory_key(words: &[String], keywords: &[&str]) -> String {
    after_keyword(words, keywords)
        .first()
        .map(|word| word.to_lowercase())
        .unwrap_or_else(|| DEFAULT_MEMORY_KEY.into())
}

fn memory_value(words: &[String], keywords: &[&str]) -> String {
    let after_key = after_keyword(words, keywords).get(1..).unwrap_or_default();
    let value = match after_key {
        [joiner, rest @ ..] if VALUE_JOINERS.contains(&joiner.to_lowercase().as_str()) => rest,
        rest => rest,
    };
    match value {
        [] => words.join(" "),
        value => value.join(" "),
    }
}

fn after_keyword<'a>(words: &'a [String], keywords: &[&str]) -> &'a [String] {
    let start = words
        .iter()
        .position(|word| starts_with_any(word, keywords))
        .map_or(words.len(), |at| at + 1);
    let skipped = words[start..]
        .iter()
        .take_while(|word| is_filler(word) || word.eq_ignore_ascii_case("that"))
        .count();
    &words[start + skipped..]
}

fn starts_with_any(word: &str, keywords: &[&str]) -> bool {
    let word = word.to_lowercase();
    keywords.iter().any(|keyword| word.starts_with(keyword))
}

fn is_filler(word: &str) -> bool {
    FILLER_WORDS.contains(&word.to_lowercase().as_str())
}

fn unit(words: &[String]) -> String {
    named_unit(words)
        .or_else(|| word_after(words, &["of", "for", "on"]))
        .filter(|name| is_unit_name(name))
        .unwrap_or_else(|| DEFAULT_UNIT.into())
}

fn named_unit(words: &[String]) -> Option<String> {
    words
        .iter()
        .find(|word| UNIT_SUFFIXES.iter().any(|suffix| word.ends_with(suffix)))
        .cloned()
}

fn is_unit_name(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || ":-_.@".contains(c))
}

fn path(words: &[String]) -> String {
    words
        .iter()
        .find(|word| word.contains(['.', '/']))
        .cloned()
        .or_else(|| word_after(words, &["in"]))
        .unwrap_or_else(|| ".".into())
}

fn seconds(words: &[String]) -> u64 {
    words
        .iter()
        .enumerate()
        .find_map(|(at, word)| Some(word.parse::<u64>().ok()? * unit_seconds(words.get(at + 1))))
        .unwrap_or(DEFAULT_WAKE_SECONDS)
}

fn unit_seconds(word: Option<&String>) -> u64 {
    match word {
        Some(word) if word.to_lowercase().starts_with("min") => 60,
        _ => 1,
    }
}

fn word_after(words: &[String], markers: &[&str]) -> Option<String> {
    let marker = words
        .iter()
        .position(|word| markers.contains(&word.to_lowercase().as_str()))?;
    words[marker + 1..]
        .iter()
        .find(|word| !is_filler(word))
        .cloned()
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !(c.is_alphanumeric() || "._/-@:".contains(c)))
                .trim_end_matches(['.', ':'])
        })
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn help(offered: &[String]) -> Reply {
    let examples: Vec<String> = RULES
        .iter()
        .filter(|rule| offers(offered, rule.tool))
        .map(|rule| format!("- {}", rule.example))
        .collect();
    let text = if examples.is_empty() {
        "I'm a demo model that acts on keywords, but this runner gave me no tools I know."
            .to_owned()
    } else {
        format!(
            "I'm a demo model that acts on keywords. Try:\n{}",
            examples.join("\n")
        )
    };
    Reply::new(
        "No keyword I know is in the message, so I'll say what I can do.",
        &text,
    )
}

fn report(results: &[&Value], messages: &[Value]) -> Reply {
    let text = results
        .iter()
        .map(|result| describe_result(result, messages))
        .collect::<Vec<_>>()
        .join("\n\n");
    Reply::new(
        "The tool has answered, so I'll pass on what it said.",
        &text,
    )
}

fn describe_result(result: &Value, messages: &[Value]) -> String {
    let id = result["tool_use_id"].as_str().unwrap_or_default();
    let name = tool_name(messages, id).unwrap_or_else(|| "the tool".into());
    let outcome = match result["is_error"].as_bool() {
        Some(true) => "failed",
        _ => "returned",
    };
    format!(
        "`{name}` {outcome}:\n\n```\n{}\n```",
        text_of(&result["content"]).trim_end()
    )
}

fn tool_name(messages: &[Value], id: &str) -> Option<String> {
    messages
        .iter()
        .flat_map(|message| blocks(Some(message)))
        .find(|block| block["type"] == "tool_use" && block["id"] == id)
        .and_then(|block| block["name"].as_str().map(str::to_owned))
}

fn woken(note: &str) -> Reply {
    Reply::new(
        "A wake-up I set has come back, so I'll pass on its note.",
        &format!("Time's up! You asked: \"{note}\""),
    )
}

fn wake_up_note(text: &str) -> Option<&str> {
    let header = text.find(WAKE_UP_HEADER)?;
    let note = text[header..].split_once('\n')?.1;
    Some(note.trim())
}

fn messages(request: &Value) -> &[Value] {
    request["messages"].as_array().map_or(&[], Vec::as_slice)
}

fn offers(offered: &[String], tool: &str) -> bool {
    offered.iter().any(|name| name == tool)
}

fn offered_tools(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect()
}

fn blocks(message: Option<&Value>) -> Vec<Value> {
    match message.map(|message| &message["content"]) {
        Some(Value::String(text)) => vec![json!({"type": "text", "text": text})],
        Some(Value::Array(blocks)) => blocks.clone(),
        _ => vec![],
    }
}

fn tool_results(blocks: &[Value]) -> Vec<&Value> {
    blocks
        .iter()
        .filter(|block| block["type"] == "tool_result")
        .collect()
}

fn last_text(blocks: &[Value]) -> String {
    blocks
        .iter()
        .rev()
        .find(|block| block["type"] == "text")
        .map(|block| text_of(&block["text"]))
        .unwrap_or_default()
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_TOOLS: [&str; 22] = [
        "alpha_file_list",
        "beta_get_time",
        "ask_agent",
        "wait_for_agents",
        "service_status",
        "service_logs",
        "wake_at",
        "wake_after",
        "get_time",
        "memory_list",
        "memory_set",
        "memory_get",
        "memory_delete",
        "dns_lookup",
        "ping",
        "unserve",
        "serve",
        "file_write",
        "file_edit",
        "file_delete",
        "file_read",
        "file_list",
    ];

    fn request(tools: &[&str], messages: Value) -> Value {
        let tools: Vec<Value> = tools.iter().map(|name| json!({"name": name})).collect();
        json!({"tools": tools, "messages": messages})
    }

    fn asked(text: &str) -> Reply {
        respond(&request(
            &ALL_TOOLS,
            json!([{"role": "user", "content": [{"type": "text", "text": text}]}]),
        ))
    }

    fn called(text: &str) -> ToolCall {
        asked(text).tool_call.expect("a tool call")
    }

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    fn after_tool(result: Value) -> Reply {
        respond(&request(
            &ALL_TOOLS,
            json!([
                {"role": "user", "content": "list files"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "file_list", "input": {}}]},
                {"role": "user", "content": [result]},
            ]),
        ))
    }

    #[test]
    fn the_keyword_model_always_replies() {
        let reply = KeywordModel.reply(&request(&[], json!([])));
        assert!(reply.unwrap().tool_call.is_none());
    }

    #[test]
    fn status_checks_the_default_service_when_none_is_named() {
        let call = called("read your status");
        assert_eq!(call.name, "service_status");
        assert_eq!(call.input, json!({"service": DEFAULT_UNIT}));
    }

    #[test]
    fn status_checks_the_service_named_after_of() {
        assert_eq!(
            called("What is the status of the nginx service?").input,
            json!({"service": "nginx"})
        );
    }

    #[test]
    fn a_word_with_a_unit_suffix_names_the_service() {
        assert_eq!(
            called("is cron.service ok? status please").input,
            json!({"service": "cron.service"})
        );
    }

    #[test]
    fn a_name_that_cannot_be_a_unit_falls_back_to_the_default() {
        assert_eq!(
            called("status for $HOME!x").input,
            json!({"service": DEFAULT_UNIT})
        );
    }

    #[test]
    fn logs_read_the_latest_lines_of_the_named_service() {
        let call = called("show me the logs for sshd");
        assert_eq!(call.name, "service_logs");
        assert_eq!(call.input, json!({"service": "sshd", "limit": LOG_LINES}));
    }

    #[test]
    fn a_reminder_sets_a_wake_up_carrying_the_message() {
        let call = called("remind me in 5 seconds to stretch");
        assert_eq!(call.name, "wake_after");
        assert_eq!(
            call.input,
            json!({"seconds": 5, "note": "remind me in 5 seconds to stretch"})
        );
    }

    #[test]
    fn minutes_are_turned_into_seconds() {
        assert_eq!(called("wake me in 2 minutes").input["seconds"], 120);
    }

    #[test]
    fn scheduling_sets_a_wake_up_for_the_time_that_many_seconds_from_now() {
        let before = now_unix_seconds();
        let call = called("schedule a wake-up in 2 minutes to stretch");
        let after = now_unix_seconds();
        assert_eq!(call.name, "wake_at");
        assert_eq!(
            call.input["note"],
            "schedule a wake-up in 2 minutes to stretch"
        );
        let time = call.input["time"].as_str().unwrap();
        let at = runner::calendar::parse_rfc3339(time).unwrap();
        assert!((before + 120..=after + 120).contains(&at), "{time}");
    }

    #[test]
    fn asking_the_time_reads_the_clock() {
        let call = called("what time is it?");
        assert_eq!(call.name, "get_time");
        assert_eq!(call.input, json!({}));
    }

    #[test]
    fn a_timer_is_a_wake_up_rather_than_the_time() {
        assert_eq!(called("set a timer").name, "wake_after");
    }

    #[test]
    fn a_wake_up_without_a_number_uses_the_default() {
        assert_eq!(called("set a timer").input["seconds"], DEFAULT_WAKE_SECONDS);
    }

    #[test]
    fn listing_files_lists_the_top_folder() {
        let call = called("list the files");
        assert_eq!(call.name, "file_list");
        assert_eq!(call.input, json!({"folder": "."}));
    }

    #[test]
    fn reading_a_named_file_keeps_its_case() {
        let call = called("please read README.md.");
        assert_eq!(call.name, "file_read");
        assert_eq!(call.input, json!({"path": "README.md"}));
    }

    #[test]
    fn listing_a_folder_lists_the_word_after_in() {
        assert_eq!(
            called("list the files in docs").input,
            json!({"folder": "docs"})
        );
    }

    #[test]
    fn writing_an_html_page_wraps_the_words_after_saying_in_a_heading() {
        let call = called("write site/index.html saying Hello there");
        assert_eq!(call.name, "file_write");
        assert_eq!(
            call.input,
            json!({"path": "site/index.html", "text": "<h1>Hello there</h1>\n"})
        );
    }

    #[test]
    fn writing_other_files_takes_the_words_as_they_are_or_a_default() {
        assert_eq!(
            called("write notes.txt").input,
            json!({"path": "notes.txt", "text": "Hello from the demo\n"})
        );
    }

    #[test]
    fn changing_a_word_edits_the_named_file() {
        let call = called("change Hello to Goodbye in site/index.html");
        assert_eq!(call.name, "file_edit");
        assert_eq!(
            call.input,
            json!({"path": "site/index.html", "old_text": "Hello", "new_text": "Goodbye"})
        );
    }

    #[test]
    fn deleting_names_the_file() {
        let call = called("delete site/index.html");
        assert_eq!(call.name, "file_delete");
        assert_eq!(call.input, json!({"path": "site/index.html"}));
    }

    #[test]
    fn serving_takes_the_folder_and_the_port() {
        let call = called("serve site on 7810");
        assert_eq!(call.name, "serve");
        assert_eq!(call.input, json!({"folder": "site", "port": 7810}));
        assert_eq!(
            called("serve on 7810").input,
            json!({"folder": ".", "port": 7810})
        );
    }

    #[test]
    fn unserving_takes_the_port() {
        let call = called("unserve 7810");
        assert_eq!(call.name, "unserve");
        assert_eq!(call.input, json!({"port": 7810}));
    }

    #[test]
    fn status_wins_over_read() {
        assert_eq!(called("read the status").name, "service_status");
    }

    #[test]
    fn keywords_match_whatever_the_case() {
        assert_eq!(called("STATUS").name, "service_status");
    }

    #[test]
    fn a_tool_the_runner_does_not_offer_is_never_called() {
        let reply = respond(&request(
            &["file_read"],
            json!([{"role": "user", "content": "status of sshd"}]),
        ));
        assert!(reply.tool_call.is_none());
    }

    #[test]
    fn a_later_rule_is_used_when_an_earlier_tool_is_missing() {
        let reply = respond(&request(
            &["file_read"],
            json!([{"role": "user", "content": "read the status"}]),
        ));
        assert_eq!(reply.tool_call.unwrap().name, "file_read");
    }

    #[test]
    fn a_call_says_what_it_will_do_and_why() {
        let reply = asked("list the files");
        assert_eq!(reply.text, "Let me list ..");
        assert_eq!(
            reply.thinking,
            "The message mentions \"list\", so I'll list . with the file_list tool."
        );
    }

    #[test]
    fn call_ids_differ_from_one_request_to_the_next() {
        let reply = respond(&request(
            &ALL_TOOLS,
            json!([
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "list files"},
            ]),
        ));
        assert_eq!(reply.tool_call.unwrap().id, "toolu_demo_3");
        assert_eq!(called("list files").id, "toolu_demo_1");
    }

    #[test]
    fn no_keyword_gets_examples_of_the_offered_tools() {
        let reply = respond(&request(
            &["file_list", "service_logs"],
            json!([{"role": "user", "content": "hello"}]),
        ));
        assert!(reply.tool_call.is_none());
        assert_eq!(
            reply.text,
            format!(
                "I'm a demo model that acts on keywords. Try:\n- {}\n- {}",
                example_of("service_logs"),
                example_of("file_list")
            )
        );
    }

    #[test]
    fn no_keyword_and_no_tools_says_so() {
        let reply = respond(&request(
            &[],
            json!([{"role": "user", "content": "status"}]),
        ));
        assert_eq!(
            reply.text,
            "I'm a demo model that acts on keywords, but this runner gave me no tools I know."
        );
    }

    #[test]
    fn a_tool_result_is_passed_on_with_the_tools_name() {
        let reply = after_tool(
            json!({"type": "tool_result", "tool_use_id": "t1", "content": "a.txt", "is_error": false}),
        );
        assert!(reply.tool_call.is_none());
        assert_eq!(reply.text, "`file_list` returned:\n\n```\na.txt\n```");
    }

    #[test]
    fn trailing_newlines_of_a_result_are_dropped() {
        let reply =
            after_tool(json!({"type": "tool_result", "tool_use_id": "t1", "content": "a\n\n"}));
        assert_eq!(reply.text, "`file_list` returned:\n\n```\na\n```");
    }

    #[test]
    fn a_failed_tool_is_reported_as_failed() {
        let reply = after_tool(
            json!({"type": "tool_result", "tool_use_id": "t1", "content": "no such file", "is_error": true}),
        );
        assert_eq!(reply.text, "`file_list` failed:\n\n```\nno such file\n```");
    }

    #[test]
    fn a_result_for_an_unknown_call_names_no_tool() {
        let reply = after_tool(json!({"type": "tool_result", "tool_use_id": "t9", "content": "x"}));
        assert_eq!(reply.text, "`the tool` returned:\n\n```\nx\n```");
    }

    #[test]
    fn a_result_given_as_blocks_is_joined() {
        let reply = after_tool(json!({
            "type": "tool_result", "tool_use_id": "t1",
            "content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}],
        }));
        assert_eq!(reply.text, "`file_list` returned:\n\n```\na\nb\n```");
    }

    #[test]
    fn several_results_are_reported_together() {
        let reply = respond(&request(
            &ALL_TOOLS,
            json!([{"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "a", "content": "1"},
                {"type": "tool_result", "tool_use_id": "b", "content": "2"},
            ]}]),
        ));
        assert_eq!(
            reply.text,
            "`the tool` returned:\n\n```\n1\n```\n\n`the tool` returned:\n\n```\n2\n```"
        );
    }

    #[test]
    fn a_wake_up_passes_on_its_note_instead_of_acting_on_it() {
        let text = "[Reply from agent \"wake-up\"]\n[The wake-up you set 5 seconds ago]\nremind me to stretch\n";
        let reply = asked(text);
        assert!(reply.tool_call.is_none());
        assert_eq!(reply.text, "Time's up! You asked: \"remind me to stretch\"");
    }

    #[test]
    fn a_wake_up_header_with_no_note_is_treated_as_a_message() {
        assert_eq!(
            called("[The wake-up you set, status").name,
            "service_status"
        );
    }

    #[test]
    fn the_last_text_of_the_latest_message_is_acted_on() {
        let reply = respond(&request(
            &ALL_TOOLS,
            json!([{"role": "user", "content": [
                {"type": "text", "text": "status"},
                {"type": "image"},
                {"type": "text", "text": "list files"},
            ]}]),
        ));
        assert_eq!(reply.tool_call.unwrap().name, "file_list");
    }

    #[test]
    fn a_request_with_no_messages_gets_help() {
        let reply = respond(&json!({"tools": [{"name": "read"}]}));
        assert!(reply.text.starts_with("I'm a demo model"));
    }

    #[test]
    fn a_message_without_content_gets_help() {
        let reply = respond(&request(&ALL_TOOLS, json!([{"role": "user"}])));
        assert!(reply.text.starts_with("I'm a demo model"));
    }

    #[test]
    fn words_drop_punctuation_but_keep_paths_and_unit_names() {
        assert_eq!(
            words("Hi, read \"src/main.rs\"! foo@bar.service: ... ok."),
            strings(&["Hi", "read", "src/main.rs", "foo@bar.service", "ok"])
        );
    }

    #[test]
    fn word_after_skips_fillers_and_needs_a_marker() {
        let words = strings(&["status", "of", "the", "web", "service"]);
        assert_eq!(word_after(&words, &["of"]), Some("web".into()));
        assert_eq!(word_after(&words, &["in"]), None);
        assert_eq!(word_after(&strings(&["of", "the"]), &["of"]), None);
    }

    fn after_asking_the_helper(tools: &[&str], latest: Value) -> Reply {
        respond(&request(
            tools,
            json!([
                {"role": "user", "content": "ask the helper to list the files"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "ask_agent", "input": {}}]},
                {"role": "user", "content": latest},
            ]),
        ))
    }

    fn sent_to_helper(is_error: bool) -> Value {
        json!([{"type": "tool_result", "tool_use_id": "t1", "content": "Sent to helper.", "is_error": is_error}])
    }

    #[test]
    fn asking_the_helper_hands_it_what_follows_to() {
        let reply = asked("ask the helper to read README.md");
        assert_eq!(reply.text, "Let me hand \"read README.md\" to helper.");
        let call = reply.tool_call.unwrap();
        assert_eq!(call.name, "ask_agent");
        assert_eq!(
            call.input,
            json!({"agent": HELPER, "message": "read README.md"})
        );
    }

    #[test]
    fn asking_the_helper_without_to_hands_it_the_whole_message() {
        assert_eq!(
            called("helper, status please").input["message"],
            "helper status please"
        );
    }

    #[test]
    fn nothing_after_to_hands_the_helper_the_whole_message() {
        assert_eq!(called("ask helper to").input["message"], "ask helper to");
    }

    #[test]
    fn the_helper_is_not_asked_by_a_runner_without_peers() {
        let reply = respond(&request(
            &["file_list"],
            json!([{"role": "user", "content": "ask the helper to list the files"}]),
        ));
        assert_eq!(reply.tool_call.unwrap().name, "file_list");
    }

    #[test]
    fn once_the_helper_has_the_request_the_model_waits_for_it() {
        let reply = after_asking_the_helper(&ALL_TOOLS, sent_to_helper(false));
        assert_eq!(reply.text, "Waiting for helper to answer.");
        let call = reply.tool_call.unwrap();
        assert_eq!(call.name, "wait_for_agents");
        assert_eq!(call.input, json!({}));
        assert_eq!(call.id, "toolu_demo_3");
    }

    #[test]
    fn a_request_the_helper_did_not_get_is_reported() {
        let reply = after_asking_the_helper(&ALL_TOOLS, sent_to_helper(true));
        assert_eq!(
            reply.text,
            "`ask_agent` failed:\n\n```\nSent to helper.\n```"
        );
    }

    #[test]
    fn without_a_wait_tool_the_sent_request_is_reported() {
        let reply = after_asking_the_helper(&["ask_agent"], sent_to_helper(false));
        assert!(reply.tool_call.is_none());
        assert!(
            reply.text.starts_with("`ask_agent` returned"),
            "{}",
            reply.text
        );
    }

    #[test]
    fn the_helpers_answer_is_passed_on_even_beside_a_tool_result() {
        let reply = after_asking_the_helper(
            &ALL_TOOLS,
            json!([
                {"type": "tool_result", "tool_use_id": "wait", "content": "Answered: helper."},
                {"type": "text", "text": "[Reply from agent \"helper\"]\nThree files.\n"},
            ]),
        );
        assert!(reply.tool_call.is_none());
        assert_eq!(reply.text, "helper answered:\n\nThree files.");
        assert_eq!(
            reply.thinking,
            "helper has answered, so I'll pass its answer on."
        );
    }

    #[test]
    fn a_peer_header_that_is_not_closed_is_treated_as_a_message() {
        assert_eq!(
            called("[Reply from agent \"x status").name,
            "service_status"
        );
    }

    #[test]
    fn alpha_is_asked_to_list_its_files() {
        let call = called("list the files on alpha");
        assert_eq!(call.name, "alpha_file_list");
        assert_eq!(call.input, json!({"folder": "."}));
    }

    #[test]
    fn beta_is_asked_for_the_time() {
        let call = called("what time is it on beta?");
        assert_eq!(call.name, "beta_get_time");
        assert_eq!(call.input, json!({}));
    }

    #[test]
    fn a_message_not_naming_an_executor_leaves_its_tools_alone() {
        assert_eq!(called("list the files").name, "file_list");
        assert_eq!(called("what time is it").name, "get_time");
    }

    #[test]
    fn executor_tools_are_not_tried_when_not_offered() {
        let request = request(
            &["file_list"],
            json!([{"role": "user", "content": [{"type": "text", "text": "list alpha"}]}]),
        );
        assert_eq!(respond(&request).tool_call.unwrap().name, "file_list");
    }

    fn example_of(tool: &str) -> &'static str {
        RULES.iter().find(|rule| rule.tool == tool).unwrap().example
    }

    #[test]
    fn resolving_looks_up_the_host_that_follows() {
        let reply = asked("resolve example.com");
        assert_eq!(reply.text, "Let me look up the addresses of example.com.");
        let call = reply.tool_call.unwrap();
        assert_eq!(call.name, "dns_lookup");
        assert_eq!(call.input, json!({"host": "example.com"}));
    }

    #[test]
    fn pinging_sends_one_request_to_the_host_that_follows() {
        let call = called("ping the router.lan");
        assert_eq!(call.name, "ping");
        assert_eq!(call.input, json!({"host": "router.lan", "count": 1}));
    }

    #[test]
    fn a_network_tool_without_a_host_uses_localhost() {
        assert_eq!(called("ping").input["host"], DEFAULT_HOST);
        assert_eq!(called("show dns").input["host"], DEFAULT_HOST);
    }

    #[test]
    fn remembering_saves_what_follows_is_under_the_key() {
        let reply = asked("Remember that WiFi is channel 6");
        assert_eq!(reply.text, "Let me save \"channel 6\" under wifi.");
        let call = reply.tool_call.unwrap();
        assert_eq!(call.name, "memory_set");
        assert_eq!(call.input, json!({"key": "wifi", "value": "channel 6"}));
    }

    #[test]
    fn remembering_without_a_joiner_saves_the_rest() {
        assert_eq!(
            called("save router 192.168.1.1").input,
            json!({"key": "router", "value": "192.168.1.1"})
        );
    }

    #[test]
    fn remembering_just_a_key_saves_the_whole_message() {
        assert_eq!(
            called("remember sshd").input,
            json!({"key": "sshd", "value": "remember sshd"})
        );
    }

    #[test]
    fn remembering_nothing_saves_the_message_under_the_default_key() {
        assert_eq!(
            called("remember that").input,
            json!({"key": DEFAULT_MEMORY_KEY, "value": "remember that"})
        );
    }

    #[test]
    fn recalling_reads_the_named_note() {
        let call = called("recall the wifi");
        assert_eq!(call.name, "memory_get");
        assert_eq!(call.input, json!({"key": "wifi"}));
    }

    #[test]
    fn forgetting_deletes_the_named_note() {
        let call = called("forget wifi");
        assert_eq!(call.name, "memory_delete");
        assert_eq!(call.input, json!({"key": "wifi"}));
    }

    #[test]
    fn listing_memories_wins_over_listing_files() {
        let call = called("list your memories");
        assert_eq!(call.name, "memory_list");
        assert_eq!(call.input, json!({}));
    }

    #[test]
    fn reminders_are_not_memories() {
        assert_eq!(called("remind me in 5 seconds").name, "wake_after");
    }

    #[test]
    fn text_of_other_values_is_their_json() {
        assert_eq!(text_of(&json!(3)), "3");
    }
}
