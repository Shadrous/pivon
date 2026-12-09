//! Output correction for claimed actions that did not happen.
//!
//! Small models often answer "I've saved that to your memory" after every
//! memory call failed, or after making no call at all. The user then trusts a
//! change that never happened. This check compares completed-action claims in
//! the final answer with the tool outcomes of the same request and appends a
//! visible correction when nothing backs the claim. It never removes model
//! text, and it stays silent when a matching call succeeded.

use serde_json::Value;

/// One tool invocation's outcome within a single request.
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub name: String,
    pub arguments: Value,
    pub success: bool,
    pub is_mutating: bool,
}

struct ClaimRule {
    /// Whether an invocation performs the claimed kind of action.
    performs: fn(&str, &Value) -> bool,
    english: &'static [&'static str],
    turkish: &'static [&'static str],
    correction_en: &'static str,
    correction_tr: &'static str,
}

fn memory_write(name: &str, args: &Value) -> bool {
    name == "memory"
        && matches!(
            args.get("action").and_then(Value::as_str),
            Some("remember" | "update")
        )
}

fn memory_forget(name: &str, args: &Value) -> bool {
    name == "memory" && args.get("action").and_then(Value::as_str) == Some("forget")
}

fn schedule(name: &str, _: &Value) -> bool {
    name == "schedule_task"
}

fn cancel(name: &str, _: &Value) -> bool {
    name == "cancel_scheduled_task"
}

fn file_write(name: &str, _: &Value) -> bool {
    matches!(name, "write_file" | "file_batch")
}

fn shell_exec(name: &str, _: &Value) -> bool {
    name == "shell_exec"
}

const RULES: &[ClaimRule] = &[
    ClaimRule {
        performs: memory_write,
        english: &[
            "i've saved",
            "i have saved",
            "has been saved",
            "have been saved",
            "saved to your memory",
            "saved in your memory",
            "saved it to memory",
            "i've remembered",
            "i have remembered",
            "i'll remember",
            "i will remember",
            "i've noted",
            "i have noted",
            "has been noted",
            "i've stored",
            "i have stored",
            "has been stored",
            "added to your memory",
            "added to memory",
            "i've updated your memory",
            "memory has been updated",
        ],
        turkish: &[
            "kaydettim",
            "hatırlayacağım",
            "not aldım",
            "hafızama ekledim",
        ],
        correction_en: "nothing was saved to memory",
        correction_tr: "hafızaya hiçbir şey kaydedilmedi",
    },
    ClaimRule {
        performs: memory_forget,
        english: &[
            "i've forgotten",
            "i have forgotten",
            "has been forgotten",
            "i've deleted",
            "has been deleted",
            "removed from your memory",
            "removed from memory",
        ],
        turkish: &["unuttum", "sildim"],
        correction_en: "no memory was forgotten",
        correction_tr: "hiçbir anı silinmedi",
    },
    ClaimRule {
        performs: schedule,
        english: &[
            "i've scheduled",
            "i have scheduled",
            "has been scheduled",
            "reminder is scheduled",
            "task is scheduled",
            "is now scheduled",
            "i've set a reminder",
            "i have set a reminder",
            "i've set up a reminder",
            "reminder has been set",
            "reminder is set",
            "reminder is now set",
            "i'll remind you",
            "i will remind you",
        ],
        turkish: &["hatırlatıcı kurdum", "planladım", "hatırlatacağım"],
        correction_en: "no task was scheduled",
        correction_tr: "hiçbir görev planlanmadı",
    },
    ClaimRule {
        performs: cancel,
        english: &[
            "i've cancelled",
            "i've canceled",
            "i have cancelled",
            "i have canceled",
            "has been cancelled",
            "has been canceled",
            "is now cancelled",
            "is now canceled",
        ],
        turkish: &["iptal ettim", "iptal edildi"],
        correction_en: "nothing was cancelled",
        correction_tr: "hiçbir şey iptal edilmedi",
    },
    ClaimRule {
        performs: file_write,
        english: &[
            "wrote to the file",
            "written to the file",
            "i've written the file",
            "i have written the file",
            "updated the file",
            "saved the file",
            "created the file",
            "modified the file",
            "moved the files",
            "renamed the file",
            "copied the file",
            "batch completed",
            "files have been updated",
            "files have been moved",
        ],
        turkish: &[
            "dosyayı kaydettim",
            "dosyayı güncelledim",
            "dosyayı oluşturdum",
            "dosyaya yazdım",
            "dosyaları taşıdım",
            "dosyayı yeniden adlandırdım",
        ],
        correction_en: "no file was written or modified",
        correction_tr: "hiçbir dosya yazılmadı veya değiştirilmedi",
    },
    ClaimRule {
        performs: shell_exec,
        english: &[
            "ran the command",
            "i've run the command",
            "i have run the command",
            "executed the command",
            "i've executed",
            "command succeeded",
            "command completed",
            "script has been run",
        ],
        turkish: &[
            "komutu çalıştırdım",
            "komut çalıştırıldı",
            "betiği çalıştırdım",
        ],
        correction_en: "no shell command was executed",
        correction_tr: "hiçbir kabuk komutu çalıştırılmadı",
    },
];

