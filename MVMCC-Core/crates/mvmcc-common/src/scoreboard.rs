//! The boss bars and the scoreboard sidebar, as the server's packets build them up.
//!
//! Each protocol crate decodes its own packets into the calls here; nothing in this file
//! knows a packet layout.

use std::collections::{HashMap, HashSet};

use mvmcc_chat::{spans_to_plain, styled_json, Span};

/// Most objectives, teams and scores kept: a server can't make us hold unbounded state.
const MAX_OBJECTIVES: usize = 256;
const MAX_TEAMS: usize = 4096;
const MAX_SCORES: usize = 8192;
const MAX_BARS: usize = 64;
/// Vanilla's sidebar shows the top 15 entries.
const SIDEBAR_LINES: usize = 15;
/// The display slot the sidebar is.
const SLOT_SIDEBAR: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BossColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

impl BossColor {
    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Blue,
            2 => Self::Red,
            3 => Self::Green,
            4 => Self::Yellow,
            5 => Self::Purple,
            6 => Self::White,
            _ => Self::Pink,
        }
    }
}

/// A boss bar the server shows at the top of the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct BossBar {
    pub id: [u8; 16],
    pub title: Vec<Span>,
    /// 0.0 to 1.0.
    pub health: f32,
    pub color: BossColor,
    /// Segments the bar is cut into: 0 (solid), 6, 10, 12 or 20.
    pub notches: u8,
}

fn notches(division: i32) -> u8 {
    match division {
        1 => 6,
        2 => 10,
        3 => 12,
        4 => 20,
        _ => 0,
    }
}

/// One `boss_event` action.
pub enum BossOp {
    Add {
        title: Vec<Span>,
        health: f32,
        color: i32,
        division: i32,
    },
    Remove,
    Health(f32),
    Title(Vec<Span>),
    Style {
        color: i32,
        division: i32,
    },
    /// Darken sky, boss music, fog: nothing a chat client shows.
    Flags,
}

#[derive(Debug, Default)]
pub struct BossBars {
    bars: Vec<BossBar>,
    last: Vec<BossBar>,
}

impl BossBars {
    pub fn apply(&mut self, id: [u8; 16], op: BossOp) {
        let at = self.bars.iter().position(|bar| bar.id == id);
        match (op, at) {
            (
                BossOp::Add {
                    title,
                    health,
                    color,
                    division,
                },
                at,
            ) => {
                let bar = BossBar {
                    id,
                    title,
                    health: health.clamp(0.0, 1.0),
                    color: BossColor::from_id(color),
                    notches: notches(division),
                };
                match at {
                    Some(i) => self.bars[i] = bar,
                    None if self.bars.len() < MAX_BARS => self.bars.push(bar),
                    None => {}
                }
            }
            (BossOp::Remove, Some(i)) => {
                self.bars.remove(i);
            }
            (BossOp::Health(health), Some(i)) => self.bars[i].health = health.clamp(0.0, 1.0),
            (BossOp::Title(title), Some(i)) => self.bars[i].title = title,
            (BossOp::Style { color, division }, Some(i)) => {
                self.bars[i].color = BossColor::from_id(color);
                self.bars[i].notches = notches(division);
            }
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        self.bars.clear();
    }

    /// The bars, when they differ from what was last returned.
    pub fn update(&mut self) -> Option<Vec<BossBar>> {
        if self.bars == self.last {
            return None;
        }
        self.last = self.bars.clone();
        Some(self.bars.clone())
    }
}

/// Text from a packet: 1.8 to 1.12 send strings with `§` codes, later versions components.
#[derive(Debug, Clone, PartialEq)]
pub enum Text {
    Legacy(String),
    Spans(Vec<Span>),
}

impl Text {
    fn spans(&self) -> Vec<Span> {
        match self {
            Text::Spans(spans) => spans.clone(),
            Text::Legacy(text) => legacy(text),
        }
    }
}

fn legacy(text: &str) -> Vec<Span> {
    let json = serde_json::Value::String(text.to_string()).to_string();
    styled_json(&json).unwrap_or_default()
}

/// How a score's number is drawn (1.20.3 and later; older versions always show it).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum NumberFormat {
    #[default]
    Number,
    Blank,
    Fixed(Vec<Span>),
}

#[derive(Debug, Clone)]
struct Objective {
    title: Text,
    format: NumberFormat,
}

#[derive(Debug, Clone)]
struct Score {
    value: i32,
    display: Option<Text>,
    format: Option<NumberFormat>,
}

#[derive(Debug, Clone)]
struct Team {
    prefix: Text,
    suffix: Text,
    members: HashSet<String>,
}

