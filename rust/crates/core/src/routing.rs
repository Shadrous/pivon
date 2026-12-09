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
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

/// External MCP tools are always all offered when at most this many exist.
const MCP_ROUTING_THRESHOLD: usize = 4;

/// Lightweight descriptor of an external (MCP) tool for thresholded routing.
#[derive(Debug, Clone)]
pub struct ExternalToolDescriptor {
    pub name: String,
    pub description: String,
}

/// Tools offered for every request that is not small talk or arithmetic.
///
/// `read_skills` lives in the skills group rather than core: keeping it out of
/// every non-skill turn trims ~150 prompt tokens and prevents small models from
/// repeatedly calling `read_skills` during local-notes lookups.
const CORE_TOOLS: &[&str] = &["search", "knowledge_search", "memory"];

/// Whether `name` is part of the default core tool set offered on general turns.
pub fn is_core_tool(name: &str) -> bool {
    CORE_TOOLS.contains(&name)
}

struct ToolGroup {
    tools: &'static [&'static str],
    cues: &'static [&'static str],
    path_like: bool,
}

const GROUPS: &[ToolGroup] = &[
    ToolGroup {
        tools: &[
            "read_file",
            "write_file",
            "list_dir",
            "ripgrep_search",
            "file_batch",
        ],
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
        tools: &["read_skills", "find_skills", "install_skill"],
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
    ToolGroup {
        tools: &["compute"],
        cues: &[
            "calculate",
            "compute",
            "sum",
            "total",
            "average",
            "percent",
            "%",
            "tax",
            "vat",
            "kdv",
            "tco",
            "csv",
            "table",
            "invoice",
            "fatura",
            "hesapla",
            "toplam",
            "ortalama",
            "yüzde",
            "weekday",
            "business day",
            "timezone",
            "next monday",
            "next tuesday",
            "next wednesday",
            "next thursday",
            "next friday",
            "next saturday",
            "next sunday",
            "coming friday",
            "iş günü",
            "hangi gün",
            "saat dilimi",
            "pazartesi",
            "salı",
            "çarşamba",
            "perşembe",
            "cuma",
            "cumartesi",
            "pazar",
            "tarih",
        ],
        path_like: false,
    },
];

/// Every native tool the router knows how to place.
pub fn is_known_native_tool(name: &str) -> bool {
    CORE_TOOLS.contains(&name)
        || matches!(name, "read_result" | "recall_history")
        || GROUPS.iter().any(|group| group.tools.contains(&name))
}

/// The routing decision for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRoute {
    /// Tool names to offer, or empty for a tool-free request.
    pub tools: BTreeSet<String>,
    /// Chronological append-only ordering of `tools` for KV prefix stability.
    pub ordered_tools: Vec<String>,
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
            ("compute", "compute"),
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
    route_tools_with_external(messages, available, &[])
}