/// Words that turn a sentence into a negative, conditional or question,
/// where an action phrase is not a claim that the action happened.
const NOT_A_CLAIM: &[&str] = &[
    "not ",
    "n't",
    "unable",
    "failed",
    "fail ",
    "error",
    "if ",
    "would you",
    "do you want",
    "should i",
    "shall i",
    "değil",
    "olmadı",
    "başarısız",
    "ister misin",
    "istersen",
];

fn file_write_succeeded(outcomes: &[ToolOutcome]) -> bool {
    outcomes
        .iter()
        .any(|o| o.success && matches!(o.name.as_str(), "write_file" | "file_batch"))
}

/// Memory-specific phrases that still claim a durable memory write even when a
/// file write succeeded in the same request.
const EXPLICIT_MEMORY_PHRASES_EN: &[&str] = &[
    "saved to your memory",
    "saved in your memory",
    "saved it to memory",
    "i've remembered",
    "i have remembered",
    "i'll remember",
    "i will remember",
    "added to your memory",
    "added to memory",
    "i've updated your memory",
    "memory has been updated",
];

const EXPLICIT_MEMORY_PHRASES_TR: &[&str] = &["hatırlayacağım", "hafızama ekledim"];

const EXTERNAL_MUTATION_CLAIMS_EN: &[&str] = &[
    "i've completed",
    "i have completed",
    "has been updated",
    "has been created",
    "has been sent",
    "done!",
];

const EXTERNAL_MUTATION_CLAIMS_TR: &[&str] = &[
    "tamamladım",
    "güncelledim",
    "oluşturdum",
    "gönderdim",
];

fn is_mutating_external(outcome: &ToolOutcome) -> bool {
    !crate::routing::is_known_native_tool(&outcome.name) && outcome.is_mutating
}

