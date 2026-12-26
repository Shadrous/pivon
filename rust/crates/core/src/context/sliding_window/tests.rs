use super::*;

fn record(
    id: &str,
    role: &str,
    content: &str,
    tool_call_id: Option<&str>,
    tool_calls_json: Option<String>,
    name: Option<&str>,
) -> MessageRecord {
    MessageRecord {
        id: id.to_string(),
        session_id: "c01-session".to_string(),
        parent_message_id: None,
        role: role.to_string(),
        content: Some(content.to_string()),
        name: name.map(str::to_string),
        tool_call_id: tool_call_id.map(str::to_string),
        tool_calls_json,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 0,
        created_at: 0,
    }
}

fn two_calls() -> String {
    serde_json::to_string(&vec![
        ToolCall {
            id: "call_a".to_string(),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "first_tool".to_string(),
                arguments: "{}".to_string(),
            },
        },
        ToolCall {
            id: "call_b".to_string(),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "second_tool".to_string(),
                arguments: "{}".to_string(),
            },
        },
    ])
    .unwrap()
}

#[test]
fn explicit_memory_refresh_replaces_only_the_ephemeral_message() {
    let mut old_memory = ChatMessage::user("old confirmed memory");
    old_memory.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
    let mut fresh_memory = ChatMessage::user("fresh confirmed memory");
    fresh_memory.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
    let mut messages = vec![
        ChatMessage::system("system"),
        old_memory,
        ChatMessage::user("latest user prompt"),
        ChatMessage::assistant("tool call envelope"),
        ChatMessage::tool("tool result", "call-1", "fixture"),
    ];

    replace_explicit_memory_message(
        &mut messages,
        &[ChatMessage::system("fresh system"), fresh_memory],
    );
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages[1].name.as_deref(),
        Some(EXPLICIT_MEMORY_MESSAGE_NAME)
    );
    assert_eq!(
        messages[1].content.as_deref(),
        Some("fresh confirmed memory")
    );
    assert_eq!(messages[2].content.as_deref(), Some("latest user prompt"));
    assert_eq!(messages[3].content.as_deref(), Some("tool call envelope"));
    assert_eq!(messages[4].content.as_deref(), Some("tool result"));

    replace_explicit_memory_message(&mut messages, &[ChatMessage::system("fresh system")]);
    assert_eq!(messages.len(), 4);
    assert!(messages
        .iter()
        .all(|message| !is_explicit_memory_message(message)));
    assert_eq!(messages[1].content.as_deref(), Some("latest user prompt"));
    assert_eq!(messages[2].content.as_deref(), Some("tool call envelope"));
    assert_eq!(messages[3].content.as_deref(), Some("tool result"));
}

#[test]
fn old_attachments_go_before_old_text() {
    let image = |name: &str, id: char| MessageAttachment {
        id: id.to_string().repeat(64),
        name: name.into(),
        mime: "image/png".into(),
        kind: crate::attachments::MediaKind::Image,
        bytes: 10,
        width: Some(640),
        height: Some(480),
        duration_ms: None,
    };
    let mut old = record("m1", "user", "What is in this chart?", None, None, None);
    old.attachments_json = MessageAttachment::list_to_json(&[image("old.png", 'a')]);
    let reply = record("m2", "assistant", "A rising line.", None, None, None);
    let mut latest = record("m3", "user", "And this one?", None, None, None);
    latest.attachments_json = MessageAttachment::list_to_json(&[image("new.png", 'b')]);
    let history = vec![old, reply, latest];
    let input = ModelInput {
        modalities: crate::attachments::InputModalities {
            image: true,
            ..Default::default()
        },
        profile: crate::attachments::MediaProfile {
            fixed_image_tokens: Some(2000),
            ..Default::default()
        },
        ..Default::default()
    };
    let assemble = |context: usize, input: &ModelInput| {
        SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
            system_prompt: "system",
            injected_memory: &InjectedMemory::new(),
            summaries: &[],
            branch_messages: &history,
            budget: &ContextBudget::new(context, 1024),
            token_counter: &TokenCounter::new("127.0.0.1", 1),
            tools_schema: None,
            session_id: "s",
            project_root: None,
            explicit_memories: &[],
            model_input: input,
            earlier_plan: &HistoryPlan::default(),
        })
        .unwrap()
        .messages
    };
    // Room for one image: the latest keeps it, the older message keeps
    // its text with a placeholder.
    let tight = assemble(4096, &input);
    let first = tight
        .iter()
        .find(|m| m.content.as_deref().unwrap_or("").contains("chart"))
        .unwrap();
    assert!(first.media.attachments.is_empty());
    assert_eq!(
        first.content.as_deref(),
        Some("[image: old.png]\n\nWhat is in this chart?")
    );
    let last = tight.last().unwrap();
    assert_eq!(last.media.attachments.len(), 1);
    assert_eq!(last.media.tokens, 2002);
    // Room for both.
    let roomy = assemble(16384, &input);
    assert_eq!(
        roomy
            .iter()
            .map(|m| m.media.attachments.len())
            .sum::<usize>(),
        2
    );
    // A text-only model sees placeholders only.
    let text_only = assemble(16384, &ModelInput::default());
    assert!(text_only.iter().all(|m| m.media.attachments.is_empty()));
    assert_eq!(
        text_only.last().unwrap().content.as_deref(),
        Some("[image: new.png]\n\nAnd this one?")
    );
}

