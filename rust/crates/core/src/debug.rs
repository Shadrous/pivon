//! Optional, bounded in-memory inference diagnostics.
//!
//! Diagnostics are deliberately separate from operational logging. They are
//! created only by an explicitly enabled chat stream and are never written to
//! disk automatically. The API owns the recorder instance; this module owns
//! the bounded snapshot and eviction rules.

use serde_json::Value;
use std::collections::{HashMap, VecDeque};

const MAX_SNAPSHOTS: usize = 8;
const MAX_RECORDS_PER_SNAPSHOT: usize = 256;
const MAX_BYTES_PER_SNAPSHOT: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;
const MAX_EVICTION_NOTICES: usize = MAX_SNAPSHOTS * 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugSnapshot {
    session_id: String,
    stream_id: u64,
    generation: u64,
    messages: Vec<Value>,
    active_thought: String,
    record_count: usize,
}

impl DebugSnapshot {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn stream_id(&self) -> u64 {
        self.stream_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn messages(&self) -> &[Value] {
        &self.messages
    }

    pub fn active_thought(&self) -> &str {
        &self.active_thought
    }

    fn new(session_id: impl Into<String>, stream_id: u64, generation: u64) -> Self {
        Self {
            session_id: session_id.into(),
            stream_id,
            generation,
            messages: Vec::new(),
            active_thought: String::new(),
            record_count: 0,
        }
    }

    fn estimated_bytes(&self) -> usize {
        serde_json::to_vec(&self.messages)
            .map(|bytes| bytes.len())
            .unwrap_or(usize::MAX)
            .saturating_add(self.active_thought.len())
            .saturating_add(self.session_id.len())
    }

    fn ensure_assistant(&mut self) -> &mut Value {
        let assistant_exists = self
            .messages
            .last()
            .and_then(Value::as_object)
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str)
            == Some("assistant");
        if !assistant_exists {
            self.messages
                .push(serde_json::json!({"role": "assistant", "content": ""}));
        }
        self.messages
            .last_mut()
            .expect("assistant message was inserted")
    }