/// One line of the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarLine {
    pub spans: Vec<Span>,
    /// The score as shown, `None` when the server hides it.
    pub score: Option<String>,
}

/// The scoreboard objective shown at the right of the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Sidebar {
    pub title: Vec<Span>,
    pub lines: Vec<SidebarLine>,
}

#[derive(Debug, Default)]
pub struct Scoreboard {
    objectives: HashMap<String, Objective>,
    /// Objective name, then the score's owner.
    scores: HashMap<String, HashMap<String, Score>>,
    teams: HashMap<String, Team>,
    sidebar: Option<String>,
    last: Option<Sidebar>,
}

impl Scoreboard {
    /// Creates an objective, or changes the title and number format of one.
    pub fn set_objective(&mut self, name: &str, title: Text, format: NumberFormat) {
        if !self.objectives.contains_key(name) && self.objectives.len() >= MAX_OBJECTIVES {
            return;
        }
        self.objectives
            .insert(name.to_string(), Objective { title, format });
    }

    pub fn remove_objective(&mut self, name: &str) {
        self.objectives.remove(name);
        self.scores.remove(name);
        if self.sidebar.as_deref() == Some(name) {
            self.sidebar = None;
        }
    }

    /// `slot` 1 is the sidebar; an empty name clears the slot.
    pub fn display(&mut self, slot: i32, name: &str) {
        if slot != SLOT_SIDEBAR {
            return;
        }
        self.sidebar = (!name.is_empty()).then(|| name.to_string());
    }

    pub fn set_score(
        &mut self,
        owner: &str,
        objective: &str,
        value: i32,
        display: Option<Text>,
        format: Option<NumberFormat>,
    ) {
        let total: usize = self.scores.values().map(HashMap::len).sum();
        let scores = self.scores.entry(objective.to_string()).or_default();
        if !scores.contains_key(owner) && total >= MAX_SCORES {
            return;
        }
        scores.insert(
            owner.to_string(),
            Score {
                value,
                display,
                format,
            },
        );
    }

    /// Removes the owner's score in one objective, or in all when none is named.
    pub fn remove_score(&mut self, owner: &str, objective: Option<&str>) {
        match objective {
            Some(name) => {
                if let Some(scores) = self.scores.get_mut(name) {
                    scores.remove(owner);
                }
            }
            None => self.scores.values_mut().for_each(|scores| {
                scores.remove(owner);
            }),
        }
    }

    /// Creates a team or changes its prefix and suffix. Members are kept on a change.
    pub fn set_team(&mut self, name: &str, prefix: Text, suffix: Text) {
        if let Some(team) = self.teams.get_mut(name) {
            team.prefix = prefix;
            team.suffix = suffix;
        } else if self.teams.len() < MAX_TEAMS {
            self.teams.insert(
                name.to_string(),
                Team {
                    prefix,
                    suffix,
                    members: HashSet::new(),
                },
            );
        }
    }

    pub fn remove_team(&mut self, name: &str) {
        self.teams.remove(name);
    }

    pub fn add_members(&mut self, name: &str, players: Vec<String>) {
        if let Some(team) = self.teams.get_mut(name) {
            team.members.extend(players);
        }
    }

