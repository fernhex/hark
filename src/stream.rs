//! Trigger matching on raw output chunks.
//!
//! Output is forwarded as raw bytes the moment it arrives, so prompts without a
//! trailing newline are shown (and matched) immediately and output that is not
//! valid UTF-8 passes through untouched. Matching runs on a lossy UTF-8 view of
//! the current, possibly unfinished, line.

/// Upper bound for the bytes kept for the current line. Output that never
/// prints a newline (spinners, progress bars) is trimmed from the front,
/// keeping enough of the tail that a trigger split across chunks still matches.
const MAX_LINE_BYTES: usize = 64 * 1024;

pub struct TriggerScanner {
    triggers: Vec<String>,
    /// Bytes of the current line seen so far
    line: Vec<u8>,
    /// `fired[i]` is true once `triggers[i]` matched in the current line, so a
    /// line that grows over several chunks notifies once per trigger
    fired: Vec<bool>,
    max_trigger_len: usize,
}

impl TriggerScanner {
    /// Empty triggers are dropped; they would match every line.
    pub fn new(triggers: Vec<String>) -> Self {
        let triggers: Vec<String> = triggers.into_iter().filter(|t| !t.is_empty()).collect();
        let max_trigger_len = triggers.iter().map(String::len).max().unwrap_or(0);

        TriggerScanner {
            fired: vec![false; triggers.len()],
            triggers,
            line: Vec::new(),
            max_trigger_len,
        }
    }

    /// Feed a chunk of output and return the triggers that newly matched.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut matched = Vec::new();

        if self.triggers.is_empty() {
            return matched;
        }

        for segment in chunk.split_inclusive(|b| *b == b'\n') {
            let (content, ends_line) = match segment.split_last() {
                Some((b'\n', content)) => (content, true),
                _ => (segment, false),
            };

            self.line.extend_from_slice(content);
            self.check(&mut matched);

            if ends_line {
                self.line.clear();
                self.fired.fill(false);
            } else if self.line.len() > MAX_LINE_BYTES {
                let keep = self.max_trigger_len.saturating_sub(1);
                self.line.drain(..self.line.len() - keep);
            }
        }

        matched
    }

    fn check(&mut self, matched: &mut Vec<String>) {
        let text = String::from_utf8_lossy(&self.line);

        for (trigger, fired) in self.triggers.iter().zip(self.fired.iter_mut()) {
            if !*fired && text.contains(trigger.as_str()) {
                *fired = true;
                matched.push(trigger.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanner(triggers: &[&str]) -> TriggerScanner {
        TriggerScanner::new(triggers.iter().map(|t| t.to_string()).collect())
    }

    #[test]
    fn matches_prompt_without_newline() {
        let mut s = scanner(&["Enter a value"]);
        assert_eq!(s.feed(b"Enter a value: "), vec!["Enter a value"]);
    }

    #[test]
    fn matches_trigger_split_across_chunks() {
        let mut s = scanner(&["approve"]);
        assert!(s.feed(b"please app").is_empty());
        assert_eq!(s.feed(b"rove this"), vec!["approve"]);
    }

    #[test]
    fn fires_once_per_line() {
        let mut s = scanner(&["approve"]);
        assert_eq!(s.feed(b"approve"), vec!["approve"]);
        assert!(s.feed(b" still the same line approve").is_empty());
        assert_eq!(s.feed(b"\napprove again\n"), vec!["approve"]);
    }

    #[test]
    fn fires_again_on_each_matching_line_in_one_chunk() {
        let mut s = scanner(&["x"]);
        assert_eq!(s.feed(b"x\nx\n"), vec!["x", "x"]);
    }

    #[test]
    fn reports_every_trigger_in_a_line() {
        let mut s = scanner(&["foo", "bar", "baz"]);
        assert_eq!(s.feed(b"bar and foo\n"), vec!["foo", "bar"]);
    }

    #[test]
    fn tolerates_invalid_utf8() {
        let mut s = scanner(&["ok"]);
        assert_eq!(s.feed(b"\xff\xfe ok\n"), vec!["ok"]);
    }

    #[test]
    fn ignores_empty_triggers() {
        let mut s = scanner(&["", "done"]);
        assert!(s.feed(b"anything\n").is_empty());
        assert_eq!(s.feed(b"done\n"), vec!["done"]);
    }

    #[test]
    fn bounds_memory_on_lines_without_newline_and_still_matches() {
        let mut s = scanner(&["approve"]);
        let filler = vec![b'.'; MAX_LINE_BYTES];
        assert!(s.feed(&filler).is_empty());
        assert!(s.feed(b"...app").is_empty());
        assert!(s.line.len() <= MAX_LINE_BYTES);
        assert_eq!(s.feed(b"rove"), vec!["approve"]);
    }
}