#[test]
fn grounding_is_reserved_before_filling_history() {
    let budget = ContextBudget::new(2048, 512);
    let counter = TokenCounter::new("127.0.0.1", 1);
    let mut injected = InjectedMemory::new();
    injected.add(crate::context::injected_memory::InjectedChunk {
        id: "fixture".into(),
        source_path: "fixture.md".into(),
        content: "grounding reference ".repeat(120),
        score: 1.0,
        pinned: false,
    });
    let history: Vec<_> = (0..40)
        .map(|i| MessageRecord {
            id: format!("m{i}"),
            session_id: "fixture".into(),
            parent_message_id: None,
            role: "user".into(),
            content: Some("history word ".repeat(20)),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            tool_call_id: None,
            name: None,
            token_count: 0,
            created_at: i,
        })
        .collect();
    let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &injected,
        summaries: &[],
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();
    assert!(assembled.accounting.injected_tokens > 0);
    assert!(assembled.accounting.included_history_messages > 0);
    assert!(
        assembled.total_tokens + budget.generation_reserve <= budget.total_context,
        "request {} + reserve {} exceeds {}",
        assembled.total_tokens,
        budget.generation_reserve,
        budget.total_context
    );
}

#[test]
fn test_sliding_window_assembly_and_budget_respect() {
    let budget = ContextBudget::new(4096, 1024);
    let token_counter = TokenCounter::new("127.0.0.1", 8080);
    let injected_memory = InjectedMemory::new();
    let summaries = Vec::new();

    // Create 20 conversation messages
    let mut messages = Vec::new();
    for i in 1..=20 {
        messages.push(MessageRecord {
            id: format!("m{}", i),
            session_id: "s1".to_string(),
            parent_message_id: if i > 1 {
                Some(format!("m{}", i - 1))
            } else {
                None
            },
            role: if i % 2 == 1 {
                "user".to_string()
            } else {
                "assistant".to_string()
            },
            content: Some(format!(
                "This is message turn {} with detailed explanation content repeating...",
                i
            )),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 20,
            created_at: i as u64 * 100,
        });
    }

    let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "System instructions",
        injected_memory: &injected_memory,
        summaries: &summaries,
        branch_messages: &messages,
        budget: &budget,
        token_counter: &token_counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();

    assert!(!assembled.messages.is_empty());
    assert_eq!(assembled.messages[0].role, MessageRole::System);
    assert_eq!(
        assembled
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::System)
            .count(),
        1,
        "Gemma chat templates require one leading system message"
    );
    assert!(assembled.total_tokens < budget.total_context);
}

#[test]
fn large_tool_group_is_omitted_as_a_whole_and_latest_prompt_is_retained() {
    let budget = ContextBudget::new(2048, 512);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let calls = serde_json::to_string(&vec![ToolCall {
        id: "old_call".to_string(),
        call_type: "function".to_string(),
        function: crate::engine::FunctionCall {
            name: "old_tool".to_string(),
            arguments: "{}".to_string(),
        },
    }])
    .unwrap();
    let history = vec![
        record(
            "old-assistant",
            "assistant",
            &"large old context ".repeat(2_000),
            None,
            Some(calls),
            None,
        ),
        record(
            "old-tool",
            "tool",
            "small result",
            Some("old_call"),
            None,
            Some("old_tool"),
        ),
        record("latest", "user", "next prompt", None, None, None),
    ];

    let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &[],
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();

    assert!(assembled
        .messages
        .iter()
        .any(|message| message.content.as_deref() == Some("next prompt")));
    assert!(!assembled
        .messages
        .iter()
        .any(|message| message.role == MessageRole::Tool));
    assert!(!assembled
        .messages
        .iter()
        .any(|message| { message.role == MessageRole::Assistant && message.tool_calls.is_some() }));
}

