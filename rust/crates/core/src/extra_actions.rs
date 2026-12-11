//! Interpret installed action-note rules against the current turn's tool outcomes.

use serde::Deserialize;
use serde_json::Value;

pub(crate) struct ToolOutcome {
    pub name: String,
    pub arguments: Value,
    pub success: bool,
    pub external_mutation: bool,
}

type Phrases = [Vec<String>; 2];
type Localized = [String; 2];

#[derive(Deserialize)]
pub(crate) struct ActionRules {
    rules: Vec<ClaimRule>,
    skip_phrases: Vec<String>,
    labels: Localized,
    failure_suffix: Localized,
    missing_suffix: Localized,
    external_phrases: Phrases,
    external_corrections: Localized,
}

#[derive(Deserialize)]
struct ClaimRule {
    tools: Vec<String>,
    actions: Vec<String>,
    phrases: Phrases,
    corrections: Localized,
    #[serde(default)]
    specific_phrases: Option<Phrases>,
    #[serde(default)]
    specific_after: Vec<String>,
}

impl ClaimRule {
    fn matches(&self, outcome: &ToolOutcome) -> bool {
        self.tools.contains(&outcome.name)
            && (self.actions.is_empty()
                || outcome
                    .arguments
                    .get("action")
                    .and_then(Value::as_str)
                    .is_some_and(|action| self.actions.iter().any(|name| name == action)))
    }
}

impl ActionRules {
    pub(crate) fn correction(&self, answer: &str, outcomes: &[ToolOutcome]) -> Option<String> {
        let sentences: Vec<_> = answer
            .split_inclusive(['.', '!', '?', '\n'])
            .filter(|text| !text.ends_with('?'))
            .map(|text| text.to_lowercase().replace('’', "'"))
            .filter(|text| !self.skip_phrases.iter().any(|word| text.contains(word)))
            .collect();
        let language = |phrases: &Phrases| {
            sentences.iter().find_map(|text| {
                phrases
                    .iter()
                    .position(|list| list.iter().any(|phrase| text.contains(phrase)))
            })
        };
        let mut notes = Vec::new();
        let mut label_index = 0;
        let mut add = |index, message: &Localized, suffix: &Localized| {
            label_index = label_index.max(index);
            notes.push(format!("{}; {}", message[index], suffix[index]));
        };
        for rule in &self.rules {
            let specific = rule.specific_phrases.as_ref().filter(|_| {
                outcomes
                    .iter()
                    .any(|call| call.success && rule.specific_after.contains(&call.name))
            });
            let Some(index) = language(specific.unwrap_or(&rule.phrases)) else {
                continue;
            };
            let mut attempts = outcomes.iter().filter(|call| rule.matches(call)).peekable();
            let suffix = if attempts.peek().is_some() {
                &self.failure_suffix
            } else {
                &self.missing_suffix
            };
            if !attempts.any(|call| call.success) {
                add(index, &rule.corrections, suffix);
            }
        }

        let mut external = outcomes
            .iter()
            .filter(|call| call.external_mutation)
            .peekable();
        if let Some(index) = language(&self.external_phrases) {
            if external.peek().is_some() && !external.any(|call| call.success) {
                add(index, &self.external_corrections, &self.failure_suffix);
            }
        }

        (!notes.is_empty())
            .then(|| format!("\n\n⚠️ {}: {}.", self.labels[label_index], notes.join(". ")))
    }
}
