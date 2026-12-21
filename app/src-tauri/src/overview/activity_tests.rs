use super::*;
use serde_json::json;

fn entry(status: Value) -> Result<Entry, ClusterError> {
    task(
        &json!({"metadata":{"name":"run","namespace":"agents","uid":"u","creationTimestamp":"2026-01-01T00:00:00Z"},
            "spec":{"agentRef":{"name":"reader"}},"status":status}),
        "agents",
    )
}

#[test]
fn unknown_or_missing_status_degrades_without_hiding_the_task() {
    let missing = entry(json!(null)).unwrap();
    assert_eq!(missing.phase, Phase::Pending);
    assert_eq!((missing.started_at, missing.completed_at), (None, None));
    let unknown =
        entry(json!({"phase":"Paused","startTime":"not a time","completionTime":7})).unwrap();
    assert_eq!(unknown.phase, Phase::Unknown);
    assert_eq!((unknown.started_at, unknown.completed_at), (None, None));
    assert!(!unknown.test);
}

#[test]
fn failure_messages_are_bounded_on_a_character_boundary() {
    let long = format!("{}é tail", "x".repeat(MESSAGE - 1));
    let failed = entry(json!({"phase":"Failed","message":long})).unwrap();
    assert_eq!(failed.message.unwrap(), "x".repeat(MESSAGE - 1));
    let blank = entry(json!({"phase":"Cancelled","message":"   "})).unwrap();
    assert_eq!(blank.message, None);
    let succeeded = entry(json!({"phase":"Succeeded","message":"done"})).unwrap();
    assert_eq!(succeeded.message, None);
}

#[test]
fn newest_uses_the_latest_recorded_time_then_name() {
    let at = |task: &str, created: u64, completed: Option<u64>| Entry {
        task: task.into(),
        uid: task.into(),
        agent: None,
        agent_uid: None,
        phase: Phase::Succeeded,
        created_at: created,
        started_at: None,
        completed_at: completed,
        message: None,
        test: false,
    };
    let entries = (0..SHOWN + 5)
        .map(|i| at(&format!("filler-{i:03}"), 1, None))
        .chain([at("b", 5, None), at("a", 5, None), at("late", 1, Some(9))])
        .collect();
    let tasks = newest(entries, true);
    let names: Vec<_> = tasks
        .entries
        .iter()
        .take(3)
        .map(|e| e.task.as_str())
        .collect();
    assert_eq!(names, ["late", "a", "b"]);
    assert_eq!(tasks.entries.len(), SHOWN);
}

#[test]
fn only_kubernetes_object_names_reach_an_event_path() {
    for name in [
        "run",
        "bridge-task-0a",
        "a.b-c",
        &"a".repeat(64),
        &format!("{}.b", "a".repeat(251)),
    ] {
        assert!(valid_task(name), "{name}");
    }
    for name in [
        "",
        "-run",
        "run-",
        "Run",
        "a/b",
        "a..b",
        "a?b",
        "a%2fb",
        &"a".repeat(254),
    ] {
        assert!(!valid_task(name), "{name}");
    }
}

#[test]
fn events_the_type_filter_missed_are_skipped_but_advance_the_cursor() {
    let event = |seq: u64, kind: &str| {
        json!({"namespace":"agents","streamID":"run","seq":seq,"type":kind,"taskName":"run",
            "toolName":"shell","createdAt":"2026-01-01T00:00:00Z"})
    };
    let page = json!({"namespace":"agents","streamType":"task","streamID":"run","afterSeq":0,
        "latestSeq":9,"events":[event(1, "ToolCallCompleted"), event(2, "TaskStarted"),
        event(3, "ToolCallFailed"), event(4, "MessageDelta")]});
    let read = tool_page(&page, "agents", "run", 0, 200, 0).unwrap();
    let failed: Vec<_> = read.calls.iter().map(|c| c.failed).collect();
    assert_eq!(failed, [false, true]);
    assert_eq!(read.next, Some(4));
    assert!(!read.dropped);
}

