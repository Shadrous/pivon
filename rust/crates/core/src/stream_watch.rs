//! Watches streamed model text for two ways a generation goes wrong without
//! an error: the model repeats itself in a loop, or it hits the token limit
//! before finishing.
//!
//! The repetition rule follows Gemini CLI's loop detection: the same
//! 50-character chunk seen 10 times, close together, outside code blocks
//! (code legitimately repeats lines). Small models fall into such loops far
//! more often than large ones, and a loop otherwise runs until the token
//! limit, wasting minutes on slow hardware.

use std::collections::HashMap;

/// Characters per compared chunk.
const CHUNK: usize = 50;
/// Occurrences of one chunk that count as a loop.
const REPEATS: usize = 10;
/// Largest average gap between occurrences, in characters: a loop whose
/// repeated passage is up to this long is caught after `REPEATS` copies.
const MAX_PERIOD: usize = 400;
/// Characters examined per stream; longer output is not tracked further.
const MAX_TRACKED: usize = 64 * 1024;

/// Why a generation stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationStop {
    /// The thinking text started repeating itself.
    RepeatedThinking,
    /// The answer started repeating itself.
    RepeatedAnswer,
    /// The engine stopped at the token limit (`finish_reason: length`).
    LengthLimit,
}

impl GenerationStop {
    /// Stable name for logs and evaluation reports.
    pub fn label(self) -> &'static str {
        match self {
            Self::RepeatedThinking => "repeated_thinking",
            Self::RepeatedAnswer => "repeated_answer",
            Self::LengthLimit => "length_limit",
        }
    }
}

/// Visible note added after an answer whose repetition was cut.
pub const REPETITION_NOTICE: &str = "\n\n_(Stopped here: the answer started repeating itself.)_";
/// Visible note added after an answer that hit the length limit.
pub const LENGTH_NOTICE: &str = "\n\n_(The answer was cut off at the length limit.)_";

/// Detects a looping stream. Feed it every delta of one stream (thinking and
/// answer text each get their own detector).
#[derive(Debug, Default)]
pub struct RepetitionDetector {
    /// The latest characters outside code blocks, at most `CHUNK`.
    window: std::collections::VecDeque<char>,
    /// Characters tracked so far, code blocks removed.
    tracked: usize,
    /// Chunk text → character offsets where it ended.
    seen: HashMap<String, Vec<usize>>,
    in_code: bool,
    /// Backticks waiting to be classified (a fence can split across deltas).
    pending_ticks: usize,
    repeated: Option<String>,
}

impl RepetitionDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds streamed text; true once a loop has been found.
    pub fn feed(&mut self, delta: &str) -> bool {
        if self.repeated.is_some() {
            return true;
        }
        for ch in delta.chars() {
            if ch == '`' {
                self.pending_ticks += 1;
                continue;
            }
            let ticks = std::mem::take(&mut self.pending_ticks);
            if ticks >= 3 {
                // A fence opens or closes a code block. Chunks never span a
                // block boundary.
                self.in_code = !self.in_code;
                self.window.clear();
            } else if !self.in_code {
                for _ in 0..ticks {
                    if self.push('`') {
                        return true;
                    }
                }
            }
            if !self.in_code && self.push(ch) {
                return true;
            }
        }
        false
    }

    /// The repeated passage, once a loop was found.
    pub fn repeated_chunk(&self) -> Option<&str> {
        self.repeated.as_deref()
    }

    fn push(&mut self, ch: char) -> bool {
        if self.tracked >= MAX_TRACKED {
            return false;
        }
        self.tracked += 1;
        self.window.push_back(ch);
        if self.window.len() > CHUNK {
            self.window.pop_front();
        }
        if self.window.len() < CHUNK {
            return false;
        }
        let chunk: String = self.window.iter().collect();
        // Whitespace-only chunks (blank padding) are not a loop worth stopping.
        if chunk.trim().is_empty() {
            return false;
        }
        let offsets = self.seen.entry(chunk).or_default();
        offsets.push(self.tracked);
        if offsets.len() < REPEATS {
            return false;
        }
        let recent = &offsets[offsets.len() - REPEATS..];
        let average_gap = (recent[REPEATS - 1] - recent[0]) / (REPEATS - 1);
        if average_gap <= MAX_PERIOD {
            self.repeated = Some(self.window.iter().collect());
            return true;
        }
        false
    }
}

/// Keeps `text` up to the second copy of the repeated chunk, so one copy of
/// the passage stays and the loop goes. Unchanged when the chunk is not found
/// twice (the stored answer can differ from the raw stream).
pub fn trim_repetition(text: &str, chunk: &str) -> String {
    let Some(first) = text.find(chunk) else {
        return text.to_string();
    };
    let after_first = first + chunk.len();
    match text[after_first..].find(chunk) {
        Some(second) => text[..after_first + second].trim_end().to_string(),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(text: &str) -> RepetitionDetector {
        let mut detector = RepetitionDetector::new();
        // Small deltas, as a stream would send them.
        let chars: Vec<char> = text.chars().collect();
        for piece in chars.chunks(7) {
            if detector.feed(&piece.iter().collect::<String>()) {
                break;
            }
        }
        detector
    }

    #[test]
    fn a_repeated_sentence_is_a_loop() {
        let sentence = "Wait, let me recount the primes below sixty once more. ";
        let text = format!("Let me think. {}", sentence.repeat(12));
        let detector = feed_all(&text);
        let chunk = detector.repeated_chunk().expect("loop found");
        let trimmed = trim_repetition(&text, chunk);
        assert!(trimmed.len() < sentence.len() * 2 + 20, "{trimmed}");
        assert!(trimmed.starts_with("Let me think."));
    }

    #[test]
    fn ordinary_prose_and_lists_are_not_loops() {
        let mut text = String::new();
        for day in 1..=30 {
            text.push_str(&format!(
                "- Day {day}: walk {} minutes, then stretch and drink water.\n",
                10 + day
            ));
        }
        assert!(feed_all(&text).repeated_chunk().is_none());
        let prose = "The committee met on Tuesday to review the budget. \
            Several members raised concerns about travel costs, while others \
            argued the training line was underfunded. A vote was postponed.";
        assert!(feed_all(prose).repeated_chunk().is_none());
    }

    #[test]
    fn repeated_lines_inside_code_blocks_are_ignored() {
        let line = "    assert_eq!(parse_value(input), expected_value);\n";
        let text = format!("Here is the test:\n```rust\n{}```\nDone.", line.repeat(15));
        assert!(feed_all(&text).repeated_chunk().is_none());
        // The same repetition outside the block is caught.
        assert!(feed_all(&line.repeat(15)).repeated_chunk().is_some());
    }

    #[test]
    fn long_passages_repeating_far_apart_are_not_flagged() {
        // A 600-character paragraph repeated is beyond the period window.
        let paragraph: String = (0..60).map(|i| format!("word{i:02}x ")).collect::<String>() + "\n";
        assert!(paragraph.len() > MAX_PERIOD);
        assert!(feed_all(&paragraph.repeat(11)).repeated_chunk().is_none());
    }

    #[test]
    fn trim_keeps_text_without_a_second_copy() {
        assert_eq!(trim_repetition("abc", "zzz"), "abc");
        assert_eq!(trim_repetition("xx abc yy", "abc"), "xx abc yy");
    }
}
