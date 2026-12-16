use super::*;
use pivon_memory::{MemoryProvenance, MemoryScope, MemoryUpdate, NewMemory};

fn fastrand() -> u32 {
    uuid::Uuid::new_v4().as_u128() as u32
}

#[test]
fn source_evidence_survives_reopen_and_branch_without_crossing_invocations() {
    let root = std::env::temp_dir().join(format!(
        "pivon-source-history-{}-{}",
        std::process::id(),
        fastrand()
    ));
    let database = root.join("history.sqlite");
    let config = PivonConfig::default();
    let source = |suffix: &str| pivon_memory::SourceEvidence {
        source_id: format!("https://evidence.example/{suffix}"),
        url: format!("https://evidence.example/{suffix}"),
        title: suffix.into(),
        snippet: "Direct evidence".into(),
        domain: "evidence.example".into(),
        provider: "private fixture".into(),
        relevance_score: 1.0,
        rank_score: 1.0,
        domain_prior_score: 5.0,
        legacy_rating_count: 0,
        domain_preference: None,
        preference_available: true,
    };
    let (session_id, branch_id) = {
        let store = MetadataStore::open(&database).unwrap();
        let manager = ContextManager::new(store.clone(), &config);
        let session = manager.create_session(Some("Evidence"), None, None).unwrap();
        let mut context = manager.bind_session(Some(&session.id)).unwrap();
        manager
            .record_user_message_in(&mut context, "Find two sources")
            .unwrap();
        let calls: Vec<ToolCall> = serde_json::from_value(serde_json::json!([
            {"id":"source-a","type":"function","function":{"name":"search","arguments":"{\"query\":\"first\"}"}},
            {"id":"source-b","type":"function","function":{"name":"search","arguments":"{\"query\":\"second\"}"}}
        ])).unwrap();
        manager
            .record_assistant_message_in(&mut context, None, Some(&calls))
            .unwrap();
        manager
            .record_tool_message_with_outcome_in(
                &mut context,
                "first output",
                "source-a",
                "search",
                &[source("first")],
                pivon_memory::ToolOutcomeStatus::Unverified,
            )
            .unwrap();
        manager
            .record_tool_message_with_outcome_in(
                &mut context,
                "second output",
                "source-b",
                "search",
                &[source("second")],
                pivon_memory::ToolOutcomeStatus::Unverified,
            )
            .unwrap();
        let answer = manager
            .record_assistant_message_in(&mut context, Some("Answer [1] [2]"), None)
            .unwrap();
        manager.activate_context_if_foreground(&context);
        let branch = manager
            .branch_from_message(&answer.id, Some("Evidence branch"))
            .unwrap();
        (session.id, branch.id)
    };
    let reopened = MetadataStore::open(&database).unwrap();
    for id in [&session_id, &branch_id] {
        let messages = reopened.get_session_messages(id).unwrap();
        for (call_id, suffix) in [("source-a", "first"), ("source-b", "second")] {
            let record = messages
                .iter()
                .find(|record| record.tool_call_id.as_deref() == Some(call_id))
                .unwrap();
            let sources: Vec<pivon_memory::SourceEvidence> =
                serde_json::from_str(record.sources_json.as_deref().unwrap()).unwrap();
            assert_eq!(sources, vec![source(suffix)]);
            assert_eq!(&record.session_id, id);
        }
        assert!(messages
            .iter()
            .filter(|record| record.role != "tool")
            .all(|record| record.sources_json.is_none()));
    }
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

fn explicit_memory_message(
    messages: &[crate::engine::ChatMessage],
) -> Option<&crate::engine::ChatMessage> {
    messages.iter().find(|message| {
        message.role == crate::engine::MessageRole::User
            && message.name.as_deref() == Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
    })
}

#[test]
fn test_context_manager_full_lifecycle() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();

    let manager = ContextManager::new(store, &config);

    // 1. Create session
    let s = manager
        .create_session(Some("Test Lifecycle"), None, None)
        .unwrap();
    assert_eq!(s.title, "Test Lifecycle");

    // 2. Record turns
    let mut turn = manager.bind_session(None).unwrap();
    manager.record_user_message_in(&mut turn, "Hello, assistant!").unwrap();
    manager
        .record_assistant_message_in(&mut turn, Some("Hello! How can I help?"), None)
        .unwrap();
    manager.activate_context_if_foreground(&turn);

    // 3. Assemble context
    let ctx = manager.assemble_context(None).unwrap();
    assert_eq!(ctx.messages.len(), 3); // System (including Skills) + User + Assistant

    // 4. Check stats
    let stats = manager.get_context_stats().unwrap();
    assert_eq!(stats.total_branch_messages, 2);
    assert_eq!(stats.summary_count, 0);

    // 5. Branch session
    let branch = manager
        .branch_from_message(
            &manager.get_active_leaf().unwrap_or_default(),
            Some("Forked Branch"),
        )
        .unwrap();
    assert_eq!(branch.title, "Forked Branch");
}