#[test]
fn fitting_multi_call_group_keeps_envelope_and_all_results() {
    let budget = ContextBudget::new(4096, 512);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let history = vec![
        record("user", "user", "run both", None, None, None),
        record("assistant", "assistant", "", None, Some(two_calls()), None),
        record(
            "tool-a",
            "tool",
            "first result",
            Some("call_a"),
            None,
            Some("first_tool"),
        ),
        record(
            "tool-b",
            "tool",
            "second result",
            Some("call_b"),
            None,
            Some("second_tool"),
        ),
        record("latest", "user", "continue", None, None, None),
    ];

    let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &[],
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();
    let messages = &assembled.messages;
    let assistant_index = messages
        .iter()
        .position(|message| message.tool_calls.is_some())
        .expect("assistant envelope must be selected");
    let selected_tools = &messages[assistant_index + 1..assistant_index + 3];
    assert_eq!(selected_tools.len(), 2);
    assert!(selected_tools
        .iter()
        .all(|message| message.role == MessageRole::Tool));
    assert!(messages
        .iter()
        .any(|message| message.content.as_deref() == Some("continue")));
}

#[test]
fn oversized_latest_prompt_returns_capacity_error_instead_of_system_only_request() {
    let budget = ContextBudget::new(2048, 512);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let history = vec![record(
        "latest",
        "user",
        &"latest prompt ".repeat(10_000),
        None,
        None,
        None,
    )];

    let error = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &[],
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .expect_err("latest prompt overflow must be explicit");
    assert!(error.to_string().contains("current user prompt"));
}

fn summary(
    id: &str,
    level: usize,
    start_message_id: Option<&str>,
    end_message_id: Option<&str>,
    summary_text: &str,
    created_at: u64,
) -> SummaryRecord {
    SummaryRecord {
        id: id.to_string(),
        session_id: "c01-session".to_string(),
        level,
        start_message_id: start_message_id.map(str::to_string),
        end_message_id: end_message_id.map(str::to_string),
        summary_text: summary_text.to_string(),
        token_count: 10,
        created_at,
        method: "llm".to_string(),
        degraded: false,
        failure_reason: None,
    }
}

#[test]
fn format_summary_block_selects_latest_l2_and_appends_trailing_l1() {
    let summaries = vec![
        summary(
            "l1-1",
            1,
            Some("m1"),
            Some("m2"),
            "Decision: use SQLite.",
            10,
        ),
        summary(
            "l1-2",
            1,
            Some("m3"),
            Some("m4"),
            "Update: switched to Postgres.",
            20,
        ),
        summary(
            "l1-3",
            1,
            Some("m5"),
            Some("m6"),
            "Latest: added Redis cache.",
            30,
        ),
        summary("l2-1", 2, Some("m1"), Some("m2"), "Old L2: use SQLite.", 15),
        summary(
            "l2-2",
            2,
            Some("m1"),
            Some("m4"),
            "New L2: switched to Postgres.",
            25,
        ),
    ];

    let formatted = SlidingWindow::format_summary_block(&summaries).unwrap();
    assert!(formatted.contains("New L2: switched to Postgres."));
    assert!(formatted.contains("Latest: added Redis cache."));
    assert!(!formatted.contains("Old L2: use SQLite."));
    assert!(!formatted.contains("Decision: use SQLite."));
}

#[test]
fn format_summary_block_truncation_keeps_newest_tail_at_newline_boundary() {
    let old_line = format!("Old detail {}\n", "x".repeat(600));
    let newest_line = "Newest decision: ship the fix.";
    let summaries = vec![summary(
        "l1-1",
        1,
        Some("m1"),
        Some("m2"),
        &format!("{}{newest_line}", old_line.repeat(5)),
        10,
    )];

    let formatted = SlidingWindow::format_summary_block(&summaries).unwrap();
    assert!(formatted
        .starts_with("[Earlier summary truncated; use recall_history for older details.]\n"));
    assert!(formatted.ends_with(newest_line), "{formatted}");
}