    pub fn remove_members(&mut self, name: &str, players: &[String]) {
        if let Some(team) = self.teams.get_mut(name) {
            for player in players {
                team.members.remove(player);
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self {
            last: self.last.take(),
            ..Self::default()
        };
    }

    fn compose(&self, owner: &str, score: &Score) -> Vec<Span> {
        let name = score
            .display
            .clone()
            .unwrap_or_else(|| Text::Legacy(owner.to_string()));
        match self
            .teams
            .values()
            .find(|team| team.members.contains(owner))
        {
            None => name.spans(),
            Some(team) => match (&team.prefix, &name, &team.suffix) {
                (Text::Legacy(a), Text::Legacy(b), Text::Legacy(c)) => {
                    legacy(&format!("{a}{b}{c}"))
                }
                (a, b, c) => {
                    let mut out = a.spans();
                    out.extend(b.spans());
                    out.extend(c.spans());
                    out
                }
            },
        }
    }

    fn current(&self) -> Option<Sidebar> {
        let name = self.sidebar.as_ref()?;
        let objective = self.objectives.get(name)?;
        let mut entries: Vec<(&String, &Score)> = self
            .scores
            .get(name)
            .map(|scores| {
                scores
                    .iter()
                    .filter(|(owner, _)| !owner.starts_with('#'))
                    .collect()
            })
            .unwrap_or_default();
        entries.sort_by(|a, b| {
            b.1.value
                .cmp(&a.1.value)
                .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
        entries.truncate(SIDEBAR_LINES);
        let lines = entries
            .into_iter()
            .map(|(owner, score)| {
                let format = score.format.as_ref().unwrap_or(&objective.format);
                SidebarLine {
                    spans: self.compose(owner, score),
                    score: match format {
                        NumberFormat::Number => Some(score.value.to_string()),
                        NumberFormat::Blank => None,
                        NumberFormat::Fixed(spans) => Some(spans_to_plain(spans)),
                    },
                }
            })
            .collect();
        Some(Sidebar {
            title: objective.title.spans(),
            lines,
        })
    }

    /// The sidebar, when it differs from what was last returned: `Some(None)` when it
    /// went away.
    pub fn update(&mut self) -> Option<Option<Sidebar>> {
        let now = self.current();
        if now == self.last {
            return None;
        }
        self.last = now.clone();
        Some(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Text {
        Text::Legacy(s.to_string())
    }

    fn board() -> Scoreboard {
        let mut b = Scoreboard::default();
        b.set_objective("side", text("\u{a7}6Stats"), NumberFormat::Number);
        b.display(1, "side");
        b
    }

    #[test]
    fn sidebar_sorts_by_score_then_name_and_skips_hidden() {
        let mut b = board();
        b.set_score("beta", "side", 5, None, None);
        b.set_score("alpha", "side", 5, None, None);
        b.set_score("top", "side", 9, None, None);
        b.set_score("#hidden", "side", 99, None, None);
        let side = b.update().unwrap().unwrap();
        assert_eq!(spans_to_plain(&side.title), "Stats");
        let names: Vec<String> = side
            .lines
            .iter()
            .map(|l| spans_to_plain(&l.spans))
            .collect();
        assert_eq!(names, ["top", "alpha", "beta"]);
        assert_eq!(side.lines[0].score.as_deref(), Some("9"));
        assert!(b.update().is_none());
    }

    #[test]
    fn team_prefix_and_suffix_join_the_name_and_carry_colour() {
        let mut b = board();
        b.set_team("t1", text("\u{a7}aHP: "), text("!"));
        b.add_members("t1", vec!["x".into()]);
        b.set_score("x", "side", 1, None, None);
        let side = b.update().unwrap().unwrap();
        assert_eq!(spans_to_plain(&side.lines[0].spans), "HP: x!");
        assert!(side.lines[0].spans.iter().all(|s| s.color.is_some()));
        b.remove_members("t1", &["x".to_string()]);
        let side = b.update().unwrap().unwrap();
        assert_eq!(spans_to_plain(&side.lines[0].spans), "x");
    }

    #[test]
    fn number_formats_hide_or_replace_the_score() {
        let mut b = board();
        b.set_score("a", "side", 1, None, Some(NumberFormat::Blank));
        let fixed = NumberFormat::Fixed(vec![Span {
            text: "ok".into(),
            ..Span::default()
        }]);
        b.set_score("b", "side", 2, None, Some(fixed));
        let side = b.update().unwrap().unwrap();
        assert_eq!(side.lines[0].score.as_deref(), Some("ok"));
        assert_eq!(side.lines[1].score, None);
    }

    #[test]
    fn removing_the_objective_or_slot_clears_the_sidebar() {
        let mut b = board();
        b.set_score("a", "side", 1, None, None);
        assert!(b.update().unwrap().is_some());
        b.remove_objective("side");
        assert_eq!(b.update(), Some(None));
        let mut b = board();
        b.set_score("a", "side", 1, None, None);
        b.update();
        b.display(1, "");
        assert_eq!(b.update(), Some(None));
        b.clear();
        assert!(b.update().is_none());
    }

    #[test]
    fn boss_bars_follow_their_actions() {
        let mut bars = BossBars::default();
        let id = [1; 16];
        bars.apply(
            id,
            BossOp::Add {
                title: vec![],
                health: 2.0,
                color: 2,
                division: 4,
            },
        );
        let now = bars.update().unwrap();
        assert_eq!(now[0].health, 1.0);
        assert_eq!(now[0].color, BossColor::Red);
        assert_eq!(now[0].notches, 20);
        bars.apply(id, BossOp::Health(0.25));
        assert_eq!(bars.update().unwrap()[0].health, 0.25);
        bars.apply([2; 16], BossOp::Health(0.5));
        assert!(bars.update().is_none());
        bars.apply(id, BossOp::Remove);
        assert_eq!(bars.update(), Some(vec![]));
    }
}
