use super::*;
use serde_json::json;

fn listed(name: &str, updated: &str) -> Value {
    json!({"id":name,"name":name,"namespace":"agents","sessionType":"chat","messageCount":4,
        "inputTokens":10,"outputTokens":20,"activeTask":"","createdAt":"2026-01-01T00:00:00Z","updatedAt":updated})
}

#[test]
fn listed_sessions_keep_identity_times_and_running_task_only() {
    let mut value = listed("bridge-chat-1", "2026-01-02T00:00:00Z");
    value["activeTask"] = json!("run-1");
    let Listed::Shown(read) = session(&value, "agents").unwrap() else {
        panic!("not shown")
    };
    assert_eq!(
        read,
        Session {
            name: "bridge-chat-1".into(),
            session_type: Some("chat".into()),
            message_count: 4,
            created_at: 1767225600000,
            updated_at: 1767312000000,
            active_task: Some("run-1".into()),
            agent: None,
        }
    );
    // Token counts are not carried.
    assert!(!serde_json::to_string(&read).unwrap().contains("Tokens"));

    // An empty or malformed running Task name is absent; an odd type is dropped, not trusted.
    value["activeTask"] = json!("../x");
    value["sessionType"] = json!("chat type");
    let Listed::Shown(read) = session(&value, "agents").unwrap() else {
        panic!("not shown")
    };
    assert_eq!((read.active_task, read.session_type), (None, None));
}

#[test]
fn gateway_and_malformed_sessions_are_skipped_or_rejected() {
    let mut gateway = listed("g", "2026-01-02T00:00:00Z");
    gateway["sessionType"] = json!("gateway");
    assert_eq!(session(&gateway, "agents"), Ok(Listed::Gateway));
    // A gateway Session's channel-derived name, or another namespace, does not fail the list.
    gateway["name"] = json!("telegram:12345@bot");
    gateway["namespace"] = json!("other");
    assert_eq!(session(&gateway, "agents"), Ok(Listed::Gateway));
    // A chat Session keeps a caller's ID as is; one Bridge can't request is left out, not fatal.
    for id in ["team:chat", "a/b", ".hidden", "a b"] {
        let value = listed(id, "2026-01-02T00:00:00Z");
        assert_eq!(session(&value, "agents"), Ok(Listed::Unsupported), "{id}");
    }
    for (field, bad) in [
        ("namespace", json!("other")),
        ("name", json!("")),
        ("name", Value::Null),
        ("messageCount", json!(-1)),
        ("createdAt", json!("yesterday")),
        ("updatedAt", Value::Null),
    ] {
        let mut value = listed("s", "2026-01-02T00:00:00Z");
        value[field] = bad;
        assert_eq!(
            session(&value, "agents"),
            Err(ClusterError::Unavailable),
            "{field}"
        );
    }
}

#[test]
fn newest_sorts_by_update_then_name_and_marks_overflow_partial() {
    let entries: Vec<_> = (0..60)
        .map(|i| {
            session(
                &listed(
                    &format!("s-{i:02}"),
                    &format!("2026-01-01T00:{:02}:00Z", i % 30),
                ),
                "agents",
            )
            .map(|listed| match listed {
                Listed::Shown(entry) => entry,
                _ => panic!("not shown"),
            })
            .unwrap()
        })
        .collect();
    let list = newest(entries.clone(), true, 0);
    assert!(!list.complete);
    assert_eq!(list.entries.len(), SHOWN);
    assert_eq!(list.entries[0].name, "s-29");
    assert_eq!(list.entries[1].name, "s-59");
    let list = newest(entries[..3].to_vec(), true, 2);
    assert!(list.complete);
    assert_eq!(list.unsupported, 2);
    assert_eq!(
        list.entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["s-02", "s-01", "s-00"]
    );
}

#[test]
fn active_task_requires_the_same_task_and_reports_a_finished_one_as_ended() {
    let mut task = json!({"metadata":{"name":"run-1","namespace":"agents"},"spec":{"agentRef":{"name":"reader"},"sessionRef":{"name":"s"}},"status":{"phase":"Running"}});
    assert_eq!(
        active_task(&task, "agents", "run-1", "s"),
        Some(ActiveTask::Running(Some("reader".into())))
    );
    assert_eq!(active_task(&task, "agents", "run-2", "s"), None);
    assert_eq!(active_task(&task, "other", "run-1", "s"), None);
    // The Task must refer to this Session.
    assert_eq!(active_task(&task, "agents", "run-1", "t"), None);
    for phase in ["Succeeded", "Failed", "Cancelled"] {
        task["status"]["phase"] = json!(phase);
        assert_eq!(
            active_task(&task, "agents", "run-1", "s"),
            Some(ActiveTask::Ended)
        );
    }
    task["status"] = Value::Null;
    task["spec"] = json!({"sessionRef":{"name":"s"}});
    assert_eq!(
        active_task(&task, "agents", "run-1", "s"),
        Some(ActiveTask::Running(None))
    );
    task["spec"] = json!({});
    assert_eq!(active_task(&task, "agents", "run-1", "s"), None);
}