/// A correction to append when the answer claims an action that no
/// successful tool call in this request performed.
pub fn unsupported_action_correction(answer: &str, outcomes: &[ToolOutcome]) -> Option<String> {
    let mut corrections = Vec::new();
    let file_saved = file_write_succeeded(outcomes);
    for rule in RULES {
        let is_memory_write_rule =
            std::ptr::fn_addr_eq(rule.performs, memory_write as fn(&str, &Value) -> bool);
        let Some(turkish) = (if is_memory_write_rule && file_saved {
            claim_language_for_phrases(
                answer,
                EXPLICIT_MEMORY_PHRASES_EN,
                EXPLICIT_MEMORY_PHRASES_TR,
            )
        } else {
            claim_language(answer, rule)
        }) else {
            continue;
        };
        let attempts: Vec<_> = outcomes
            .iter()
            .filter(|outcome| (rule.performs)(&outcome.name, &outcome.arguments))
            .collect();
        if attempts.iter().any(|outcome| outcome.success) {
            continue;
        }
        corrections.push(match (turkish, attempts.is_empty()) {
            (false, false) => format!("{}; the tool call failed", rule.correction_en),
            (false, true) => format!("{}; no tool was called for it", rule.correction_en),
            (true, false) => format!("{}; araç çağrısı başarısız oldu", rule.correction_tr),
            (true, true) => format!("{}; bunun için hiçbir araç çağrılmadı", rule.correction_tr),
        });
    }
    let external_mutating: Vec<_> = outcomes
        .iter()
        .filter(|outcome| is_mutating_external(outcome))
        .collect();
    if !external_mutating.is_empty() && !external_mutating.iter().any(|outcome| outcome.success) {
        if let Some(turkish) = claim_language_for_phrases(
            answer,
            EXTERNAL_MUTATION_CLAIMS_EN,
            EXTERNAL_MUTATION_CLAIMS_TR,
        ) {
            corrections.push(if turkish {
                "hiçbir harici işlem gerçekleşmedi; araç çağrısı başarısız oldu".to_string()
            } else {
                "no external action succeeded; the tool call failed".to_string()
            });
        }
    }
    if corrections.is_empty() {
        return None;
    }
    let turkish = corrections
        .iter()
        .any(|correction| correction.contains("araç"));
    let label = if turkish { "Düzeltme" } else { "Correction" };
    Some(format!("\n\n⚠️ {label}: {}.", corrections.join(". ")))
}

/// `Some(is_turkish)` when a sentence of the answer claims this action.
fn claim_language(answer: &str, rule: &ClaimRule) -> Option<bool> {
    claim_language_for_phrases(answer, rule.english, rule.turkish)
}