#[test]
fn incremental_compaction_skips_covered_prefix_and_clears_needs_compaction() {
    let budget = ContextBudget::new(600, 200);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let history = vec![
        record("m1", "user", &"old question ".repeat(250), None, None, None),
        record(
            "m2",
            "assistant",
            &"old answer ".repeat(250),
            None,
            None,
            None,
        ),
        record("m3", "user", &"mid question ".repeat(250), None, None, None),
        record(
            "m4",
            "assistant",
            &"mid answer ".repeat(250),
            None,
            None,
            None,
        ),
        record("m5", "user", "latest question", None, None, None),
    ];

    let first = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &[],
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();
    assert!(first.needs_compaction);
    assert_eq!(first.messages_to_compact.len(), 4);

    let covered = vec![summary(
        "l1-1",
        1,
        Some("m1"),
        Some("m4"),
        "Compacted m1..m4",
        10,
    )];
    let second = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &covered,
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();
    assert!(!second.needs_compaction);
    assert!(second.messages_to_compact.is_empty());
}

#[test]
fn branch_isolation_l1_summary_on_branch_a_does_not_suppress_branch_b_compaction() {
    let budget = ContextBudget::new(600, 200);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let branch_b = vec![
        record("m1", "user", &"shared root ".repeat(150), None, None, None),
        record(
            "m2",
            "assistant",
            &"shared reply ".repeat(150),
            None,
            None,
            None,
        ),
        record(
            "b1",
            "user",
            &"branch b turn ".repeat(150),
            None,
            None,
            None,
        ),
        record(
            "b2",
            "assistant",
            &"branch b reply ".repeat(150),
            None,
            None,
            None,
        ),
        record("b3", "user", "latest on branch b", None, None, None),
    ];
    let branch_a_summary = vec![summary(
        "l1-branch-a",
        1,
        Some("a1"),
        Some("m2"),
        "Branch A summary",
        10,
    )];

    let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &branch_a_summary,
        branch_messages: &branch_b,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();
    assert!(assembled.needs_compaction);
    let ids: Vec<&str> = assembled
        .messages_to_compact
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(ids, vec!["m1", "m2", "b1", "b2"]);
}

#[test]
fn a_result_too_large_for_the_window_becomes_a_pointer_not_a_missing_call() {
    let budget = ContextBudget::new(2048, 512);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let calls = serde_json::to_string(&vec![ToolCall {
        id: "read".to_string(),
        call_type: "function".to_string(),
        function: crate::engine::FunctionCall {
            name: "read_file".to_string(),
            arguments: "{\"path\":\"big.py\"}".to_string(),
        },
    }])
    .unwrap();
    let history = vec![
        record("latest", "user", "fix big.py", None, None, None),
        record("call", "assistant", "", None, Some(calls), None),
        record(
            "result",
            "tool",
            &"some code\n".repeat(4_000),
            Some("read"),
            None,
            Some("read_file"),
        ),
    ];
    let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &[],
        branch_messages: &history,
        budget: &budget,
        token_counter: &counter,
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan: &HistoryPlan::default(),
    })
    .unwrap();

    assert!(assembled.accounting.fits_context);
    let result = assembled
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Tool)
        .and_then(|message| message.content.as_deref())
        .expect("the call and its result stay");
    assert!(result.contains("4000 lines") && result.contains("read_result(id="));
}

#[test]
fn a_small_overflow_shortens_the_reply_and_a_large_one_still_fails() {
    let mut accounting = ContextAccounting {
        total_context: 11_264,
        generation_reserve: 4_096,
        ..Default::default()
    };
    accounting.apply_prompt_count(7_274);
    assert!(!accounting.fits_context);
    accounting.absorb_small_overflow();
    assert!(accounting.fits_context);
    assert_eq!(accounting.generation_reserve, 3_990);
    assert_eq!(accounting.request_total_tokens, 11_264);

    accounting.generation_reserve = 4_096;
    accounting.apply_prompt_count(8_000);
    accounting.absorb_small_overflow();
    assert!(!accounting.fits_context);
    assert_eq!(accounting.generation_reserve, 4_096);
}