/// Choose the tools to offer for this request, applying thresholded MiniLM
/// semantic + lexical MCP group routing when more than 4 external tools exist.
pub fn route_tools_with_external(
    messages: &[ChatMessage],
    available: &[String],
    external: &[ExternalToolDescriptor],
) -> ToolRoute {
    let latest_msg = messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User);
    let latest = latest_msg
        .and_then(|message| message.content.as_deref())
        .unwrap_or("");
    let has_attachments = latest_msg.is_some_and(|message| !message.media.attachments.is_empty());

    let user_texts: Vec<&str> = messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::User
                && message.name.as_deref() != Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
        })
        .filter_map(|message| message.content.as_deref())
        .collect();
    let is_first_turn = user_texts.len() <= 1;

    if is_first_turn && !has_attachments && is_small_talk(latest) {
        return ToolRoute {
            tools: BTreeSet::new(),
            ordered_tools: Vec::new(),
            reason: "small talk",
        };
    }
    if is_first_turn && !has_attachments && is_plain_arithmetic(latest) {
        if available.iter().any(|name| name == "compute") {
            let mut tools = BTreeSet::new();
            tools.insert("compute".to_string());
            return ToolRoute {
                tools,
                ordered_tools: vec!["compute".to_string()],
                reason: "arithmetic",
            };
        }
        return ToolRoute {
            tools: BTreeSet::new(),
            ordered_tools: Vec::new(),
            reason: "arithmetic",
        };
    }

    // Union group matches across user turns in this conversation so warm
    // follow-ups do not drop previously offered tool schemas and invalidate
    // token 0 of the engine's KV prefix cache. Record the chronological order
    // in which groups enter so new turn-2 groups append at the tail.
    let mut matched_groups = [false; 6];
    let mut group_order = Vec::with_capacity(GROUPS.len());
    for text in &user_texts {
        let lower = text.to_lowercase();
        let path_like = mentions_path(text);
        let semantic_groups = semantic_matched_groups(text);
        for (idx, group) in GROUPS.iter().enumerate() {
            if !matched_groups[idx]
                && ((group.path_like && path_like)
                    || group.cues.iter().any(|cue| lower.contains(cue))
                    || semantic_groups[idx])
            {
                matched_groups[idx] = true;
                group_order.push(idx);
            }
        }
    }
    let recently_used = recently_used_tools(messages);
    let has_result_handles = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("[#r") || c.contains("read_result(id="))
    });
    let has_compaction_summary = messages.iter().any(|m| {
        m.role == MessageRole::System
            && m.content
                .as_deref()
                .is_some_and(|c| c.contains("<conversation_summary>"))
    });
    let has_history_cues = user_texts.iter().any(|text| {
        let lower = text.to_lowercase();
        const HISTORY_CUES: &[&str] = &[
            "earlier",
            "previously",
            "before",
            "history",
            "mentioned",
            "what did i say",
            "what was the",
            "remind me what",
            "daha önce",
            "önceki",
            "ne demiştim",
            "bahset",
            "geçmiş",
            "hatırla",
        ];
        HISTORY_CUES.iter().any(|cue| lower.contains(cue))
    });

    let available_set: HashSet<&str> = available.iter().map(String::as_str).collect();
    let mut tools = BTreeSet::new();
    let mut ordered_tools = Vec::new();
    let mut push_tool = |name: &str| {
        if available_set.contains(name) && tools.insert(name.to_string()) {
            ordered_tools.push(name.to_string());
        }
    };

    for &name in CORE_TOOLS {
        push_tool(name);
    }
    for idx in group_order {
        for &name in GROUPS[idx].tools {
            push_tool(name);
        }
    }
    if has_result_handles || recently_used.contains("read_result") {
        push_tool("read_result");
    }
    if has_compaction_summary || has_history_cues || recently_used.contains("recall_history") {
        push_tool("recall_history");
    }
    for &name in &recently_used {
        if is_known_native_tool(name) {
            push_tool(name);
        }
    }
    let attachment_exts = collect_attachment_extensions(messages);
    let ordered_external = route_external_tools(
        &user_texts,
        &attachment_exts,
        &recently_used,
        available,
        external,
    );
    for name in ordered_external {
        push_tool(&name);
    }

    ToolRoute {
        tools,
        ordered_tools,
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
    // 5: compute
    &[
        "Calculate an arithmetic expression, percentage, or tax total",
        "Filter or sum rows in a CSV or JSON table",
        "Find the exact date of a weekday, business day offset, or timezone conversion",
        "Fatura veya CSV tablosunu hesapla, KDV veya tarih gününü bul",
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

fn semantic_matched_groups(latest: &str) -> [bool; 6] {
    let mut matched = [false; 6];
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

struct ExternalGroup<'a> {
    key: String,
    tools: Vec<&'a ExternalToolDescriptor>,
    extensions: Vec<String>,
    name_tokens: Vec<String>,
    summary: String,
}

struct ExternalSemanticCache {
    embedder_ptr: usize,
    signature_hash: u64,
    group_vectors: Vec<(String, Vec<Vec<f32>>)>,
    general: Vec<Vec<f32>>,
}

fn external_group_key(name: &str) -> String {
    if let Some((prefix, _)) = name.split_once("__") {
        if !prefix.is_empty() {
            return prefix.to_string();
        }
    }
    if let Some(rest) = name.strip_prefix("mcp_") {
        if let Some((server, _)) = rest.split_once('_') {
            if !server.is_empty() {
                return server.to_string();
            }
        }
    }
    name.to_string()
}

fn collect_attachment_extensions(messages: &[ChatMessage]) -> Vec<String> {
    let mut exts = Vec::new();
    for message in messages {
        if message.role != MessageRole::User {
            continue;
        }
        for attachment in &message.media.attachments {
            if let Some((_, ext)) = attachment.name.rsplit_once('.') {
                let dotted = format!(".{}", ext.to_ascii_lowercase());
                if !exts.contains(&dotted) {
                    exts.push(dotted);
                }
            }
        }
    }
    exts
}

fn extract_extensions_from_text(text: &str) -> Vec<String> {
    const KNOWN_EXTS: &[&str] = &[
        ".xlsx", ".xls", ".docx", ".doc", ".pdf", ".pptx", ".ppt", ".csv", ".tsv", ".json",
        ".yaml", ".yml", ".toml", ".md", ".txt", ".sql", ".db", ".sqlite",
    ];
    let lower = text.to_ascii_lowercase();
    KNOWN_EXTS
        .iter()
        .filter(|ext| lower.contains(**ext))
        .map(|ext| (*ext).to_string())
        .collect()
}

fn fnv1a_64(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn build_external_groups(external: &[ExternalToolDescriptor]) -> Vec<ExternalGroup<'_>> {
    let mut grouped: BTreeMap<String, Vec<&ExternalToolDescriptor>> = BTreeMap::new();
    for desc in external {
        grouped
            .entry(external_group_key(&desc.name))
            .or_default()
            .push(desc);
    }
    grouped
        .into_iter()
        .map(|(key, mut tools)| {
            tools.sort_by(|a, b| a.name.cmp(&b.name));
            let mut extensions = Vec::new();
            let mut name_tokens = Vec::new();
            let mut summary_parts = Vec::new();
            for tool in &tools {
                for tok in tool.name.split(['_', '-']) {
                    let lower = tok.to_ascii_lowercase();
                    if lower.len() >= 4
                        && !matches!(lower.as_str(), "tool" | "mcp" | "read" | "list" | "get" | "create")
                        && !name_tokens.contains(&lower)
                    {
                        name_tokens.push(lower);
                    }
                }
                for ext in extract_extensions_from_text(&tool.description) {
                    if !extensions.contains(&ext) {
                        extensions.push(ext);
                    }
                }
                let brief: String = tool.description.chars().take(160).collect();
                summary_parts.push(format!("{}: {}", tool.name, brief));
            }
            let summary: String = format!("{key}: {}", summary_parts.join("; "))
                .chars()
                .take(800)
                .collect();
            ExternalGroup {
                key,
                tools,
                extensions,
                name_tokens,
                summary,
            }
        })
        .collect()
}

fn route_external_tools(
    user_texts: &[&str],
    attachment_exts: &[String],
    recently_used: &BTreeSet<&str>,
    available: &[String],
    external: &[ExternalToolDescriptor],
) -> Vec<String> {
    let mut all_external: Vec<String> = available
        .iter()
        .filter(|name| !is_known_native_tool(name))
        .cloned()
        .collect();
    all_external.sort_unstable();

    if external.len() <= MCP_ROUTING_THRESHOLD {
        return all_external;
    }
    let Some(embedder) = crate::minilm::active_router_embedder() else {
        return all_external;
    };

    let available_set: HashSet<&str> = available.iter().map(String::as_str).collect();
    let groups = build_external_groups(external);
    let semantic_matches = semantic_external_group_matches(&embedder, &groups, user_texts);
    select_external_groups(&groups, user_texts, attachment_exts, recently_used, &available_set, &semantic_matches)
}

fn select_external_groups(
    groups: &[ExternalGroup<'_>],
    user_texts: &[&str],
    attachment_exts: &[String],
    recently_used: &BTreeSet<&str>,
    available_set: &HashSet<&str>,
    semantic_matches_per_turn: &[Vec<bool>],
) -> Vec<String> {
    let mut matched = vec![false; groups.len()];
    let mut ordered_groups = Vec::new();

    for (turn_idx, text) in user_texts.iter().enumerate() {
        let lower = text.to_lowercase();
        let turn_semantic = semantic_matches_per_turn.get(turn_idx);
        for (idx, group) in groups.iter().enumerate() {
            if matched[idx] {
                continue;
            }
            let recent_hit = group
                .tools
                .iter()
                .any(|tool| recently_used.contains(tool.name.as_str()));
            let key_hit = group.key.len() >= 3 && lower.contains(&group.key.to_lowercase());
            let token_hit = group
                .name_tokens
                .iter()
                .any(|token| lower.contains(token.as_str()));
            let ext_hit = group.extensions.iter().any(|ext| {
                lower.contains(ext.as_str()) || attachment_exts.iter().any(|att| att == ext)
            });
            let semantic_hit = turn_semantic
                .and_then(|flags| flags.get(idx))
                .copied()
                .unwrap_or(false);
            if recent_hit || key_hit || token_hit || ext_hit || semantic_hit {
                matched[idx] = true;
                ordered_groups.push(idx);
            }
        }
    }

    let mut selected = Vec::new();
    for idx in ordered_groups {
        for tool in &groups[idx].tools {
            if available_set.contains(tool.name.as_str()) {
                selected.push(tool.name.clone());
            }
        }
    }
    selected
}

fn semantic_external_group_matches(
    embedder: &Arc<pivon_memory::OnnxMiniLmEmbedder>,
    groups: &[ExternalGroup<'_>],
    user_texts: &[&str],
) -> Vec<Vec<bool>> {
    let mut result = vec![vec![false; groups.len()]; user_texts.len()];
    if groups.is_empty() || user_texts.is_empty() {
        return result;
    }

    let sig_parts: Vec<&str> = groups
        .iter()
        .flat_map(|g| [g.key.as_str(), g.summary.as_str()])
        .collect();
    let signature_hash = fnv1a_64(&sig_parts);
    let embedder_ptr = Arc::as_ptr(embedder) as usize;

    static CACHE: OnceLock<Mutex<Option<ExternalSemanticCache>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return result;
    };
    let needs_init = guard.as_ref().is_none_or(|c| {
        c.embedder_ptr != embedder_ptr || c.signature_hash != signature_hash
    });
    if needs_init {
        let mut group_vectors = Vec::with_capacity(groups.len());
        for group in groups {
            let mut texts: Vec<&str> = Vec::with_capacity(1 + group.tools.len());
            texts.push(group.summary.as_str());
            for tool in &group.tools {
                texts.push(tool.description.as_str());
            }
            let Ok(vecs) = embedder.embed_texts_sync(&texts) else {
                return result;
            };
            group_vectors.push((group.key.clone(), vecs));
        }
        let Ok(general) = embedder.embed_texts_sync(GENERAL_PROTOTYPES) else {
            return result;
        };
        *guard = Some(ExternalSemanticCache {
            embedder_ptr,
            signature_hash,
            group_vectors,
            general,
        });
    }
    let Some(cached) = guard.as_ref() else {
        return result;
    };

    for (turn_idx, text) in user_texts.iter().enumerate() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(query_vec) = embedder.embed_text_sync(trimmed) else {
            continue;
        };
        let general_max = cached
            .general
            .iter()
            .map(|v| dot(&query_vec, v))
            .fold(f32::NEG_INFINITY, f32::max);
        for (idx, (_, vecs)) in cached.group_vectors.iter().enumerate() {
            let score = vecs
                .iter()
                .map(|v| dot(&query_vec, v))
                .fold(f32::NEG_INFINITY, f32::max);
            if score >= 0.35 && score >= general_max - 0.02 {
                result[turn_idx][idx] = true;
            }
        }
    }
    result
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
            "recall_history",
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
                "search"
            ]
        );
    }

    #[test]
    fn multi_turn_retains_earlier_tool_groups_for_kv_cache_stability() {
        let system = ChatMessage::system("You are a helpful assistant.");
        let user1 = ChatMessage::user("Save a note to notes/brief.md with heading Weekly Sync.");
        let turn1 = vec![system.clone(), user1.clone()];
        let route1 = route_tools(&turn1, &all_tools());

        let asst_tool_call = ChatMessage {
            role: MessageRole::Assistant,
            content: Some(String::new()),
            name: None,
            tool_call_id: None,
            tool_calls: Some(vec![ToolCall {
                id: "call_write_1".to_string(),
                call_type: "function".to_string(),
                function: FunctionCall {
                    name: "write_file".to_string(),
                    arguments: r#"{"path":"notes/brief.md"}"#.to_string(),
                },
            }]),
            reasoning_content: None,
            media: Default::default(),
        };
        let tool_result = ChatMessage::tool("Saved.", "call_write_1", "write_file");
        let turn2 = vec![
            system,
            user1,
            asst_tool_call,
            tool_result,
            ChatMessage::assistant("Saved the note."),
            ChatMessage::user("Now add a bullet about KV cache metrics."),
        ];
        assert_eq!(turn2.len(), 6);
        let route2 = route_tools(&turn2, &all_tools());
        assert_eq!(
            route1.tools, route2.tools,
            "warm follow-up should retain turn-1 tool groups without injecting recall_history at 6 messages"
        );
        assert!(!route2.allows("recall_history"));
    }

    #[test]
    fn recall_history_gating_ignores_message_count() {
        let system_summary =
            ChatMessage::system("<conversation_summary>summary</conversation_summary>");
        assert!(route_tools(
            &[system_summary, ChatMessage::user("Continue please.")],
            &all_tools()
        )
        .allows("recall_history"));

        assert!(route("What did I say earlier about the build?").allows("recall_history"));

        let used_recall = vec![
            ChatMessage::user("hello"),
            ChatMessage {
                role: MessageRole::Assistant,
                content: Some(String::new()),
                name: None,
                tool_call_id: None,
                tool_calls: Some(vec![ToolCall {
                    id: "call_recall_1".to_string(),
                    call_type: "function".to_string(),
                    function: FunctionCall {
                        name: "recall_history".to_string(),
                        arguments: "{}".to_string(),
                    },
                }]),
                reasoning_content: None,
                media: Default::default(),
            },
            ChatMessage::tool("[]", "call_recall_1", "recall_history"),
            ChatMessage::assistant("Nothing found."),
            ChatMessage::user("thanks"),
        ];
        assert!(route_tools(&used_recall, &all_tools()).allows("recall_history"));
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

    #[test]
    fn append_only_order_appends_new_turn_groups_without_resorting_prefix() {
        let mut messages = vec![ChatMessage::user("What is the capital of France?")];
        let route1 = route_tools(&messages, &all_tools());
        let first_len = route1.ordered_tools.len();
        // Turn 2 adds the `files` group (`file_batch`, `list_dir`, `read_file`, etc.)
        // which alphabetically would sort BEFORE `knowledge_search` / `memory` / `search`.
        // Append-only ordering must keep Turn 1's exact prefix intact and append new tools at the tail.
        messages.push(ChatMessage::assistant("Paris."));
        messages.push(ChatMessage::user("Now read notes/todo.txt please."));
        let route2 = route_tools(&messages, &all_tools());
        assert!(route2.ordered_tools.len() > first_len);
        // External tools sit after CORE_TOOLS; wait — on Turn 1 external tools were at the tail,
        // and on Turn 2 newly added native groups should still keep CORE_TOOLS at the front,
        // and when a third group (`shell`) enters on Turn 3, Turn 2's native prefix stays fixed!
        assert_eq!(
            &route2.ordered_tools[..CORE_TOOLS.len()],
            &route1.ordered_tools[..CORE_TOOLS.len()]
        );
        messages.push(ChatMessage::assistant("Read it."));
        messages.push(ChatMessage::user("Run git status in my project."));
        let route3 = route_tools(&messages, &all_tools());
        // `shell_exec` must append after Turn 2's native tools, not sort before `write_file`.
        let shell_pos = route3
            .ordered_tools
            .iter()
            .position(|t| t == "shell_exec")
            .unwrap();
        let write_pos = route3
            .ordered_tools
            .iter()
            .position(|t| t == "write_file")
            .unwrap();
        assert!(shell_pos > write_pos, "{:?}", route3.ordered_tools);
    }

    #[test]
    fn external_routing_includes_all_when_at_or_below_threshold_or_without_minilm() {
        let mut available = all_tools();
        let mut external = Vec::new();
        for (name, desc) in [
            ("mcp_office_read_xlsx", "Read Excel .xlsx workbooks"),
            ("mcp_office_write_docx", "Create Word .docx documents"),
            ("mcp_github_list_issues", "List GitHub issues"),
            ("mcp_calendar_list", "List calendar events"),
        ] {
            available.push(name.to_string());
            external.push(ExternalToolDescriptor {
                name: name.to_string(),
                description: desc.to_string(),
            });
        }
        // <= 4 external tools: always offered.
        let route_small =
            route_tools_with_external(&[ChatMessage::user("hello world")], &available, &external);
        for item in &external {
            assert!(route_small.allows(&item.name), "missing {}", item.name);
        }

        // > 4 external tools without active MiniLM in test: safe fallback still offers all.
        available.push("mcp_slack_send".to_string());
        external.push(ExternalToolDescriptor {
            name: "mcp_slack_send".to_string(),
            description: "Send a Slack message".to_string(),
        });
        let route_no_embedder =
            route_tools_with_external(&[ChatMessage::user("hello world")], &available, &external);
        assert!(route_no_embedder.allows("mcp_slack_send"));
    }

    #[test]
    fn external_group_selection_matches_lexical_extensions_and_preserves_append_order() {
        let external = vec![
            ExternalToolDescriptor {
                name: "mcp_office_read_xlsx".to_string(),
                description: "Read Excel .xlsx spreadsheets".to_string(),
            },
            ExternalToolDescriptor {
                name: "mcp_office_write_docx".to_string(),
                description: "Write Word .docx documents".to_string(),
            },
            ExternalToolDescriptor {
                name: "mcp_github_list_issues".to_string(),
                description: "List GitHub repository issues".to_string(),
            },
            ExternalToolDescriptor {
                name: "mcp_github_create_pr".to_string(),
                description: "Create a GitHub pull request".to_string(),
            },
            ExternalToolDescriptor {
                name: "mcp_slack_post_message".to_string(),
                description: "Post a message to a Slack channel".to_string(),
            },
        ];
        let groups = build_external_groups(&external);
        let available_set: HashSet<&str> = external.iter().map(|d| d.name.as_str()).collect();
        let empty_recent = BTreeSet::new();

        // Turn 1 mentions `.xlsx` -> only `office` group enters.
        let turn1 = ["Summarize budget.xlsx please"];
        let sel1 = select_external_groups(
            &groups,
            &turn1,
            &[],
            &empty_recent,
            &available_set,
            &[],
        );
        assert_eq!(
            sel1,
            vec!["mcp_office_read_xlsx", "mcp_office_write_docx"]
        );

        // Turn 2 mentions `github` -> `github` group appends AFTER `office` (not alphabetical!).
        let turn2 = ["Summarize budget.xlsx please", "Also check github issues"];
        let sel2 = select_external_groups(
            &groups,
            &turn2,
            &[],
            &empty_recent,
            &available_set,
            &[],
        );
        assert_eq!(
            sel2,
            vec![
                "mcp_office_read_xlsx",
                "mcp_office_write_docx",
                "mcp_github_create_pr",
                "mcp_github_list_issues",
            ]
        );

        // Attachment extension triggers matching group even when text doesn't name it.
        let sel_att = select_external_groups(
            &groups,
            &["Summarize this attachment"],
            &[".docx".to_string()],
            &empty_recent,
            &available_set,
            &[],
        );
        assert_eq!(
            sel_att,
            vec!["mcp_office_read_xlsx", "mcp_office_write_docx"]
        );
    }

    #[test]
    fn compute_is_routed_for_arithmetic_tables_and_dates_when_available() {
        let mut with_compute = all_tools();
        with_compute.push("compute".to_string());

        let arith = route_tools(&[ChatMessage::user("What is 17 times 23?")], &with_compute);
        assert_eq!(arith.ordered_tools, vec!["compute"]);
        assert_eq!(arith.reason, "arithmetic");

        let kdv = route_tools(
            &[ChatMessage::user("Reconcile paid invoices in invoices.csv with 20% KDV.")],
            &with_compute,
        );
        assert!(kdv.allows("compute"));

        let friday = route_tools(
            &[ChatMessage::user("Gelecek Cuma hangi tarih oluyor?")],
            &with_compute,
        );
        assert!(friday.allows("compute"));

        let general = route_tools(
            &[ChatMessage::user("Explain how photosynthesis works.")],
            &with_compute,
        );
        assert!(!general.allows("compute"));
    }
}
