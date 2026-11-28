//! Per-request tool routing.
//!
//! Every tool schema sent with a request costs prefill time and gives a small
//! model one more wrong option: with all 14 native tools offered, LFM3 runs
//! `shell_exec` to compute 17 × 23. The router picks the tool schemas for a
//! request from the latest user message, deterministically and without an
//! extra model call:
//!
//! - small talk and plain arithmetic get no tools at all;
//! - a core set (web search, local knowledge, memory, installed skills) is
//!   always offered otherwise;
//! - specialised groups (files, shell, scheduling, hardware, skill install)
//!   are added when the message or recent history points at them;
//! - tools the router does not know (MCP servers) are always offered.
//!
//! Exclusion is the risky direction, so inclusion cues are deliberately
//! broad and the no-tool rules deliberately narrow. The set is fixed for the
//! whole request, so follow-up turns after tool results see the same tools.

use crate::engine::{ChatMessage, MessageRole};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};

/// Tools offered for every request that is not small talk or arithmetic.
const CORE_TOOLS: &[&str] = &["search", "knowledge_search", "memory", "read_skills"];

struct ToolGroup {
    tools: &'static [&'static str],
    cues: &'static [&'static str],
    path_like: bool,
}

const GROUPS: &[ToolGroup] = &[
    ToolGroup {
        tools: &["read_file", "write_file", "list_dir", "ripgrep_search", "file_batch"],
        cues: &[
            "file",
            "folder",
            "directory",
            "document",
            "readme",
            "log",
            "grep",
            "code",
            "repo",
            "project",
            "source",
            "save as",
            "write to",
            "open ",
            "read ",
            "copy ",
            "move ",
            "rename ",
            "organize",
            "archive",
            "contents",
            "dosya",
            "klasör",
            "belge",
            "dizin",
            "kod",
        ],
        path_like: true,
    },
    ToolGroup {
        tools: &["shell_exec"],
        cues: &[
            "shell",
            "terminal",
            "command",
            "run ",
            "execute",
            "script",
            "install",
            "process",
            "kill ",
            "git ",
            "brew",
            "npm",
            "pip ",
            "cargo",
            "disk space",
            "uptime",
            "ping ",
            "çalıştır",
            "komut",
            "kur ",
            "yükle",
        ],
        path_like: false,
    },
    ToolGroup {
        tools: &[
            "schedule_task",
            "list_scheduled_tasks",
            "cancel_scheduled_task",
        ],
        cues: &[
            "remind",
            "schedule",
            "every ",
            "daily",
            "weekly",
            "monthly",
            "tomorrow",
            "tonight",
            "o'clock",
            "task",
            "cancel",
            "alarm",
            "timer",
            "later",
            "appointment",
            "at noon",
            "in the morning",
            "in the evening",
            "hatırlat",
            "planla",
            "görev",
            "iptal",
            "her gün",
            "yarın",
            "saat ",
            "randevu",
        ],
        path_like: false,
    },
    ToolGroup {
        tools: &["hardware_diagnostics"],
        cues: &[
            "gpu",
            "vram",
            "cpu",
            "ram",
            "hardware",
            "temperature",
            "fan",
            "battery",
            "disk",
            "performance",
            "slow",
            "system",
            "computer",
            "laptop",
            "memory usage",
            "utiliz",
            "donanım",
            "ekran kartı",
            "işlemci",
            "bellek",
            "sıcaklık",
            "bilgisayar",
        ],
        path_like: false,
    },
    ToolGroup {
        tools: &["find_skills", "install_skill"],
        cues: &[
            "skill",
            "plugin",
            "extension",
            "install",
            "yetenek",
            "eklenti",
        ],
        path_like: false,
    },
];

/// Every native tool the router knows how to place.
fn known_native_tool(name: &str) -> bool {
    CORE_TOOLS.contains(&name) || GROUPS.iter().any(|group| group.tools.contains(&name))
}

/// The routing decision for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRoute {
    /// Tool names to offer, or empty for a tool-free request.
    pub tools: BTreeSet<String>,
    pub reason: &'static str,
}

impl ToolRoute {
    /// The route class the usage journal records: no-tool routes by their
    /// reason, otherwise the first specialised group offered.
    pub fn class(&self) -> &'static str {
        match self.reason {
            "small talk" => return "small_talk",
            "arithmetic" => return "arithmetic",
            _ => {}
        }
        const CLASSES: &[(&str, &str)] = &[
            ("schedule_task", "reminders"),
            ("read_file", "files"),
            ("shell_exec", "shell"),
            ("hardware_diagnostics", "hardware"),
            ("find_skills", "skills"),
        ];
        CLASSES
            .iter()
            .find(|(tool, _)| self.tools.contains(*tool))
            .map(|(_, class)| *class)
            .unwrap_or("general")
    }

    pub fn allows(&self, name: &str) -> bool {
        self.tools.contains(name)
    }
}