/// The tool results shown after each step of one long request.
fn results_after_each_step(steps: usize, lines: usize) -> Vec<Vec<String>> {
    let budget = ContextBudget::new(8192, 2048);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let mut history = vec![record("latest", "user", "fix it", None, None, None)];
    (0..steps)
        .map(|step| {
            let id = format!("call{step}");
            let calls = serde_json::to_string(&vec![ToolCall {
                id: id.clone(),
                call_type: "function".to_string(),
                function: crate::engine::FunctionCall {
                    name: "read_file".to_string(),
                    arguments: "{}".to_string(),
                },
            }])
            .unwrap();
            history.push(record(&id, "assistant", "", None, Some(calls), None));
            history.push(record(
                &format!("{step:08}-result"),
                "tool",
                &format!("line {step}\n").repeat(lines),
                Some(&id),
                None,
                Some("read_file"),
            ));
            let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
                system_prompt: "system",
                injected_memory: &InjectedMemory::new(),
                summaries: &[],
                branch_messages: &history,
                budget: &budget,
                token_counter: &counter,
                tools_schema: None,
                session_id: "",
                project_root: None,
                explicit_memories: &[],
                model_input: &ModelInput::default(),
                earlier_plan: &HistoryPlan::default(),
            })
            .unwrap();
            assert!(assembled.accounting.fits_context);
            let results: Vec<String> = assembled
                .messages
                .into_iter()
                .filter(|message| message.role == MessageRole::Tool)
                .map(|message| message.content.unwrap())
                .collect();
            results
        })
        .collect()
}

#[test]
fn results_stay_in_full_while_there_is_room() {
    let steps = results_after_each_step(8, 60);
    assert!(steps
        .last()
        .unwrap()
        .iter()
        .all(|result| !super::super::ledger::is_pointer(result)));
}

#[test]
fn most_steps_only_add_to_the_end_of_the_prompt() {
    let steps = results_after_each_step(30, 200);
    let rewrites = steps
        .windows(2)
        .filter(|pair| !pair[1].starts_with(&pair[0]))
        .count();
    assert!((1..=10).contains(&rewrites), "{rewrites} of 29 steps");
    for results in &steps {
        assert!(!super::super::ledger::is_pointer(results.last().unwrap()));
    }
}

#[test]
fn a_shortened_or_left_out_result_never_comes_back() {
    let steps = results_after_each_step(90, 300);
    let shown = |results: &[String], step: usize| {
        let (full, handle) = (format!("line {step}\n"), format!("#r{step:08}"));
        results.iter().find_map(|result| {
            if result.starts_with(&full) {
                Some(2)
            } else {
                result.contains(&handle).then_some(1)
            }
        })
    };
    for step in 0..steps.len() {
        let views: Vec<i32> = steps[step..]
            .iter()
            .map(|results| shown(results, step).unwrap_or(0))
            .collect();
        assert_eq!(views[0], 2, "the newest result is in full");
        assert!(views.windows(2).all(|pair| pair[1] <= pair[0]), "{views:?}");
    }
    assert!(
        steps.last().unwrap().len() < 90,
        "the oldest calls are left out"
    );
}

#[test]
fn a_batch_too_large_for_the_window_shows_the_results_that_fit() {
    let budget = ContextBudget::new(8192, 2048);
    let counter = TokenCounter::new("127.0.0.1", 9);
    let calls: Vec<ToolCall> = (0..8)
        .map(|file| ToolCall {
            id: format!("call{file}"),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        })
        .collect();
    let mut history = vec![
        record("latest", "user", "read all files", None, None, None),
        record(
            "calls",
            "assistant",
            "",
            None,
            Some(serde_json::to_string(&calls).unwrap()),
            None,
        ),
    ];
    for file in 0..8 {
        history.push(record(
            &format!("{file:08}-result"),
            "tool",
            &format!("line {file}\n").repeat(500),
            Some(&format!("call{file}")),
            None,
            Some("read_file"),
        ));
    }
    let shown = |history: &[MessageRecord]| -> Vec<bool> {
        let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
            system_prompt: "system",
            injected_memory: &InjectedMemory::new(),
            summaries: &[],
            branch_messages: history,
            budget: &budget,
            token_counter: &counter,
            tools_schema: None,
            session_id: "",
            project_root: None,
            explicit_memories: &[],
            model_input: &ModelInput::default(),
            earlier_plan: &HistoryPlan::default(),
        })
        .unwrap();
        assert!(assembled.accounting.fits_context);
        assembled
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| message.content.as_deref().unwrap().starts_with("line"))
            .collect()
    };

    let all = shown(&history);
    assert_eq!(all.len(), 8, "every call keeps a result");
    let full = all.iter().filter(|full| **full).count();
    assert!((1..8).contains(&full), "{all:?}");
    assert!(all[..full].iter().all(|full| *full), "the first ones stay");

    // A small batch is not touched.
    let few: Vec<ToolCall> = calls[..2].to_vec();
    history[1].tool_calls_json = Some(serde_json::to_string(&few).unwrap());
    history.truncate(4);
    assert_eq!(shown(&history), [true, true]);
}