#[test]
fn events_follow_the_stream_id_not_stale_task_name_metadata() {
    let event = |stream: &str| {
        json!({"namespace":"agents","streamID":stream,"seq":1,"type":"ToolCallCompleted",
            "taskName":"stale-task-metadata","toolName":"shell","createdAt":"2026-01-01T00:00:00Z"})
    };
    let page = |stream: &str| {
        json!({"namespace":"agents","streamType":"task","streamID":"run","afterSeq":0,
            "latestSeq":1,"events":[event(stream)]})
    };
    let read = tool_page(&page("run"), "agents", "run", 0, 200, 0).unwrap();
    assert_eq!(read.calls.len(), 1);
    assert!(tool_page(&page("other"), "agents", "run", 0, 200, 0).is_err());
}

#[test]
fn events_recorded_before_the_task_was_created_are_an_earlier_tasks() {
    let event = |seq: u64, at: &str| {
        json!({"namespace":"agents","streamID":"run","seq":seq,"type":"ToolCallCompleted",
            "toolName":"shell","createdAt":at})
    };
    let page = json!({"namespace":"agents","streamType":"task","streamID":"run","afterSeq":0,
        "latestSeq":2,"events":[event(1, "2026-01-01T00:00:00Z"), event(2, "2026-01-02T00:00:00Z")]});
    let created = 1767312000000;
    let read = tool_page(&page, "agents", "run", 0, 200, created).unwrap();
    assert_eq!(read.calls.len(), 1);
    assert_eq!(read.calls[0].at, created);
    assert!(!read.dropped);
    assert_eq!(read.next, None);
}

#[test]
fn event_streams_are_built_only_from_object_names() {
    use crate::clusters::{EventKind, EventStream};
    let stream = EventStream::task_tool_calls("run-1").unwrap();
    assert_eq!(stream.kind(), EventKind::TaskToolCalls);
    assert_eq!(stream.name(), "run-1");
    assert_eq!(stream.types(), ["ToolCallCompleted", "ToolCallFailed"]);
    assert_eq!(stream.path(), "tasks/run-1/events");
    for name in ["", "a/b", "../x", "a?b", "Run"] {
        assert!(EventStream::task_tool_calls(name).is_none(), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn places_that_answer_at_once_never_keep_later_places_from_being_read() {
    // More immediately-ready reads than run at once, then one that waits.
    let mut reads: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = usize> + Send>>> = (0
        ..PLACES_AT_ONCE * 2 + 1)
        .map(|i| Box::pin(async move { i }) as _)
        .collect();
    reads.push(Box::pin(async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        99
    }));
    let read = within(PLACES_AT_ONCE, Instant::now() + READ_LIMIT, reads).await;
    let mut expected: Vec<_> = (0..PLACES_AT_ONCE * 2 + 1).map(Some).collect();
    expected.push(Some(99));
    assert_eq!(read, expected);
}

#[tokio::test(start_paused = true)]
async fn places_are_read_a_few_at_a_time_and_the_whole_read_is_bounded() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let pending = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let started = Instant::now();
    let reads: Vec<_> = [5u64, 1, 3, 2, 1, 600]
        .into_iter()
        .enumerate()
        .map(|(i, secs)| {
            let (pending, most) = (pending.clone(), most.clone());
            async move {
                most.fetch_max(pending.fetch_add(1, SeqCst) + 1, SeqCst);
                tokio::time::sleep(Duration::from_secs(secs)).await;
                pending.fetch_sub(1, SeqCst);
                i
            }
        })
        .collect();
    let read = within(PLACES_AT_ONCE, started + READ_LIMIT, reads).await;
    // The slow place is cut off at the limit; the others keep their order and results.
    assert_eq!(read, [Some(0), Some(1), Some(2), Some(3), Some(4), None]);
    assert_eq!(most.load(SeqCst), PLACES_AT_ONCE);
    assert_eq!(started.elapsed(), READ_LIMIT);

    let started = Instant::now();
    let quick: Vec<_> = (0..3)
        .map(|i| async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            i
        })
        .collect();
    assert_eq!(
        within(PLACES_AT_ONCE, started + READ_LIMIT, quick).await,
        [Some(0), Some(1), Some(2)]
    );
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    let none: Vec<std::future::Ready<()>> = Vec::new();
    assert!(within(PLACES_AT_ONCE, started + READ_LIMIT, none)
        .await
        .is_empty());
}