/// Choose the tools to offer for this request.
pub fn route_tools(messages: &[ChatMessage], available: &[String]) -> ToolRoute {
    let latest_msg = messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User);
    let latest = latest_msg
        .and_then(|message| message.content.as_deref())
        .unwrap_or("");
    let has_attachments = latest_msg.is_some_and(|message| !message.media.attachments.is_empty());

    if !has_attachments && is_small_talk(latest) {
        return ToolRoute {
            tools: BTreeSet::new(),
            reason: "small talk",
        };
    }
    if !has_attachments && is_plain_arithmetic(latest) {
        return ToolRoute {
            tools: BTreeSet::new(),
            reason: "arithmetic",
        };
    }

    let lower = latest.to_lowercase();
    let path_like = mentions_path(latest);
    let recently_used = recently_used_tools(messages);
    let semantic_groups = semantic_matched_groups(latest);
    let has_result_handles = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("[#r") || c.contains("read_result(id="))
    });
    let mut tools = BTreeSet::new();
    for name in available {
        let offered = if name == "read_result" {
            has_result_handles || recently_used.contains("read_result")
        } else {
            !known_native_tool(name)
                || CORE_TOOLS.contains(&name.as_str())
                || recently_used.contains(name.as_str())
                || GROUPS.iter().enumerate().any(|(idx, group)| {
                    group.tools.contains(&name.as_str())
                        && ((group.path_like && path_like)
                            || group.cues.iter().any(|cue| lower.contains(cue))
                            || semantic_groups[idx])
                })
        };
        if offered {
            tools.insert(name.clone());
        }
    }
    ToolRoute {
        tools,
        reason: "intent cues",
    }
}

/// Short natural EN/TR prototype sentences for each entry in `GROUPS` (same order).
const GROUP_PROTOTYPES: &[&[&str]] = &[
    // 0: files
    &[
        "Read or edit a local file on my computer",
        "Search inside my project folder",
        "Bilgisayarımdaki bir dosyayı oku veya düzenle",
    ],
    // 1: shell
    &[
        "Run a terminal command",
        "Check free disk space on my computer",
        "Bilgisayarımda boş disk alanını kontrol et",
    ],
    // 2: reminders
    &[
        "Remind me later to do something",
        "Notify me in a few minutes",
        "Bana belirli bir zamanda haber ver veya uyar",
        "Cancel or list my scheduled reminders",
    ],
    // 3: hardware
    &[
        "Check my GPU, CPU, RAM, or battery status",
        "Bilgisayarımın donanım ve bellek durumunu kontrol et",
    ],
    // 4: skills
    &[
        "Find or install an assistant skill or plugin",
        "Bir eklenti veya yetenek bul ve kur",
    ],
];

const GENERAL_PROTOTYPES: &[&str] = &[
    "Explain a general knowledge topic or science question",
    "Search my personal notes or memory",
    "Help me write, plan, or translate something",
    "Genel bir konuyu açıkla veya notlarımda ara",
];