    fn record<F>(&mut self, update: F)
    where
        F: FnOnce(&mut Self),
    {
        update(self);
        self.record_count = self.record_count.saturating_add(1);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugSnapshotLookup {
    Available(DebugSnapshot),
    Evicted { session_id: String, reason: String },
    Unavailable { session_id: String, reason: String },
}

#[derive(Debug, Default)]
pub struct DebugRecorder {
    snapshots: HashMap<u64, DebugSnapshot>,
    evicted_sessions: VecDeque<(String, String)>,
    next_generation: u64,
    total_bytes: usize,
    enabled: bool,
}

impl DebugRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn begin(&mut self, session_id: impl Into<String>, stream_id: u64) {
        if !self.enabled {
            return;
        }
        let session_id = session_id.into();
        self.evicted_sessions.retain(|(id, _)| id != &session_id);
        self.remove_stream(stream_id);

        self.next_generation = self.next_generation.saturating_add(1);
        let snapshot = DebugSnapshot::new(session_id, stream_id, self.next_generation);
        self.total_bytes = self.total_bytes.saturating_add(snapshot.estimated_bytes());
        self.snapshots.insert(stream_id, snapshot);
        self.enforce_capacity(None);
    }

    pub fn record_thought(&mut self, stream_id: u64, delta: &str) {
        self.with_snapshot(stream_id, |snapshot| {
            snapshot.record(|snapshot| {
                snapshot.active_thought.push_str(delta);
                let thought = snapshot.active_thought.clone();
                let assistant = snapshot.ensure_assistant();
                assistant["thought"] = Value::String(thought);
            });
        });
    }

    pub fn record_content(&mut self, stream_id: u64, delta: &str) {
        self.with_snapshot(stream_id, |snapshot| {
            snapshot.record(|snapshot| {
                let assistant = snapshot.ensure_assistant();
                let content = assistant
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                assistant["content"] = Value::String(format!("{content}{delta}"));
            });
        });
    }

    pub fn record_tool(
        &mut self,
        stream_id: u64,
        tool_call_id: &str,
        tool_name: &str,
        arguments: &Value,
        output: Option<&str>,
    ) {
        self.with_snapshot(stream_id, |snapshot| {
            snapshot.record(|snapshot| {
                let assistant = snapshot.ensure_assistant();
                if assistant.get("tools").and_then(Value::as_array).is_none() {
                    assistant["tools"] = Value::Array(Vec::new());
                }
                let tools = assistant
                    .get_mut("tools")
                    .and_then(Value::as_array_mut)
                    .expect("tools array was inserted");
                if let Some(existing) = tools.iter_mut().find(|tool| {
                    tool.get("tool_call_id").and_then(Value::as_str) == Some(tool_call_id)
                }) {
                    if let Some(output) = output {
                        existing["output"] = Value::String(output.to_string());
                    }
                } else {
                    tools.push(serde_json::json!({
                        "tool_call_id": tool_call_id,
                        "tool_name": tool_name,
                        "arguments": arguments,
                        "output": output,
                    }));
                }
            });
        });
    }

    pub fn snapshot_for_session(&self, session_id: &str) -> DebugSnapshotLookup {
        if let Some(snapshot) = self
            .snapshots
            .values()
            .filter(|snapshot| snapshot.session_id == session_id)
            .max_by_key(|snapshot| snapshot.generation)
        {
            return DebugSnapshotLookup::Available(snapshot.clone());
        }

        if let Some((_, reason)) = self
            .evicted_sessions
            .iter()
            .find(|(id, _)| id == session_id)
        {
            return DebugSnapshotLookup::Evicted {
                session_id: session_id.to_string(),
                reason: reason.clone(),
            };
        }

        DebugSnapshotLookup::Unavailable {
            session_id: session_id.to_string(),
            reason: "debug capture is disabled or no snapshot is retained".to_string(),
        }
    }

    pub fn clear_if_current(&mut self, snapshot: &DebugSnapshot) -> bool {
        let is_current = self
            .snapshots
            .get(&snapshot.stream_id)
            .is_some_and(|current| {
                current.session_id == snapshot.session_id
                    && current.generation == snapshot.generation
            });
        if is_current {
            self.remove_stream(snapshot.stream_id);
        }
        is_current
    }

    fn with_snapshot<F>(&mut self, stream_id: u64, update: F)
    where
        F: FnOnce(&mut DebugSnapshot),
    {
        if !self.enabled {
            return;
        }
        let Some(snapshot) = self.snapshots.get_mut(&stream_id) else {
            return;
        };
        if snapshot.record_count >= MAX_RECORDS_PER_SNAPSHOT {
            self.evict_stream(
                stream_id,
                "record limit exceeded before the next diagnostic record".to_string(),
            );
            return;
        }

        let old_bytes = snapshot.estimated_bytes();
        update(snapshot);
        let new_bytes = snapshot.estimated_bytes();
        self.total_bytes = self
            .total_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        if new_bytes > MAX_BYTES_PER_SNAPSHOT {
            self.evict_stream(stream_id, "snapshot byte limit exceeded".to_string());
            return;
        }
        self.enforce_capacity(Some(stream_id));
    }

    fn enforce_capacity(&mut self, protected_stream: Option<u64>) {
        while self.snapshots.len() > MAX_SNAPSHOTS || self.total_bytes > MAX_TOTAL_BYTES {
            let candidate = self
                .snapshots
                .values()
                .filter(|snapshot| Some(snapshot.stream_id) != protected_stream)
                .min_by_key(|snapshot| snapshot.generation)
                .map(|snapshot| snapshot.stream_id);
            let Some(stream_id) = candidate else {
                self.evict_stream_if_over_limit(protected_stream);
                break;
            };
            self.evict_stream(
                stream_id,
                "global diagnostic record or byte limit exceeded".to_string(),
            );
        }
    }

    fn evict_stream_if_over_limit(&mut self, stream_id: Option<u64>) {
        if let Some(stream_id) = stream_id {
            self.evict_stream(
                stream_id,
                "diagnostic snapshot exceeds the bounded recorder capacity".to_string(),
            );
        }
    }

    fn evict_stream(&mut self, stream_id: u64, reason: String) {
        if let Some(snapshot) = self.snapshots.remove(&stream_id) {
            self.total_bytes = self.total_bytes.saturating_sub(snapshot.estimated_bytes());
            self.evicted_sessions
                .retain(|(id, _)| id != &snapshot.session_id);
            self.evicted_sessions
                .push_back((snapshot.session_id, reason));
            // Eviction metadata must be bounded too. Older sessions degrade
            // to Unavailable once their notice leaves this recent-history ring.
            while self.evicted_sessions.len() > MAX_EVICTION_NOTICES {
                self.evicted_sessions.pop_front();
            }
        }
    }

    fn remove_stream(&mut self, stream_id: u64) {
        if let Some(snapshot) = self.snapshots.remove(&stream_id) {
            self.total_bytes = self.total_bytes.saturating_sub(snapshot.estimated_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_notices_are_bounded_across_distinct_sessions() {
        let mut recorder = DebugRecorder::new();
        recorder.set_enabled(true);
        for stream in 0..100 {
            recorder.begin(format!("session-{stream}"), stream);
            recorder.record_content(stream, "fixture");
        }
        assert!(
            recorder.evicted_sessions.len() <= MAX_SNAPSHOTS * 4,
            "unbounded eviction notices: {}",
            recorder.evicted_sessions.len()
        );
        assert!(matches!(
            recorder.snapshot_for_session("session-91"),
            DebugSnapshotLookup::Evicted { .. }
        ));
    }

    #[test]
    fn oversized_update_preserves_other_snapshots_byte_accounting() {
        let mut recorder = DebugRecorder::new();
        recorder.set_enabled(true);
        recorder.begin("a", 1);
        recorder.record_content(1, &"a".repeat(100_000));
        recorder.begin("b", 2);
        recorder.record_content(2, &"b".repeat(100_000));
        recorder.record_content(1, &"a".repeat(MAX_BYTES_PER_SNAPSHOT));
        let retained: usize = recorder
            .snapshots
            .values()
            .map(DebugSnapshot::estimated_bytes)
            .sum();
        assert!(retained > 100_000);
        assert_eq!(recorder.total_bytes, retained);
    }

    #[test]
    fn interleaved_sessions_are_selected_by_session_not_latest_stream() {
        let mut recorder = DebugRecorder::new();
        recorder.set_enabled(true);
        recorder.begin("session-a", 1);
        recorder.record_content(1, "A");
        recorder.begin("session-b", 2);
        recorder.record_content(2, "B");

        let DebugSnapshotLookup::Available(a) = recorder.snapshot_for_session("session-a") else {
            panic!("session A snapshot missing")
        };
        let DebugSnapshotLookup::Available(b) = recorder.snapshot_for_session("session-b") else {
            panic!("session B snapshot missing")
        };
        assert_eq!(a.messages()[0]["content"], "A");
        assert_eq!(b.messages()[0]["content"], "B");
    }

    #[test]
    fn oversized_snapshot_is_explicitly_evicted_and_new_session_can_capture() {
        let mut recorder = DebugRecorder::new();
        recorder.set_enabled(true);
        recorder.begin("session-a", 1);
        recorder.record_content(1, &"x".repeat(MAX_BYTES_PER_SNAPSHOT));
        assert!(matches!(
            recorder.snapshot_for_session("session-a"),
            DebugSnapshotLookup::Evicted { .. }
        ));

        recorder.begin("session-a", 2);
        recorder.record_content(2, "new");
        assert!(matches!(
            recorder.snapshot_for_session("session-a"),
            DebugSnapshotLookup::Available(_)
        ));
    }

    #[test]
    fn clear_only_retires_the_exported_generation() {
        let mut recorder = DebugRecorder::new();
        recorder.set_enabled(true);
        recorder.begin("session-a", 1);
        recorder.record_content(1, "old");
        let old = match recorder.snapshot_for_session("session-a") {
            DebugSnapshotLookup::Available(snapshot) => snapshot,
            _ => panic!("old snapshot missing"),
        };
        recorder.begin("session-a", 2);
        recorder.record_content(2, "new");
        assert!(recorder.clear_if_current(&old));
        assert!(matches!(
            recorder.snapshot_for_session("session-a"),
            DebugSnapshotLookup::Available(snapshot) if snapshot.stream_id() == 2
        ));
    }

    #[test]
    fn disabled_recorder_does_not_capture_or_extend_live_snapshots() {
        let mut recorder = DebugRecorder::new();
        recorder.begin("session-a", 1);
        recorder.record_content(1, "not captured");
        assert!(matches!(
            recorder.snapshot_for_session("session-a"),
            DebugSnapshotLookup::Unavailable { .. }
        ));

        recorder.set_enabled(true);
        recorder.begin("session-a", 2);
        recorder.record_content(2, "captured");
        recorder.set_enabled(false);
        recorder.record_content(2, " ignored");
        let DebugSnapshotLookup::Available(snapshot) = recorder.snapshot_for_session("session-a")
        else {
            panic!("enabled snapshot missing")
        };
        assert_eq!(snapshot.messages()[0]["content"], "captured");
    }

    #[test]
    fn same_name_tool_calls_keep_distinct_reverse_completion_records() {
        let mut recorder = DebugRecorder::new();
        recorder.set_enabled(true);
        recorder.begin("same-name-session", 1);
        let first = serde_json::json!({"path": "a.txt"});
        let second = serde_json::json!({"path": "b.txt"});

        recorder.record_tool(1, "call-a", "read_file", &first, None);
        recorder.record_tool(1, "call-b", "read_file", &second, None);
        recorder.record_tool(
            1,
            "call-b",
            "read_file",
            &serde_json::Value::Null,
            Some("b output"),
        );
        recorder.record_tool(
            1,
            "call-a",
            "read_file",
            &serde_json::Value::Null,
            Some("a output"),
        );

        let DebugSnapshotLookup::Available(snapshot) =
            recorder.snapshot_for_session("same-name-session")
        else {
            panic!("debug snapshot missing")
        };
        let tools = snapshot.messages()[0]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["tool_call_id"], "call-a");
        assert_eq!(tools[0]["arguments"]["path"], "a.txt");
        assert_eq!(tools[0]["output"], "a output");
        assert_eq!(tools[1]["tool_call_id"], "call-b");
        assert_eq!(tools[1]["arguments"]["path"], "b.txt");
        assert_eq!(tools[1]["output"], "b output");
    }
}
