//! Stops a cancel or forget when the user's request fits several items.
//!
//! Asked to cancel "my backup task" with two backups listed, small models
//! cancel one at random, or both. Before `cancel_scheduled_task` or a `memory`
//! forget runs, this compares the user's own words with the latest list the
//! model saw. If another item fits those words at least as well as the chosen
//! one, nothing runs and the model is told to ask which one is meant.
//!
//! There is no keyword list: the evidence is only which words the request
//! shares with each item, so it works in any language. A request that shares
//! no telling word with the chosen item (translated or described another way)
//! passes, since the approval prompt still covers it. So does the user's reply
//! after the question, however short, so nobody is asked twice.

use crate::engine::{ChatMessage, MessageRole};
use pivon_tools::ListedItem;
use serde_json::Value;
use std::collections::BTreeSet;

/// First line of the result; also how the next request knows it was asked.
/// Older tool results keep their first line when they are shortened.
const ASKED: &str = "Not run: the request fits more than one item.";
/// Shorter words ("the", "für", "bir") are too common to show what is meant.
const TELLING_WORD_CHARS: usize = 4;
const MAX_LISTED: usize = 6;

/// The result to return instead of running the call, when the user has to
/// say which item they mean.
pub fn ask_which(tool: &str, args: &Value, messages: &[ChatMessage]) -> Option<String> {
    let parse: fn(&str) -> Vec<ListedItem> = match tool {
        "cancel_scheduled_task" => pivon_tools::schedule::listed_tasks,
        "memory" if args.get("action").and_then(Value::as_str) == Some("forget") => {
            pivon_tools::memory::listed_memories
        }
        _ => return None,
    };
    let list_tool = match tool {
        "memory" => "memory",
        _ => "list_scheduled_tasks",
    };

    let mut requests = messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, message)| {
            message.role == MessageRole::User
                && message.name.as_deref() != Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
        })
        .map(|(index, _)| index);
    let request = requests.next()?;
    let previous = requests.next().unwrap_or(0);
    let answers_the_question = messages[previous..request].iter().any(|message| {
        message.role == MessageRole::Tool
            && message
                .content
                .as_deref()
                .is_some_and(|text| text.contains(ASKED))
    });
    if answers_the_question {
        return None;
    }

    let items = messages
        .iter()
        .rev()
        .filter(|message| {
            message.role == MessageRole::Tool && message.name.as_deref() == Some(list_tool)
        })
        .filter_map(|message| message.content.as_deref())
        .map(parse)
        .find(|items| !items.is_empty())?;
    let chosen = chosen_item(args, &items)?;

    let asked_for = words(messages[request].content.as_deref()?);
    let fits = shared_words(&asked_for, &chosen.text);
    if !fits.iter().any(|word| is_telling(word)) {
        return None;
    }
    let others: Vec<&ListedItem> = items
        .iter()
        .filter(|item| item.id != chosen.id)
        .filter(|item| shared_words(&asked_for, &item.text).is_superset(&fits))
        .collect();
    if others.is_empty() {
        return None;
    }

    let mut question = format!(
        "{ASKED} Nothing was changed. Ask the user which of these they mean, or whether they mean all of them, and name each one:"
    );
    let matching = 1 + others.len();
    for item in std::iter::once(chosen).chain(others).take(MAX_LISTED) {
        question.push_str("\n- ");
        question.push_str(&item.label);
    }
    if matching > MAX_LISTED {
        question.push_str(&format!("\n- and {} more", matching - MAX_LISTED));
    }
    question.push_str("\nDo not call the tool again before the user answers.");
    Some(question)
}

fn chosen_item<'a>(args: &Value, items: &'a [ListedItem]) -> Option<&'a ListedItem> {
    let named = |field: &str| args.get(field).and_then(Value::as_str).map(str::trim);
    if let Some(id) = named("task_id").or_else(|| named("memory_id")) {
        return items.iter().find(|item| item.id == id);
    }
    let key = named("key")?.to_lowercase();
    items.iter().find(|item| {
        item.key
            .as_deref()
            .is_some_and(|item_key| item_key.trim().to_lowercase() == key)
    })
}

fn shared_words(asked_for: &BTreeSet<String>, item: &str) -> BTreeSet<String> {
    let item = words(item);
    asked_for
        .iter()
        .filter(|word| item.iter().any(|other| same_word(word, other)))
        .cloned()
        .collect()
}

/// Equal, or one is the other with an ending ("backup", "backups";
/// "yedekleme", "yedeklememi").
fn same_word(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short == long
        || (short.chars().count() >= TELLING_WORD_CHARS
            && short.chars().all(char::is_alphabetic)
            && long.starts_with(short))
}

fn is_telling(word: &str) -> bool {
    word.chars().any(is_unspaced) || word.chars().count() >= TELLING_WORD_CHARS
}

/// Lowercase words. Scripts written without spaces give overlapping pairs of
/// characters instead, since their words cannot be split on spaces.
fn words(text: &str) -> BTreeSet<String> {
    let lower = text.to_lowercase();
    let mut found = BTreeSet::new();
    for run in lower.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = run.chars().collect();
        for part in chars.chunk_by(|a, b| is_unspaced(*a) == is_unspaced(*b)) {
            if is_unspaced(part[0]) && part.len() > 1 {
                found.extend(part.windows(2).map(|pair| pair.iter().collect::<String>()));
            } else {
                found.insert(part.iter().collect());
            }
        }
    }
    found
}

fn is_unspaced(c: char) -> bool {
    matches!(c,
        '\u{0E00}'..='\u{0EFF}' // Thai, Lao
        | '\u{1000}'..='\u{109F}' // Burmese
        | '\u{1780}'..='\u{17FF}' // Khmer
        | '\u{3040}'..='\u{30FF}' // Japanese kana
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' // Chinese characters
    )
}

#[cfg(test)]
mod tests;