struct SemanticPrototypes {
    embedder_ptr: usize,
    groups: Vec<Vec<Vec<f32>>>,
    general: Vec<Vec<f32>>,
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn semantic_matched_groups(latest: &str) -> [bool; 5] {
    let mut matched = [false; 5];
    let trimmed = latest.trim();
    if trimmed.is_empty() {
        return matched;
    }
    let Some(embedder) = crate::minilm::active_router_embedder() else {
        return matched;
    };
    let Ok(query_vec) = embedder.embed_text_sync(trimmed) else {
        return matched;
    };

    static CACHE: OnceLock<Mutex<Option<SemanticPrototypes>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let embedder_ptr = Arc::as_ptr(&embedder) as usize;

    let Ok(mut guard) = cache.lock() else {
        return matched;
    };
    let needs_init = guard
        .as_ref()
        .is_none_or(|cached| cached.embedder_ptr != embedder_ptr);
    if needs_init {
        let mut groups = Vec::with_capacity(GROUP_PROTOTYPES.len());
        for protos in GROUP_PROTOTYPES {
            let Ok(vecs) = embedder.embed_texts_sync(protos) else {
                return matched;
            };
            groups.push(vecs);
        }
        let Ok(general) = embedder.embed_texts_sync(GENERAL_PROTOTYPES) else {
            return matched;
        };
        *guard = Some(SemanticPrototypes {
            embedder_ptr,
            groups,
            general,
        });
    }

    let Some(protos) = guard.as_ref() else {
        return matched;
    };

    let general_max = protos
        .general
        .iter()
        .map(|v| dot(&query_vec, v))
        .fold(f32::NEG_INFINITY, f32::max);

    let mut best_idx = None;
    let mut best_score = f32::NEG_INFINITY;
    for (idx, group_vecs) in protos.groups.iter().enumerate() {
        let score = group_vecs
            .iter()
            .map(|v| dot(&query_vec, v))
            .fold(f32::NEG_INFINITY, f32::max);
        if score > best_score {
            best_score = score;
            best_idx = Some(idx);
        }
    }

    // Require strong absolute similarity and clear margin above general-question anchor.
    if let Some(idx) = best_idx {
        if best_score >= 0.52 && best_score >= general_max + 0.10 {
            matched[idx] = true;
        }
    }
    matched
}

/// Tools called in the last few exchanges, so short follow-ups ("now cancel
/// it", "read the second one") keep the tools they refer to.
fn recently_used_tools(messages: &[ChatMessage]) -> BTreeSet<&str> {
    messages
        .iter()
        .rev()
        .take(12)
        .filter_map(|message| message.tool_calls.as_ref())
        .flatten()
        .map(|call| call.function.name.as_str())
        .collect()
}

fn mentions_path(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| "\"'`()[]<>,;:?!".contains(c));
        let has_separator = word.len() > 1
            && (word.starts_with('/')
                || word.starts_with("~/")
                || word.starts_with("./")
                || word.contains(":\\")
                || word.contains('\\'));
        let extension = word
            .rsplit_once('.')
            .filter(|(stem, _)| !stem.is_empty() && !stem.ends_with('.'))
            .map(|(_, ext)| ext.to_ascii_lowercase());
        let has_file_extension = extension.is_some_and(|ext| {
            [
                "txt", "md", "pdf", "csv", "json", "toml", "yaml", "yml", "log", "rs", "py", "js",
                "ts", "dart", "html", "docx", "xlsx", "sh", "ps1", "ini", "cfg", "conf",
            ]
            .contains(&ext.as_str())
        });
        has_separator || has_file_extension
    })
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('’', "'")
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// Greetings, thanks and "how are you", with nothing else in the message.
fn is_small_talk(text: &str) -> bool {
    const VOCABULARY: &[&str] = &[
        "hi",
        "hello",
        "hey",
        "heya",
        "yo",
        "hiya",
        "good",
        "morning",
        "afternoon",
        "evening",
        "night",
        "thanks",
        "thank",
        "you",
        "thx",
        "ty",
        "cheers",
        "how",
        "are",
        "is",
        "it",
        "going",
        "doing",
        "today",
        "there",
        "what's",
        "up",
        "sup",
        "nice",
        "to",
        "meet",
        "bye",
        "goodbye",
        "see",
        "ya",
        "later",
        "ok",
        "okay",
        "cool",
        "great",
        "awesome",
        "so",
        "much",
        "very",
        "and",
        "a",
        "lot",
        "claude",
        "pivon",
        "merhaba",
        "selam",
        "selamlar",
        "günaydın",
        "iyi",
        "akşamlar",
        "geceler",
        "günler",
        "teşekkürler",
        "teşekkür",
        "ederim",
        "sağol",
        "sağ",
        "ol",
        "nasılsın",
        "naber",
        "nasıl",
        "gidiyor",
        "hoşça",
        "kal",
        "görüşürüz",
        "tamam",
        "harika",
        "süper",
    ];
    let words = words(text);
    !words.is_empty()
        && words.len() <= 8
        && words.iter().all(|word| VOCABULARY.contains(&word.as_str()))
}