fn claim_language_for_phrases(answer: &str, english: &[&str], turkish: &[&str]) -> Option<bool> {
    for sentence in answer.split(['.', '!', '?', '\n']) {
        let lower = sentence.to_lowercase().replace('’', "'");
        if NOT_A_CLAIM.iter().any(|word| lower.contains(word)) {
            continue;
        }
        if english.iter().any(|phrase| lower.contains(phrase)) {
            return Some(false);
        }
        if turkish.iter().any(|phrase| lower.contains(phrase)) {
            return Some(true);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn outcome(name: &str, arguments: Value, success: bool) -> ToolOutcome {
        ToolOutcome {
            name: name.to_string(),
            arguments,
            success,
            is_mutating: false,
        }
    }

    fn mutating_outcome(name: &str, arguments: Value, success: bool) -> ToolOutcome {
        ToolOutcome {
            name: name.to_string(),
            arguments,
            success,
            is_mutating: true,
        }
    }

    #[test]
    fn failed_memory_write_with_success_claim_is_corrected() {
        let outcomes = [outcome(
            "memory",
            json!({"action": "remember", "text": "x"}),
            false,
        )];
        let note = unsupported_action_correction(
            "Got it! This has been saved to your global memory.",
            &outcomes,
        )
        .unwrap();
        assert!(note.contains("nothing was saved to memory"), "{note}");
        assert!(note.contains("the tool call failed"), "{note}");
    }

    #[test]
    fn claim_without_any_call_is_corrected() {
        let note = unsupported_action_correction("Done, I'll remind you every morning at 9.", &[])
            .unwrap();
        assert!(note.contains("no task was scheduled"), "{note}");
        assert!(note.contains("no tool was called"), "{note}");
    }

    #[test]
    fn successful_matching_call_is_left_alone() {
        let outcomes = [
            outcome("memory", json!({"action": "remember", "text": "x"}), false),
            outcome("memory", json!({"action": "remember", "text": "x"}), true),
        ];
        assert!(unsupported_action_correction("I've saved that.", &outcomes).is_none());
    }

    #[test]
    fn a_successful_list_does_not_back_a_save_claim() {
        let outcomes = [outcome("memory", json!({"action": "list"}), true)];
        assert!(unsupported_action_correction("I've saved that.", &outcomes).is_some());
    }

    #[test]
    fn an_event_that_is_scheduled_is_not_a_claim() {
        assert!(unsupported_action_correction(
            "The project review is scheduled for December 9, and Ayla presents.",
            &[],
        )
        .is_none());
        assert!(
            unsupported_action_correction("Your reminder is scheduled for 9:00.", &[]).is_some()
        );
    }

    #[test]
    fn negative_conditional_and_plain_answers_are_not_claims() {
        for answer in [
            "I couldn't save that because the memory tool failed.",
            "It has not been saved yet.",
            "Would you like me to remember that?",
            "If you want, I'll remember it.",
            "You prefer dark mode, according to your memories.",
            "17 times 23 is 391.",
        ] {
            assert!(
                unsupported_action_correction(answer, &[]).is_none(),
                "{answer}"
            );
        }
    }

    #[test]
    fn turkish_claims_get_a_turkish_correction() {
        let note = unsupported_action_correction("Tamam, doğum gününü kaydettim.", &[]).unwrap();
        assert!(note.contains("Düzeltme"), "{note}");
        assert!(note.contains("hafızaya hiçbir şey kaydedilmedi"), "{note}");
    }

    #[test]
    fn verified_file_save_does_not_trigger_memory_warning_but_memory_claim_still_does() {
        let file_ok = vec![outcome(
            "write_file",
            json!({"path": "notes/standup.md", "content": "ok"}),
            true,
        )];
        assert!(unsupported_action_correction(
            "Done. Your standup note has been saved to `notes/standup.md`.",
            &file_ok,
        )
        .is_none());
        let mem_claim =
            unsupported_action_correction("Your note has been saved to your memory.", &file_ok)
                .unwrap();
        assert!(
            mem_claim.contains("nothing was saved to memory"),
            "{mem_claim}"
        );
    }

    #[test]
    fn failed_or_absent_file_and_shell_claims_are_corrected() {
        let failed_write = [mutating_outcome(
            "write_file",
            json!({"path": "a.txt", "content": "x"}),
            false,
        )];
        let note =
            unsupported_action_correction("I've written the file as requested.", &failed_write)
                .unwrap();
        assert!(note.contains("no file was written or modified"), "{note}");
        assert!(note.contains("the tool call failed"), "{note}");

        let tr_batch =
            unsupported_action_correction("Dosyaları taşıdım ve düzenledim.", &[]).unwrap();
        assert!(tr_batch.contains("Düzeltme"), "{tr_batch}");
        assert!(
            tr_batch.contains("hiçbir dosya yazılmadı veya değiştirilmedi"),
            "{tr_batch}"
        );

        let failed_shell = [mutating_outcome(
            "shell_exec",
            json!({"command": "ls"}),
            false,
        )];
        let shell_note =
            unsupported_action_correction("I ran the command and it finished.", &failed_shell)
                .unwrap();
        assert!(
            shell_note.contains("no shell command was executed"),
            "{shell_note}"
        );
        let tr_shell =
            unsupported_action_correction("Komutu çalıştırdım, sorunsuz bitti.", &[]).unwrap();
        assert!(
            tr_shell.contains("hiçbir kabuk komutu çalıştırılmadı"),
            "{tr_shell}"
        );
    }

    #[test]
    fn failed_mutating_external_mcp_claims_are_corrected_without_prose_false_positives() {
        let failed_mcp = [mutating_outcome(
            "mcp_github_create_issue",
            json!({"title": "bug"}),
            false,
        )];
        let note =
            unsupported_action_correction("The issue has been created on GitHub.", &failed_mcp)
                .unwrap();
        assert!(note.contains("no external action succeeded"), "{note}");

        // Normal prose without a failed mutating external call must stay clean.
        for prose in [
            "I've created a plan for your weekend trip.",
            "I ran into a problem earlier when testing.",
            "I updated my understanding of your question.",
            "The ticket has been updated in our discussion.",
        ] {
            assert!(
                unsupported_action_correction(prose, &[]).is_none(),
                "{prose}"
            );
        }
    }
}