/// The latest user message and `steps` calls with one result each.
fn request_history(steps: usize, lines: usize) -> Vec<MessageRecord> {
    let mut history = vec![record("latest", "user", "fix it", None, None, None)];
    for step in 0..steps {
        let id = format!("call{step}");
        let calls = serde_json::to_string(&vec![ToolCall {
            id: id.clone(),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        }])
        .unwrap();
        history.push(record(&id, "assistant", "", None, Some(calls), None));
        history.push(record(
            &format!("{step:08}-result"),
            "tool",
            &format!("line {step}\n").repeat(lines),
            Some(&id),
            None,
            Some("read_file"),
        ));
    }
    history
}

fn plan_step(
    history: &[MessageRecord],
    headroom: usize,
    earlier_plan: &HistoryPlan,
) -> AssembledContext {
    let mut budget = ContextBudget::new(8192, 2048);
    budget.total_context -= headroom;
    SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
        system_prompt: "system",
        injected_memory: &InjectedMemory::new(),
        summaries: &[],
        branch_messages: history,
        budget: &budget,
        token_counter: &TokenCounter::new("127.0.0.1", 9),
        tools_schema: None,
        session_id: "",
        project_root: None,
        explicit_memories: &[],
        model_input: &ModelInput::default(),
        earlier_plan,
    })
    .unwrap()
}

/// Text shown for each result, by its first line.
fn shown_in_full(assembled: &AssembledContext) -> Vec<String> {
    assembled
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .filter_map(|message| message.content.as_deref()?.lines().next())
        .filter(|line| line.starts_with("line "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn planning_again_with_less_room_never_brings_a_result_back() {
    for steps in 4..30 {
        let history = request_history(steps, 200);
        let first = plan_step(&history, 0, &HistoryPlan::default());
        let mut before = shown_in_full(&first);
        let (mut tokens, mut plan) = (first.total_tokens, first.plan);
        for headroom in [256, 512, 768, 1024, 0] {
            let again = plan_step(&history, headroom, &plan);
            let now = shown_in_full(&again);
            assert!(
                now.iter().all(|line| before.contains(line)),
                "{steps} steps, headroom {headroom}: {before:?} became {now:?}"
            );
            assert!(again.total_tokens <= tokens);
            (before, tokens, plan) = (now, again.total_tokens, again.plan);
        }
    }
}

#[test]
fn a_large_step_does_not_push_out_the_earlier_conversation() {
    let mut history = vec![
        record(
            "q",
            "user",
            &"earlier question ".repeat(300),
            None,
            None,
            None,
        ),
        record(
            "a",
            "assistant",
            &"earlier answer ".repeat(500),
            None,
            None,
            None,
        ),
    ];
    let calls: Vec<ToolCall> = (0..8)
        .map(|file| ToolCall {
            id: format!("call{file}"),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        })
        .collect();
    let calls = serde_json::to_string(&calls).unwrap();
    history.push(record("latest", "user", "read all", None, None, None));
    history.push(record("calls", "assistant", "", None, Some(calls), None));
    for file in 0..8 {
        history.push(record(
            &format!("{file:08}-result"),
            "tool",
            &format!("line {file}\n").repeat(300),
            Some(&format!("call{file}")),
            None,
            Some("read_file"),
        ));
    }
    let assembled = plan_step(&history, 0, &HistoryPlan::default());
    assert!(assembled.messages.iter().any(|message| message
        .content
        .as_deref()
        .is_some_and(|text| text.starts_with("earlier question"))));
    assert!(!shown_in_full(&assembled).is_empty());
}

#[test]
fn one_result_larger_than_the_window_keeps_the_calls_before_it() {
    let mut history = request_history(3, 20);
    let huge = history.last_mut().unwrap();
    huge.content = Some("huge\n".repeat(20_000));
    let assembled = plan_step(&history, 0, &HistoryPlan::default());
    assert_eq!(shown_in_full(&assembled), ["line 0", "line 1"]);
    let calls = assembled
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .count();
    assert_eq!(calls, 3, "the large one is a pointer");
}