/// A calculation and nothing else, for example "What is 17 times 23?" or
/// "(4.5 + 3) * 2". Conversions and anything with units or names keep tools.
fn is_plain_arithmetic(text: &str) -> bool {
    const LEAD: &[&str] = &[
        "what",
        "what's",
        "whats",
        "is",
        "how",
        "much",
        "calculate",
        "compute",
        "solve",
        "evaluate",
        "equals",
        "equal",
        "please",
        "can",
        "you",
        "tell",
        "me",
        "kaç",
        "eder",
        "hesapla",
        "nedir",
        "ne",
        "yapar",
        "the",
        "result",
        "of",
        "answer",
        "to",
    ];
    const OPERATORS: &[&str] = &[
        "plus",
        "minus",
        "times",
        "multiplied",
        "by",
        "divided",
        "over",
        "squared",
        "cubed",
        "power",
        "percent",
        "mod",
        "modulo",
        "sqrt",
        "root",
        "square",
        "artı",
        "eksi",
        "çarpı",
        "bölü",
        "kere",
        "üzeri",
        "kare",
        "karekök",
        "yüzde",
    ];
    let lower = text.to_lowercase();
    let mut has_number = false;
    let mut has_operator = lower.contains(['+', '*', '×', '÷', '^', '%', '/']);
    for token in lower
        .replace(
            [
                '(', ')', '+', '*', '×', '÷', '^', '%', '/', '=', '?', '!', ',',
            ],
            " ",
        )
        .split_whitespace()
    {
        let token = token.trim_end_matches('.');
        if token.is_empty() {
            continue;
        }
        let numeric = token.trim_start_matches('-');
        if !numeric.is_empty()
            && numeric.chars().all(|c| c.is_ascii_digit() || c == '.')
            && numeric.chars().any(|c| c.is_ascii_digit())
        {
            has_number = true;
            continue;
        }
        if token == "-" || token == "x" {
            has_operator = true;
            continue;
        }
        if OPERATORS.contains(&token) {
            has_operator = true;
            continue;
        }
        if LEAD.contains(&token) {
            continue;
        }
        return false;
    }
    has_number && has_operator
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{FunctionCall, ToolCall};

    fn all_tools() -> Vec<String> {
        [
            "search",
            "knowledge_search",
            "memory",
            "read_skills",
            "find_skills",
            "install_skill",
            "read_file",
            "write_file",
            "ripgrep_search",
            "shell_exec",
            "schedule_task",
            "list_scheduled_tasks",
            "cancel_scheduled_task",
            "hardware_diagnostics",
            "mcp_github_create_issue",
        ]
        .map(str::to_string)
        .to_vec()
    }

    fn route(prompt: &str) -> ToolRoute {
        route_tools(&[ChatMessage::user(prompt)], &all_tools())
    }

    #[test]
    fn small_talk_and_arithmetic_get_no_tools() {
        for prompt in [
            "Hi! How are you today?",
            "thanks a lot",
            "Merhaba, nasılsın?",
            "What is 17 times 23?",
            "(4.5 + 3) * 2",
            "calculate 12 / 4",
            "what's 2^10",
            "17 x 23",
            "144 bölü 12 kaç eder?",
        ] {
            let route = route(prompt);
            assert!(route.tools.is_empty(), "{prompt}: {route:?}");
        }
    }

    #[test]
    fn requests_that_may_need_tools_keep_them() {
        for prompt in [
            "Hi, what's the weather in Paris?",
            "What is 17 times the population of Lisbon?",
            "Convert 100 USD to EUR",
            "How much is 3 bitcoin?",
            "Remind me in 2 hours",
            "What is 5 km in miles?",
        ] {
            let route = route(prompt);
            assert!(route.allows("search"), "{prompt}: {route:?}");
        }
    }

    #[test]
    fn core_set_without_cues_and_unknown_tools_always_offered() {
        let route = route("Explain in two sentences what photosynthesis is.");
        let names: Vec<_> = route.tools.iter().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "knowledge_search",
                "mcp_github_create_issue",
                "memory",
                "read_skills",
                "search"
            ]
        );
    }

    #[test]
    fn cues_add_their_groups() {
        let cases = [
            (
                "Read the file /Users/me/notes/todo.txt and tell me the first item.",
                "read_file",
            ),
            ("What does notes.md say?", "read_file"),
            (
                "Remind me every day at 9 in the morning to drink water.",
                "schedule_task",
            ),
            ("Cancel my dentist reminder.", "cancel_scheduled_task"),
            ("Which scheduled tasks do I have?", "list_scheduled_tasks"),
            (
                "How much GPU memory is free right now?",
                "hardware_diagnostics",
            ),
            ("Run git status in my project", "shell_exec"),
            ("Find a skill for PDF editing", "find_skills"),
            ("Yarın saat 10'da hatırlat", "schedule_task"),
        ];
        for (prompt, tool) in cases {
            assert!(route(prompt).allows(tool), "{prompt} should offer {tool}");
        }
        let weather = route("What's the weather like in Paris today?");
        assert!(!weather.allows("shell_exec") && !weather.allows("read_file"));
    }

    #[test]
    fn recent_tool_use_carries_into_short_follow_ups() {
        let mut messages = vec![ChatMessage::user("list my files")];
        messages.push(ChatMessage {
            role: MessageRole::Assistant,
            content: Some(String::new()),
            name: None,
            tool_call_id: None,
            tool_calls: Some(vec![ToolCall {
                id: "call_1".to_string(),
                call_type: "function".to_string(),
                function: FunctionCall {
                    name: "shell_exec".to_string(),
                    arguments: "{}".to_string(),
                },
            }]),
            reasoning_content: None,
            media: Default::default(),
        });
        messages.push(ChatMessage::assistant("Here they are."));
        messages.push(ChatMessage::user("now the second one"));
        assert!(route_tools(&messages, &all_tools()).allows("shell_exec"));
    }

    #[test]
    fn paths_are_recognised_without_false_positives() {
        assert!(mentions_path("open C:\\Users\\me\\a.txt"));
        assert!(mentions_path("look at ~/notes"));
        assert!(mentions_path("summarise report.pdf please"));
        assert!(!mentions_path("version 2.5 is out. Great."));
        assert!(!mentions_path("and/or"));
    }
}
