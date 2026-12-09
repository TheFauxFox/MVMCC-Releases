//! Chat box helpers: sent-line history (Up/Down) and Tab completion.

/// Lines kept per tab.
const HISTORY_MAX: usize = 100;

/// What was sent from one chat box, newest last, for Up/Down recall.
#[derive(Debug, Default)]
pub struct History {
    lines: Vec<String>,
    /// While browsing: which line is shown.
    at: Option<usize>,
    /// The unsent draft from before browsing started, restored past the newest line.
    saved: String,
}

impl History {
    /// Records a sent line. A repeat of the newest line is not stored twice.
    pub fn push(&mut self, line: &str) {
        self.at = None;
        if self.lines.last().map(String::as_str) != Some(line) {
            self.lines.push(line.to_string());
            if self.lines.len() > HISTORY_MAX {
                self.lines.remove(0);
            }
        }
    }

    /// Up: the next older line, if any.
    pub fn older(&mut self, draft: &str) -> Option<String> {
        let at = match self.at {
            None if self.lines.is_empty() => return None,
            None => {
                self.saved = draft.to_string();
                self.lines.len() - 1
            }
            Some(0) => return None,
            Some(at) => at - 1,
        };
        self.at = Some(at);
        Some(self.lines[at].clone())
    }

    /// Down: the next newer line, then the draft from before browsing.
    pub fn newer(&mut self) -> Option<String> {
        let at = self.at?;
        if at + 1 < self.lines.len() {
            self.at = Some(at + 1);
            Some(self.lines[at + 1].clone())
        } else {
            self.at = None;
            Some(std::mem::take(&mut self.saved))
        }
    }

    /// The user edited the draft: stop browsing.
    pub fn stop(&mut self) {
        self.at = None;
    }
}

/// An active Tab completion: `base[start..end]` is replaced by `matches[index]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    base: String,
    start: usize,
    end: usize,
    pub matches: Vec<String>,
    pub index: usize,
}

impl Completion {
    /// `None` when there is nothing to offer or the range doesn't fit `base`.
    pub fn new(base: &str, start: usize, end: usize, matches: Vec<String>) -> Option<Self> {
        if matches.is_empty()
            || start > end
            || end > base.len()
            || !base.is_char_boundary(start)
            || !base.is_char_boundary(end)
        {
            return None;
        }
        Some(Self {
            base: base.to_string(),
            start,
            end,
            matches,
            index: 0,
        })
    }

    /// The draft with the current match in place.
    pub fn text(&self) -> String {
        format!(
            "{}{}{}",
            &self.base[..self.start],
            self.matches[self.index],
            &self.base[self.end..]
        )
    }

    /// Moves to the next (or previous) match and returns the new draft.
    pub fn cycle(&mut self, back: bool) -> String {
        let n = self.matches.len();
        self.index = if back {
            (self.index + n - 1) % n
        } else {
            (self.index + 1) % n
        };
        self.text()
    }
}

/// Completes the last word of a chat line against player names (case-insensitive
/// prefix, in the given order). Commands are completed by the server instead.
pub fn complete_names(draft: &str, names: &[String]) -> Option<Completion> {
    let start = draft.rfind(char::is_whitespace).map_or(0, |i| {
        i + draft[i..].chars().next().map_or(1, char::len_utf8)
    });
    let word = draft[start..].to_lowercase();
    if word.is_empty() {
        return None;
    }
    let matches: Vec<String> = names
        .iter()
        .filter(|name| name.to_lowercase().starts_with(&word))
        .cloned()
        .collect();
    Completion::new(draft, start, draft.len(), matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_walks_back_and_restores_the_draft() {
        let mut h = History::default();
        assert_eq!(h.older("x"), None);
        h.push("one");
        h.push("two");
        h.push("two");
        assert_eq!(h.older("half typed").as_deref(), Some("two"));
        assert_eq!(h.older("two").as_deref(), Some("one"));
        assert_eq!(h.older("one"), None, "stops at the oldest");
        assert_eq!(h.newer().as_deref(), Some("two"));
        assert_eq!(h.newer().as_deref(), Some("half typed"));
        assert_eq!(h.newer(), None, "not browsing any more");
    }

    #[test]
    fn editing_or_sending_stops_browsing() {
        let mut h = History::default();
        h.push("one");
        h.push("two");
        h.older("");
        h.stop();
        assert_eq!(
            h.older("").as_deref(),
            Some("two"),
            "starts from newest again"
        );
        h.push("three");
        assert_eq!(h.older("").as_deref(), Some("three"));
    }

    #[test]
    fn history_is_capped() {
        let mut h = History::default();
        for i in 0..150 {
            h.push(&i.to_string());
        }
        let mut seen = 0;
        while h.older("").is_some() {
            seen += 1;
        }
        assert_eq!(seen, HISTORY_MAX);
    }

    #[test]
    fn names_complete_the_last_word_and_cycle() {
        let names: Vec<String> = ["Steve", "stevie_b", "Alex"].map(String::from).to_vec();
        let mut c = complete_names("hi ste", &names).unwrap();
        assert_eq!(c.text(), "hi Steve");
        assert_eq!(c.cycle(false), "hi stevie_b");
        assert_eq!(c.cycle(false), "hi Steve");
        assert_eq!(c.cycle(true), "hi stevie_b");
        assert_eq!(complete_names("al", &names).unwrap().text(), "Alex");
        assert!(complete_names("hi ", &names).is_none());
        assert!(complete_names("zzz", &names).is_none());
    }

    #[test]
    fn server_ranges_replace_only_their_part() {
        let mut c = Completion::new(
            "/gamemode cr",
            10,
            12,
            vec!["creative".into(), "crazy".into()],
        )
        .unwrap();
        assert_eq!(c.text(), "/gamemode creative");
        assert_eq!(c.cycle(false), "/gamemode crazy");
        // An empty range inserts.
        assert_eq!(
            Completion::new("/tell ", 6, 6, vec!["Bob".into()])
                .unwrap()
                .text(),
            "/tell Bob"
        );
        // Ranges that don't fit the text are refused rather than panicking.
        assert!(Completion::new("/é", 0, 2, vec!["x".into()]).is_none());
        assert!(Completion::new("/x", 1, 9, vec!["x".into()]).is_none());
        assert!(Completion::new("/x", 1, 2, vec![]).is_none());
    }
}