#[test]
fn transcript_keeps_roles_text_tools_and_the_latest_messages() {
    let lines = [
        json!({"id":"1","role":"user","content":"hello","ts":"2026-01-01T00:00:00Z"}),
        json!({"id":"2","role":"assistant","content":"","toolCalls":[{"id":"c","name":"web_fetch","arguments":{"url":"x"}},{"function":{"name":"shell"}}],"ts":"2026-01-01T00:00:01Z"}),
        json!({"id":"3","role":"tool","content":"page","toolCallID":"c"}),
    ]
    .map(|l| l.to_string())
    .join("\n");
    let reply = json!({"name":"s","namespace":"agents","transcript":lines});
    let read = transcript(&reply, "agents", "s").unwrap();
    assert!(read.complete);
    assert_eq!(read.messages.len(), 3);
    assert_eq!(read.messages[0].text, "hello");
    assert_eq!(read.messages[0].at, Some(1767225600000));
    assert_eq!(read.messages[1].tools, ["web_fetch", "shell"]);
    assert_eq!(read.messages[2].at, None);
    // Tool arguments are never carried.
    assert!(!format!("{read:?}").contains("url"));

    // Unparseable lines are left out and make the transcript partial.
    let reply = json!({"name":"s","namespace":"agents","transcript":"not json\n{\"content\":\"no role\"}\n{\"role\":\"user\",\"content\":\"ok\"}"});
    let read = transcript(&reply, "agents", "s").unwrap();
    assert!(!read.complete);
    assert_eq!(read.messages.len(), 1);

    // Long text is cut on a character boundary; only the latest messages are kept.
    let long = "é".repeat(MESSAGE_TEXT);
    let many: Vec<_> = (0..MAX_MESSAGES + 5)
        .map(|i| json!({"role":"user","content":if i == MAX_MESSAGES + 4 { long.clone() } else { i.to_string() }}).to_string())
        .collect();
    let reply = json!({"name":"s","namespace":"agents","transcript":many.join("\n")});
    let read = transcript(&reply, "agents", "s").unwrap();
    assert!(!read.complete);
    assert_eq!(read.messages.len(), MAX_MESSAGES);
    assert_eq!(read.messages[0].text, "5");
    let last = read.messages.last().unwrap();
    assert!(last.cut && last.text.len() <= MESSAGE_TEXT && last.text.len() > MESSAGE_TEXT - 2);

    // Structured (non-text) content is left out and marked cut; absent content is not.
    let lines = [
        json!({"role":"user","content":[{"type":"text","text":"hi"}]}).to_string(),
        json!({"role":"assistant","toolCalls":[{"name":"shell"}]}).to_string(),
    ]
    .join("\n");
    let reply = json!({"name":"s","namespace":"agents","transcript":lines});
    let read = transcript(&reply, "agents", "s").unwrap();
    assert!(read.complete);
    assert_eq!(
        (read.messages[0].text.as_str(), read.messages[0].cut),
        ("", true)
    );
    assert_eq!(
        (read.messages[1].text.as_str(), read.messages[1].cut),
        ("", false)
    );

    // Each message keeps at most `MESSAGE_TOOLS` tool names.
    let calls: Vec<_> = (0..MESSAGE_TOOLS + 8)
        .map(|i| json!({"name":format!("tool-{i}")}))
        .collect();
    let line = json!({"role":"assistant","toolCalls":calls}).to_string();
    let reply = json!({"name":"s","namespace":"agents","transcript":line});
    let read = transcript(&reply, "agents", "s").unwrap();
    assert_eq!(read.messages[0].tools.len(), MESSAGE_TOOLS);
    assert_eq!(read.messages[0].tools[0], "tool-0");
    assert!(read.messages[0].cut);

    // An empty Session has no transcript text.
    let empty = json!({"name":"s","namespace":"agents","transcript":""});
    assert_eq!(transcript(&empty, "agents", "s").unwrap().messages, []);
}

#[test]
fn transcript_rejects_another_session_or_namespace() {
    for reply in [
        json!({"name":"t","namespace":"agents","transcript":""}),
        json!({"name":"s","namespace":"other","transcript":""}),
        json!({"name":"s","namespace":"agents","transcript":[]}),
    ] {
        assert_eq!(
            transcript(&reply, "agents", "s"),
            Err(ClusterError::Unavailable)
        );
    }
}

#[test]
fn session_names_never_carry_path_syntax() {
    for good in ["bridge-chat-0123", "a", "session_1.v2", "ABC"] {
        assert!(valid_session(good), "{good}");
    }
    for bad in [
        "",
        "a/b",
        "..",
        ".a",
        "a?b",
        "a b",
        "a%2Fb",
        &"a".repeat(254),
    ] {
        assert!(!valid_session(bad), "{bad}");
    }
}
