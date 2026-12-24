use super::*;
use serde_json::json;

fn tasks(entries: &[(&str, &str, &str)]) -> ChatMessage {
    let mut output = format!("Scheduled Tasks ({} total):\n\n", entries.len());
    for (index, (id, description, status)) in entries.iter().enumerate() {
        output.push_str(&format!(
            "{}. [{id}] {description}\n   - Type: reminder | Schedule: daily (03:00)\n   - Next Run: 2026-12-25 03:00:00\n   - Status: {status} (Runs: 0, Last: Never Run)\n   - Payload: {description}\n\n",
            index + 1
        ));
    }
    ChatMessage::tool(output, "list", "list_scheduled_tasks")
}

fn cancel(request: &str, id: &str, entries: &[(&str, &str, &str)]) -> Option<String> {
    ask_which(
        "cancel_scheduled_task",
        &json!({ "task_id": id }),
        &[ChatMessage::user(request), tasks(entries)],
    )
}

const BACKUPS: &[(&str, &str, &str)] = &[
    ("t1", "Weekly backup of Documents", "ENABLED"),
    ("t2", "Weekly backup of Photos", "ENABLED"),
    ("t3", "Daily backup of logs", "ENABLED"),
    ("t4", "Water the plants", "ENABLED"),
];

#[test]
fn a_request_that_fits_two_items_names_only_those() {
    let question = cancel("Cancel my weekly backup task.", "t1", BACKUPS).unwrap();
    assert!(question.starts_with(ASKED));
    assert!(question.contains("Weekly backup of Documents (next run 2026-12-25"));
    assert!(question.contains("Weekly backup of Photos"));
    assert!(!question.contains("logs") && !question.contains("plants"));
}

#[test]
fn a_request_that_singles_out_the_item_runs() {
    for (request, id) in [
        ("Cancel the weekly Photos backup", "t2"),
        ("cancel the backup of my documents", "t1"),
        ("Stop reminding me to water the plants", "t4"),
        ("Cancel task t1", "t1"),
        // No shared word: approval still covers it.
        ("Fotoğraf yedeğini iptal et", "t2"),
        ("Cancel the second one", "t2"),
    ] {
        assert_eq!(cancel(request, id, BACKUPS), None, "{request}");
    }
}

#[test]
fn choosing_an_item_that_fits_worse_asks_too() {
    assert!(cancel("Cancel the weekly Photos backup", "t3", BACKUPS).is_some());
}

#[test]
fn works_across_languages_and_word_endings() {
    for (request, first, second) in [
        (
            "Yedekleme görevimi iptal et",
            "Belgeleri yedekleme",
            "Fotoğraf yedeklemesi",
        ),
        (
            "Lösche meine Sicherung",
            "Sicherung der Dokumente",
            "Sicherung der Fotos",
        ),
        (
            "バックアップを取り消して",
            "書類のバックアップ",
            "写真のバックアップ",
        ),
        ("取消我的备份任务", "备份文档", "备份照片"),
        (
            "Отмени резервное копирование",
            "Резервное копирование фото",
            "Резервное копирование писем",
        ),
    ] {
        let entries = [("a", first, "ENABLED"), ("b", second, "ENABLED")];
        assert!(cancel(request, "a", &entries).is_some(), "{request}");
        let single_out = format!("{request} {second}");
        assert_eq!(cancel(&single_out, "b", &entries), None, "{single_out}");
    }
}

#[test]
fn paused_tasks_and_common_short_words_do_not_count() {
    let entries = [
        ("a", "Weekly backup of Documents", "ENABLED"),
        ("b", "Weekly backup of Photos", "DISABLED"),
        ("c", "Pay the rent", "ENABLED"),
        ("d", "Call the vet", "ENABLED"),
    ];
    assert_eq!(cancel("Cancel my weekly backup", "a", &entries), None);
    assert_eq!(cancel("Cancel the thing", "c", &entries), None);
}

#[test]
fn the_reply_to_the_question_is_not_asked_again_even_after_shortening() {
    let args = json!({ "task_id": "t1" });
    let question = cancel("Cancel my weekly backup task.", "t1", BACKUPS).unwrap();
    let shortened = crate::context::ledger::pointerize_tool_output(
        "0123456789ab",
        "cancel_scheduled_task",
        &question,
    );
    for earlier in [question, shortened] {
        let mut messages = vec![
            ChatMessage::user("Cancel my weekly backup task."),
            tasks(BACKUPS),
            ChatMessage::tool(earlier, "c1", "cancel_scheduled_task"),
            ChatMessage::assistant("Documents or Photos?"),
            ChatMessage::user("Both weekly backup tasks"),
            tasks(BACKUPS),
        ];
        assert_eq!(ask_which("cancel_scheduled_task", &args, &messages), None);
        // A later, unrelated request is checked again.
        messages.push(ChatMessage::assistant("Done."));
        messages.push(ChatMessage::user("Cancel my backup task."));
        assert!(ask_which("cancel_scheduled_task", &args, &messages).is_some());
    }
}

#[test]
fn forgetting_a_memory_is_checked_by_id_and_by_key() {
    let list = r#"[{"id":"m1","key":"home_address","text":"My home address is Moda."},{"id":"m2","key":"work_address","text":"My work address is Levent."}]"#;
    let forget = |request: &str, args: Value| {
        ask_which(
            "memory",
            &args,
            &[
                ChatMessage::user(request),
                ChatMessage::tool(list, "m", "memory"),
            ],
        )
    };
    let by_id = json!({"action": "forget", "memory_id": "m1"});
    let by_key = json!({"action": "forget", "key": "home_address"});
    for args in [by_id, by_key] {
        assert!(forget("Forget my address", args.clone()).is_some());
        assert_eq!(
            forget(
                "Forget my old home address, but keep my work address.",
                args.clone()
            ),
            None
        );
    }
    assert_eq!(
        forget(
            "Forget my address",
            json!({"action": "update", "memory_id": "m1", "text": "x"})
        ),
        None
    );
}