#[test]
fn explicit_memories_are_fresh_scoped_relevant_accounted_and_survive_restart() {
    let root = std::env::temp_dir().join(format!(
        "pivon-m02-explicit-memory-{}-{}",
        std::process::id(),
        fastrand()
    ));
    let database = root.join("db").join("sessions.sqlite");
    let config = PivonConfig {
        explicit_memory_token_cap: 256,
        ..PivonConfig::default()
    };

    let current_session_id = {
        let store = MetadataStore::open(&database).unwrap();
        let manager = ContextManager::new(store.clone(), &config);
        let current = manager
            .create_session(Some("Memory scope B"), None, None)
            .unwrap();
        let other = store
            .create_session("memory-scope-a", None, "Other", None)
            .unwrap();
        let mut turn = manager.bind_session(None).unwrap();
        manager
            .record_user_message_in(&mut turn, "Which language should I use for project code?")
            .unwrap();

        for (key, text, scope) in [
            (
                "language preference",
                "I prefer Rust for project code.",
                MemoryScope::Global,
            ),
            (
                "project coding setup",
                "This project uses Rust for code.",
                MemoryScope::Session {
                    session_id: current.id.clone(),
                },
            ),
            (
                "other session setup",
                "Another session uses Rust for code.",
                MemoryScope::Session {
                    session_id: other.id,
                },
            ),
            (
                "favorite meal",
                "I like pizza for dinner.",
                MemoryScope::Global,
            ),
        ] {
            store
                .remember_memory(NewMemory {
                    key: key.into(),
                    text: text.into(),
                    scope,
                    source_session_id: None,
                    source_message_id: None,
                    provenance: MemoryProvenance::ExplicitUser,
                })
                .unwrap();
        }
        current.id
    };

    let reopened = MetadataStore::open(&database).unwrap();
    let manager = ContextManager::new(reopened.clone(), &config);
    manager
        .create_session(Some("Preference after restart"), None, None)
        .unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    manager
        .record_user_message_in(&mut turn, "Which language should I use for project code?")
        .unwrap();
    manager.activate_context_if_foreground(&turn);
    let new_session_context = manager.bind_session(None).unwrap();
    let new_session_assembly = manager
        .assemble_context_in(&new_session_context, None)
        .unwrap();
    let new_session_system = new_session_assembly.messages[0].content.as_deref().unwrap();
    let new_session_memory = explicit_memory_message(&new_session_assembly.messages)
        .and_then(|message| message.content.as_deref())
        .expect("confirmed memory is a separate attributed data message");
    assert!(!new_session_system.contains("I prefer Rust for project code."));
    assert!(new_session_memory.contains("I prefer Rust for project code."));
    assert!(!new_session_memory.contains("This project uses Rust for code."));
    assert_eq!(new_session_assembly.accounting.explicit_memory_records, 1);

    manager.switch_session(&current_session_id).unwrap();
    let context = manager.bind_session(Some(&current_session_id)).unwrap();
    let assembled = manager.assemble_context_in(&context, None).unwrap();
    let system = assembled.messages[0].content.as_deref().unwrap();
    let memory_message = explicit_memory_message(&assembled.messages)
        .expect("scoped memory is present as a separate message");
    assert!(!system.contains("I prefer Rust for project code."));
    assert!(!system.contains("This project uses Rust for code."));
    assert_eq!(memory_message.role, crate::engine::MessageRole::User);
    assert_eq!(
        memory_message.name.as_deref(),
        Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
    );
    let memory_text = memory_message.content.as_deref().unwrap();
    assert!(memory_text.contains("I prefer Rust for project code."));
    assert!(memory_text.contains("This project uses Rust for code."));
    assert!(!memory_text.contains("Another session uses Rust for code."));
    assert!(!memory_text.contains("I like pizza for dinner."));
    assert_eq!(assembled.accounting.included_history_messages, 1);
    assert!(assembled.accounting.explicit_memory_tokens > 0);
    assert_eq!(assembled.accounting.explicit_memory_records, 2);
    assert!(assembled.accounting.explicit_memory_tokens <= config.explicit_memory_token_cap);
    assert!(assembled.accounting.fits_context);
    assert!(assembled.accounting.request_total_tokens <= assembled.accounting.total_context);
    assert_eq!(
        assembled.accounting.assembled_tokens,
        assembled.accounting.system_tokens
            + assembled.accounting.tool_schema_tokens
            + assembled.accounting.skills_tokens
            + assembled.accounting.convo_tokens
            + assembled.accounting.summary_tokens
            + assembled.accounting.injected_tokens
            + assembled.accounting.explicit_memory_tokens
            + assembled.accounting.framing_tokens
    );
    let stats = manager.get_context_stats_in(&context).unwrap();
    assert_eq!(stats.explicit_memory_records, 2);
    assert_eq!(
        stats.explicit_memory_tokens,
        assembled.accounting.explicit_memory_tokens
    );

    let global = reopened
        .list_memories(pivon_memory::MemoryFilter {
            scope: Some(MemoryScope::Global),
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .find(|record| record.key.as_deref() == Some("language preference"))
        .unwrap();
    reopened
        .update_memory(
            &global.id,
            MemoryUpdate {
                scope: MemoryScope::Global,
                key: "language preference".into(),
                text: "I now use Go for project code.".into(),
            },
        )
        .unwrap();
    let updated = manager.assemble_context_in(&context, None).unwrap();
    let updated_system = updated.messages[0].content.as_deref().unwrap();
    let updated_memory = explicit_memory_message(&updated.messages)
        .and_then(|message| message.content.as_deref())
        .expect("updated memory is refreshed into the separate message");
    assert!(!updated_system.contains("I now use Go for project code."));
    assert!(updated_memory.contains("I now use Go for project code."));
    assert!(!updated_memory.contains("I prefer Rust for project code."));

    reopened
        .forget_memory(&global.id, MemoryScope::Global)
        .unwrap();
    let forgotten = manager.assemble_context_in(&context, None).unwrap();
    let forgotten_system = forgotten.messages[0].content.as_deref().unwrap();
    let forgotten_memory = explicit_memory_message(&forgotten.messages)
        .and_then(|message| message.content.as_deref())
        .expect("remaining session memory stays separately attributed");
    assert!(!forgotten_system.contains("I now use Go for project code."));
    assert!(forgotten_memory.contains("This project uses Rust for code."));
    assert!(!forgotten_memory.contains("I now use Go for project code."));
    assert_eq!(forgotten.accounting.explicit_memory_records, 1);

    let scoped_record = reopened
        .list_memories(pivon_memory::MemoryFilter {
            scope: Some(MemoryScope::Session {
                session_id: current_session_id.clone(),
            }),
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    reopened
        .forget_memory(
            &scoped_record.id,
            MemoryScope::Session {
                session_id: current_session_id,
            },
        )
        .unwrap();
    let cleared = manager.assemble_context_in(&context, None).unwrap();
    assert_eq!(cleared.accounting.explicit_memory_records, 0);
    assert_eq!(cleared.accounting.explicit_memory_tokens, 0);
    assert!(explicit_memory_message(&cleared.messages).is_none());
    drop(context);
    drop(manager);
    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn project_scoped_memories_inject_only_for_sessions_in_that_project() {
    let root = std::env::temp_dir().join(format!(
        "pivon-project-memory-{}-{}",
        std::process::id(),
        fastrand()
    ));
    let proj_a_dir = root.join("proj_a");
    let proj_b_dir = root.join("proj_b");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();

    let store = MetadataStore::open_in_memory().unwrap();
    let proj_a = store
        .add_or_touch_project("Alpha", &proj_a_dir.to_string_lossy())
        .unwrap();
    let proj_b = store
        .add_or_touch_project("Beta", &proj_b_dir.to_string_lossy())
        .unwrap();
    store
        .remember_memory(NewMemory {
            key: "build command".into(),
            text: "Use cargo nextest for Alpha builds.".into(),
            scope: MemoryScope::Project {
                project_root: proj_a.root_path.clone(),
            },
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })
        .unwrap();

    let manager = ContextManager::new(store, &PivonConfig::default());

    let sess_a = manager
        .create_session(Some("Alpha work"), None, Some(&proj_a.id))
        .unwrap();
    let mut ctx_a = manager.bind_session(Some(&sess_a.id)).unwrap();
    manager
        .record_user_message_in(&mut ctx_a, "How do I run Alpha builds?")
        .unwrap();
    let assembled_a = manager.assemble_context_in(&ctx_a, None).unwrap();
    let mem_a = explicit_memory_message(&assembled_a.messages)
        .and_then(|m| m.content.as_deref())
        .expect("project A session should receive project A memory");
    assert!(mem_a.contains("Use cargo nextest for Alpha builds."));
    assert!(mem_a.contains("scope=\"project\""));

    let sess_b = manager
        .create_session(Some("Beta work"), None, Some(&proj_b.id))
        .unwrap();
    let mut ctx_b = manager.bind_session(Some(&sess_b.id)).unwrap();
    manager
        .record_user_message_in(&mut ctx_b, "How do I run Alpha builds?")
        .unwrap();
    let assembled_b = manager.assemble_context_in(&ctx_b, None).unwrap();
    assert!(explicit_memory_message(&assembled_b.messages).is_none());

    let sess_none = manager
        .create_session(Some("General work"), None, None)
        .unwrap();
    let mut ctx_none = manager.bind_session(Some(&sess_none.id)).unwrap();
    manager
        .record_user_message_in(&mut ctx_none, "How do I run Alpha builds?")
        .unwrap();
    let assembled_none = manager.assemble_context_in(&ctx_none, None).unwrap();
    assert!(explicit_memory_message(&assembled_none.messages).is_none());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn test_switch_session_restores_latest_leaf_for_follow_up() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();
    let manager = ContextManager::new(store, &config);

    let session = manager
        .create_session(Some("Follow-up Test"), None, None)
        .unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    manager.record_user_message_in(&mut turn, "My name is Ada.").unwrap();
    let assistant = manager
        .record_assistant_message_in(&mut turn, Some("Nice to meet you, Ada."), None)
        .unwrap();
    manager.activate_context_if_foreground(&turn);

    manager.switch_session(&session.id).unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    let follow_up = manager.record_user_message_in(&mut turn, "What is my name?").unwrap();
    manager.activate_context_if_foreground(&turn);

    assert_eq!(follow_up.parent_message_id, Some(assistant.id));
    let assembled = manager.assemble_context(None).unwrap();
    let contents: Vec<&str> = assembled
        .messages
        .iter()
        .filter_map(|message| message.content.as_deref())
        .collect();
    assert!(contents.iter().any(|content| content.contains("Ada")));
    assert!(contents
        .iter()
        .any(|content| content.contains("What is my name?")));
}

#[test]
fn stream_context_survives_switch_and_branch_then_reloads_from_sqlite() {
    let root = std::env::temp_dir().join(format!(
        "pivon-c02-context-{}-{}",
        std::process::id(),
        fastrand()
    ));
    let database = root.join("db").join("sessions.sqlite");
    let (session_a, session_b, assistant_a) = {
        let store = MetadataStore::open(&database).unwrap();
        let manager = ContextManager::new(store.clone(), &PivonConfig::default());
        let session_a = manager.create_session(Some("Stream A"), None, None).unwrap();
        let mut stream_a = manager.bind_session(Some(&session_a.id)).unwrap();
        let user_a = manager
            .record_user_message_in(&mut stream_a, "belongs to A")
            .unwrap();
        manager.assemble_context_in(&stream_a, None).unwrap();

        let session_b = manager.create_session(Some("Stream B"), None, None).unwrap();
        let mut turn = manager.bind_session(None).unwrap();
        let user_b = manager.record_user_message_in(&mut turn, "belongs to B").unwrap();
        manager.activate_context_if_foreground(&turn);
        let _branch_b = manager
            .branch_from_message(&user_b.id, Some("B branch"))
            .unwrap();
        assert!(
            manager
                .get_context_stats_in(&stream_a)
                .unwrap()
                .request_accounted
        );

        let assistant_a = manager
            .record_assistant_message_in(&mut stream_a, Some("A response"), None)
            .unwrap();
        assert_eq!(user_a.session_id, session_a.id);
        assert_eq!(assistant_a.session_id, session_a.id);
        assert_eq!(assistant_a.parent_message_id, Some(user_a.id));
        (session_a, session_b, assistant_a)
    };

    let reopened = MetadataStore::open(&database).unwrap();
    let messages_a = reopened.get_session_messages(&session_a.id).unwrap();
    let messages_b = reopened.get_session_messages(&session_b.id).unwrap();
    assert!(messages_a.iter().any(|message| {
        message.id == assistant_a.id && message.content.as_deref() == Some("A response")
    }));
    assert!(messages_a
        .iter()
        .all(|message| message.content.as_deref() != Some("belongs to B")));
    assert!(messages_b
        .iter()
        .any(|message| message.content.as_deref() == Some("belongs to B")));

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn persisted_tool_turn_keeps_grouped_calls_and_optional_continuation() {
    let root = std::env::temp_dir().join(format!(
        "pivon-c02-tool-group-{}-{}",
        std::process::id(),
        fastrand()
    ));
    let database = root.join("db").join("sessions.sqlite");
    let (session_id, final_leaf) = {
        let store = MetadataStore::open(&database).unwrap();
        let manager = ContextManager::new(store.clone(), &PivonConfig::default());
        let session = manager.create_session(Some("Tool group"), None, None).unwrap();
        let mut context = manager.bind_session(None).unwrap();
        manager
            .record_user_message_in(&mut context, "run two tools")
            .unwrap();
        manager.activate_context_if_foreground(&context);
        let calls = vec![
            ToolCall {
                id: "call_a".into(),
                call_type: "function".into(),
                function: crate::engine::FunctionCall {
                    name: "first_tool".into(),
                    arguments: "{}".into(),
                },
            },
            ToolCall {
                id: "call_b".into(),
                call_type: "function".into(),
                function: crate::engine::FunctionCall {
                    name: "second_tool".into(),
                    arguments: "{\"approved\":false}".into(),
                },
            },
        ];
        manager
            .record_assistant_message_in(&mut context, None, Some(&calls))
            .unwrap();
        manager
            .record_tool_message_in(&mut context, "first result", "call_a", "first_tool")
            .unwrap();
        manager
            .record_tool_message_in(
                &mut context,
                "Tool execution was rejected by the user.",
                "call_b",
                "second_tool",
            )
            .unwrap();
        manager
            .record_assistant_message_in(&mut context, Some("combined answer"), None)
            .unwrap();
        manager.activate_context_if_foreground(&context);
        (session.id, context.leaf_id().unwrap().to_string())
    };

    let reopened = MetadataStore::open(&database).unwrap();
    let messages = reopened.get_session_messages(&session_id).unwrap();
    let assistant_group = messages
        .iter()
        .find(|message| message.tool_calls_json.is_some())
        .expect("grouped assistant envelope persisted");
    let calls: Vec<ToolCall> =
        serde_json::from_str(assistant_group.tool_calls_json.as_deref().unwrap()).unwrap();
    assert_eq!(calls.len(), 2);
    let tool_messages: Vec<_> = messages
        .iter()
        .filter(|message| message.role == "tool")
        .collect();
    assert_eq!(tool_messages.len(), 2);
    assert_eq!(tool_messages[0].tool_call_id.as_deref(), Some("call_a"));
    assert_eq!(tool_messages[1].tool_call_id.as_deref(), Some("call_b"));
    assert_eq!(messages.last().unwrap().id, final_leaf);

    let reopened_manager = ContextManager::new(reopened.clone(), &PivonConfig::default());
    reopened_manager.switch_session(&session_id).unwrap();
    let mut turn = reopened_manager.bind_session(None).unwrap();
    let follow_up = reopened_manager
        .record_user_message_in(&mut turn, "continue from the saved tool turn")
        .unwrap();
    assert_eq!(
        follow_up.parent_message_id.as_deref(),
        Some(final_leaf.as_str())
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn test_legacy_disconnected_roots_remain_in_context() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();
    let manager = ContextManager::new(store, &config);
    let session = manager
        .create_session(Some("Legacy History"), None, None)
        .unwrap();

    manager
        .metadata_store()
        .add_session_message(&MessageRecord {
            id: "legacy_user".to_string(),
            session_id: session.id.clone(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("The user's original requirement".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 8,
            created_at: 1,
        })
        .unwrap();
    manager
        .metadata_store()
        .add_session_message(&MessageRecord {
            id: "legacy_assistant".to_string(),
            session_id: session.id.clone(),
            parent_message_id: None,
            role: "assistant".to_string(),
            content: Some("The assistant's original answer".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 8,
            created_at: 2,
        })
        .unwrap();

    manager.switch_session(&session.id).unwrap();
    let assembled = manager.assemble_context(None).unwrap();
    let contents: Vec<&str> = assembled
        .messages
        .iter()
        .filter_map(|message| message.content.as_deref())
        .collect();
    assert!(contents
        .iter()
        .any(|content| content.contains("original requirement")));
    assert!(contents
        .iter()
        .any(|content| content.contains("original answer")));
}

#[test]
fn test_context_manager_system_prompt_is_grounded_with_tools() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();
    let manager = ContextManager::new(store, &config);

    manager.create_session(Some("Grounded Test"), None, None).unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    manager.record_user_message_in(&mut turn, "Check schedule").unwrap();
    manager.activate_context_if_foreground(&turn);

    let ctx = manager.assemble_context(None).unwrap();
    let sys_msg = ctx.messages.first().expect("system message exists");
    let content = sys_msg.content.as_deref().unwrap_or_default();

    assert!(content.contains("<host_environment>"));
    assert!(content.contains("<tool_calling_guidance>"));
    assert!(!content.contains("schedule_task"));
    assert!(!content.contains("list_scheduled_tasks"));
    assert!(!content.contains("cancel_scheduled_task"));
}

#[test]
fn direct_answer_is_one_submission_and_keeps_custom_instructions_and_history() {
    let config = PivonConfig {
        system_prompt: "Yanıtı kısa tut.".into(),
        ..PivonConfig::default()
    };
    let manager = ContextManager::new(MetadataStore::open_in_memory().unwrap(), &config);
    manager.create_session(Some("Direct"), None, None).unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    manager.record_user_message_in(&mut turn, "Önceki mesaj").unwrap();
    manager
        .record_assistant_message_in(&mut turn, Some("Tamam."), None)
        .unwrap();
    manager.record_user_message_in(&mut turn, "Şimdi?").unwrap();
    manager.activate_context_if_foreground(&turn);
    let session = manager.bind_session(None).unwrap();
    let direct = manager
        .assemble_submission(&session, None, &manager.token_counter, true)
        .unwrap();
    let system = direct.messages[0].content.as_deref().unwrap();
    assert!(system.starts_with("Yanıtı kısa tut."));
    assert!(!system.contains("<host_environment>"));
    assert!(!system.contains("<tool_calling_guidance>"));
    assert_eq!(direct.messages[1].content.as_deref(), Some("Önceki mesaj"));
    assert_eq!(direct.messages[3].content.as_deref(), Some("Şimdi?"));
    let next = manager.assemble_context(None).unwrap();
    let normal = next.messages[0].content.as_deref().unwrap();
    assert!(normal.contains("<host_environment>"));
    assert!(normal.contains("<tool_calling_guidance>"));
    assert_eq!(
        serde_json::json!(direct.messages[1..]),
        serde_json::json!(next.messages[1..])
    );
}

#[test]
fn transient_environment_refreshes_each_assembly_without_persisting_or_misaccounting() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();
    let mut manager = ContextManager::new(store.clone(), &config);
    let session = manager.create_session(Some("Environment"), None, None).unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    manager
        .record_user_message_in(&mut turn, "Keep the original prompt")
        .unwrap();
    manager.activate_context_if_foreground(&turn);
    let history_before = store.get_session_messages(&session.id).unwrap();
    let clock_values = Arc::new(Mutex::new(std::collections::VecDeque::from([
        crate::config::HostEnvironment {
            local_datetime: "2026-09-26 23:59:58".into(),
            timezone_name: "Europe/Istanbul".into(),
            utc_offset: "+03:00".into(),
            operating_system: "windows".into(),
            architecture: "x86_64".into(),
            workspace: "C:\\work\\project".into(),
        },
        crate::config::HostEnvironment {
            local_datetime: "2026-09-27 00:01:02".into(),
            timezone_name: "UTC".into(),
            utc_offset: "+00:00".into(),
            operating_system: "windows".into(),
            architecture: "x86_64".into(),
            workspace: "C:\\work\\project".into(),
        },
    ])));
    let values = clock_values.clone();
    manager.environment_provider = Arc::new(move || values.lock().unwrap().pop_front().unwrap());

    let first = manager.assemble_context(None).unwrap();
    let second = manager.assemble_context(None).unwrap();
    let first_system = first.messages[0].content.as_deref().unwrap();
    let second_system = second.messages[0].content.as_deref().unwrap();

    assert_eq!(first_system.matches("<host_environment>").count(), 1);
    assert_eq!(second_system.matches("<host_environment>").count(), 1);
    assert!(first_system.contains("2026-09-26 23:59:58"));
    assert!(first_system.contains("Europe/Istanbul (UTC offset +03:00)"));
    assert!(second_system.contains("2026-09-27 00:01:02"));
    assert!(second_system.contains("UTC (UTC offset +00:00)"));
    assert!(second_system.contains("C:\\work\\project"));
    assert!(!second_system.contains("User Home"));
    assert!(!second_system.contains("User Desktop"));
    assert_eq!(
        second.accounting.system_tokens,
        manager.token_counter.estimate_message(&second.messages[0]),
        "system accounting includes the exact current environment block"
    );

    let history_after = store.get_session_messages(&session.id).unwrap();
    assert_eq!(history_after, history_before);
    assert_eq!(
        history_after.len(),
        1,
        "environment is not persisted as a user message"
    );
    assert_eq!(
        history_after[0].content.as_deref(),
        Some("Keep the original prompt")
    );
    assert_eq!(
        first.accounting.system_tokens,
        manager.token_counter.estimate_message(&first.messages[0])
    );
}

#[test]
fn test_context_stats_partitions_sum_to_assembled_tokens() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();
    let manager = ContextManager::new(store, &config);

    manager
        .create_session(Some("Partition Sum Test"), None, None)
        .unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    manager.record_user_message_in(&mut turn, "Hello, how are you?").unwrap();
    manager
        .record_assistant_message_in(&mut turn, Some("I am doing great! Let's write some code."), None)
        .unwrap();
    manager.activate_context_if_foreground(&turn);

    manager.assemble_context(None).unwrap();
    let stats = manager.get_context_stats().unwrap();
    assert!(stats.system_tokens > 0, "system_tokens must be positive");
    assert!(stats.convo_tokens > 0, "convo_tokens must be positive");
    assert_eq!(
        stats.assembled_tokens,
        stats.system_tokens
            + stats.tool_schema_tokens
            + stats.skills_tokens
            + stats.convo_tokens
            + stats.summary_tokens
            + stats.injected_tokens
            + stats.explicit_memory_tokens
            + stats.request_framing_tokens,
        "assembled_tokens must strictly equal the sum of all individual partitions"
    );
}

#[test]
fn test_context_stats_separates_tools_and_skills_overhead() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig::default();
    let manager = ContextManager::new(store, &config);

    manager
        .create_session(Some("Harness Overhead Test"), None, None)
        .unwrap();
    let skill_call = [ToolCall {
        id: "call_1".to_string(),
        call_type: "function".to_string(),
        function: crate::engine::FunctionCall {
            name: "read_skills".to_string(),
            arguments: "{}".to_string(),
        },
    }];
    let mut turn = manager.bind_session(None).unwrap();
    manager
        .record_assistant_message_in(&mut turn, None, Some(&skill_call))
        .unwrap();
    manager
        .record_tool_message_in(&mut turn, "Loaded skill instructions", "call_1", "read_skills")
        .unwrap();
    manager.activate_context_if_foreground(&turn);
    manager.assemble_context(None).unwrap();
    let stats = manager.get_context_stats().unwrap();

    // System overhead includes only the base prompt and tool schemas.
    assert!(
        stats.system_tokens > 0,
        "system_tokens ({}) must be positive",
        stats.system_tokens
    );
    assert!(
        stats.skills_tokens > 0,
        "loaded Skills must be separately reported"
    );
    assert!(
        stats.convo_tokens > 0,
        "the complete skill-call envelope is conversation history"
    );
    assert_eq!(
        stats.assembled_tokens,
        stats.system_tokens
            + stats.tool_schema_tokens
            + stats.skills_tokens
            + stats.convo_tokens
            + stats.summary_tokens
            + stats.injected_tokens
            + stats.explicit_memory_tokens
            + stats.request_framing_tokens
    );
}

#[tokio::test]
async fn request_accounting_uses_exact_schema_and_sent_history_window() {
    let store = MetadataStore::open_in_memory().unwrap();
    let config = PivonConfig {
        context_length: 4096,
        max_tokens: 512,
        ..PivonConfig::default()
    };
    let manager = ContextManager::new(store, &config);

    manager
        .create_session(Some("Request Accounting"), None, None)
        .unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    for index in 0..24 {
        manager
            .record_user_message_in(&mut turn, &format!("user turn {index}: {}", "context ".repeat(24)))
            .unwrap();
        manager
            .record_assistant_message_in(&mut turn, 
                Some(&format!(
                    "assistant turn {index}: {}",
                    "response ".repeat(24)
                )),
                None,
            )
            .unwrap();
    }
    manager.activate_context_if_foreground(&turn);

    let small_schema = serde_json::json!([
        { "type": "function", "function": {
            "name": "small_tool", "description": "small", "parameters": {}
        }}
    ]);
    let large_schema = serde_json::json!([
        { "type": "function", "function": {
            "name": "small_tool", "description": "small", "parameters": {}
        }},
        { "type": "function", "function": {
            "name": "large_mcp_tool", "description": "large", "parameters": {
                "type": "object", "properties": {
                    "payload": { "type": "string", "description": "{}".repeat(80) }
                }
            }
        }}
    ]);

    let small = manager.assemble_context(Some(&small_schema)).unwrap();
    assert!(small.accounting.tool_schema_tokens > 0);
    assert!(small.accounting.included_history_messages < 48);
    assert_eq!(
        small.accounting.assembled_tokens, small.total_tokens,
        "accounting must describe the actual assembled request"
    );

    let large = manager.assemble_context(Some(&large_schema)).unwrap();
    assert!(large.accounting.tool_schema_tokens > small.accounting.tool_schema_tokens);
    assert!(
        large.accounting.included_history_messages <= small.accounting.included_history_messages
    );
}

#[test]
fn branch_from_message_is_collision_free_and_indexes_episodic() {
    let root = std::env::temp_dir().join(format!(
        "pivon-branch-unique-{}-{}",
        std::process::id(),
        fastrand()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let store = MetadataStore::open(&root.join("meta.db")).unwrap();
    let config = PivonConfig::default();
    let mut manager = ContextManager::new(store, &config);
    let session = manager.create_session(Some("Root"), None, None).unwrap();
    let mut turn = manager.bind_session(None).unwrap();
    let u1 = manager
        .record_user_message_in(&mut turn, "UniqueAlphaToken in root conversation")
        .unwrap();
    manager.activate_context_if_foreground(&turn);

    let b1 = manager
        .branch_from_message(&u1.id, Some("Branch 1"))
        .unwrap();
    manager
        .set_active_leaf(&session.id, Some(u1.id.clone()))
        .unwrap();
    let b2 = manager
        .branch_from_message(&u1.id, Some("Branch 2"))
        .unwrap();
    assert_ne!(
        b1.id, b2.id,
        "two branches in the same second must not collide"
    );

    let hits = manager
        .metadata_store
        .search_episodic_history_excluding(&b2.id, None, "UniqueAlphaToken", None, 5, None)
        .unwrap();
    assert!(
        !hits.is_empty(),
        "forked ancestral messages must be indexed into episodic_turns"
    );

    let updated_cfg = PivonConfig {
        project_folder: Some(root.join("updated-workspace")),
        ..PivonConfig::default()
    };
    manager.update_system_prompt(&updated_cfg);
    let env = (manager.environment_provider)();
    assert!(
        env.workspace.contains("updated-workspace"),
        "environment_provider must update after update_system_prompt: {}",
        env.workspace
    );
    let _ = std::fs::remove_dir_all(&root);
}
