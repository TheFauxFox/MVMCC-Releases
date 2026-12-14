//! The server's command tree (`minecraft:commands`) and the arguments a command line
//! must sign.
//!
//! A secure-chat server refuses an unsigned `chat_command` whose parse contains a
//! `minecraft:message` argument (`/msg`, `/say`, `/me`, `/teammsg`): it answers with
//! "invalid command signature" and runs nothing. So before sending `/text`, Core parses
//! it against the tree the server sent, the way Brigadier does, and signs the raw text
//! of each message argument. A line that doesn't parse goes out unsigned, as before.

use mvmcc_proto::{read_nameless, ProtoError, Reader};

const TYPE_MASK: u8 = 0x03;
const LITERAL: u8 = 1;
const ARGUMENT: u8 = 2;
const EXECUTABLE: u8 = 0x04;
const REDIRECT: u8 = 0x08;
const CUSTOM_SUGGESTIONS: u8 = 0x10;

/// Brigadier's limit on identifiers and node names.
const MAX_NAME: usize = 32_767;
/// More nodes than any real tree; a bound for hostile counts.
const MAX_NODES: usize = 1 << 16;
/// Parse steps before giving up (backtracking over a hostile tree).
const MAX_STEPS: usize = 20_000;
/// `minecraft:literal` in the suggestion type registry, after `ask_server`,
/// `available_sounds`, `summonable_entities` and `post_effects`.
const LITERAL_SUGGESTIONS: i32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Parser {
    /// `minecraft:message`: the rest of the line, signed.
    Message,
    /// A string: 0 one word, 1 a word or a quoted phrase, 2 the rest.
    Text(i32),
    /// Arguments that span several space-separated words (`~ ~ ~`).
    Words(usize),
    /// A player name or, for operators, a selector (`@a[...]`): `entity`,
    /// `game_profile`, `score_holder`.
    Target,
    /// Everything else: one word, where brackets and quotes may hold spaces.
    Token,
}

#[derive(Debug, Clone)]
struct Node {
    literal: Option<String>,
    argument: Option<(String, Parser)>,
    executable: bool,
    children: Vec<usize>,
    redirect: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct Tree {
    nodes: Vec<Node>,
    root: usize,
}

/// A message argument to sign: its node name and its text as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signable {
    pub name: String,
    pub value: String,
}

/// Decodes `minecraft:commands`. `None` when the packet is malformed or names a parser
/// this protocol's data doesn't list (then commands go out unsigned).
pub(crate) fn decode(body: &[u8], argument_types: &[&str]) -> Option<Tree> {
    decode_inner(body, argument_types).ok().flatten()
}

fn decode_inner(body: &[u8], argument_types: &[&str]) -> Result<Option<Tree>, ProtoError> {
    let mut r = Reader::new(body);
    let count = index(r.varint()?)?;
    if count > MAX_NODES {
        return Ok(None);
    }
    let mut nodes = Vec::with_capacity(count);
    for _ in 0..count {
        let flags = r.u8()?;
        let n = index(r.varint()?)?;
        if n > MAX_NODES {
            return Ok(None);
        }
        let mut children = Vec::with_capacity(n);
        for _ in 0..n {
            children.push(index(r.varint()?)?);
        }
        let redirect = if flags & REDIRECT != 0 {
            Some(index(r.varint()?)?)
        } else {
            None
        };
        let mut node = Node {
            literal: None,
            argument: None,
            executable: flags & EXECUTABLE != 0,
            children,
            redirect,
        };
        match flags & TYPE_MASK {
            LITERAL => node.literal = Some(r.string(MAX_NAME)?),
            ARGUMENT => {
                let name = r.string(MAX_NAME)?;
                let id = index(r.varint()?)?;
                let Some(&kind) = argument_types.get(id) else {
                    return Ok(None);
                };
                let parser = read_properties(&mut r, kind)?;
                if flags & CUSTOM_SUGGESTIONS != 0 {
                    skip_suggestions(&mut r)?;
                }
                node.argument = Some((name, parser));
            }
            _ => {}
        }
        nodes.push(node);
    }
    let root = index(r.varint()?)?;
    let in_range = |i: &usize| *i < nodes.len();
    if !in_range(&root)
        || !nodes
            .iter()
            .all(|n| n.children.iter().all(in_range) && n.redirect.iter().all(in_range))
    {
        return Ok(None);
    }
    Ok(Some(Tree { nodes, root }))
}

fn index(n: i32) -> Result<usize, ProtoError> {
    usize::try_from(n).map_err(|_| ProtoError::Truncated)
}

/// A node's suggestion source: its registry id, and for `literal` the words.
fn skip_suggestions(r: &mut Reader<'_>) -> Result<(), ProtoError> {
    if r.varint()? == LITERAL_SUGGESTIONS {
        let words = index(r.varint()?)?;
        if words > MAX_NODES {
            return Err(ProtoError::Truncated);
        }
        for _ in 0..words {
            r.string(MAX_NAME)?;
        }
    }
    Ok(())
}

/// Reads (and mostly skips) a parser's properties; the layout is per parser type.
fn read_properties(r: &mut Reader<'_>, kind: &str) -> Result<Parser, ProtoError> {
    let ranged = |r: &mut Reader<'_>, width: usize| -> Result<(), ProtoError> {
        let flags = r.u8()?;
        if flags & 1 != 0 {
            r.skip(width)?;
        }
        if flags & 2 != 0 {
            r.skip(width)?;
        }
        Ok(())
    };
    Ok(match kind {
        "minecraft:message" => Parser::Message,
        "minecraft:word" => Parser::Text(0),
        "minecraft:quoted_string" => Parser::Text(1),
        "minecraft:greedy_string" => Parser::Text(2),
        "minecraft:pattern" => {
            r.string(MAX_NAME)?; // the expression
            if r.bool()? {
                let (_, used) = read_nameless(r.rest())?;
                r.skip(used)?;
            }
            Parser::Token
        }
        "minecraft:float" | "minecraft:integer" | "minecraft:time" => {
            ranged(r, 4)?;
            Parser::Token
        }
        "minecraft:double" | "minecraft:long" => {
            ranged(r, 8)?;
            Parser::Token
        }
        "minecraft:entity" | "minecraft:score_holder" => {
            r.u8()?;
            Parser::Target
        }
        "minecraft:game_profile" => Parser::Target,
        "minecraft:resource_or_tag" | "minecraft:resource" | "minecraft:resource_selector" => {
            r.string(MAX_NAME)?;
            Parser::Token
        }
        // Which kind of loot context the argument is checked against.
        "minecraft:context_float_provider"
        | "minecraft:context_int_provider"
        | "minecraft:loot_modifier"
        | "minecraft:loot_predicate"
        | "minecraft:loot_table"
        | "minecraft:slot_source" => {
            r.varint()?;
            Parser::Token
        }
        // Whether whole numbers are moved to the middle of the block.
        "minecraft:vec2" => {
            r.bool()?;
            Parser::Words(2)
        }
        "minecraft:vec3" => {
            r.bool()?;
            Parser::Words(3)
        }
        "minecraft:block_pos" => Parser::Words(3),
        "minecraft:column_pos" | "minecraft:rotation" => Parser::Words(2),
        _ => Parser::Token,
    })
}

impl Tree {
    /// The message arguments of `command` (no leading `/`), in order. `None` when the
    /// line doesn't parse to an executable command. `selectors`: we are an operator
    /// (level 2+). Below that the server refuses `@` targets, so they don't parse here
    /// either: a signature for an argument the server never reaches is "unexpected".
    pub(crate) fn signable(&self, command: &str, selectors: bool) -> Option<Vec<Signable>> {
        let mut walk = Walk {
            tree: self,
            input: command,
            selectors,
            found: Vec::new(),
            steps: 0,
        };
        walk.from(self.root, 0).then_some(walk.found)
    }
}

struct Walk<'a> {
    tree: &'a Tree,
    input: &'a str,
    selectors: bool,
    found: Vec<Signable>,
    steps: usize,
}

impl Walk<'_> {
    /// Parses `input[pos..]` against the children of `at` (or of its redirect target).
    fn from(&mut self, at: usize, pos: usize) -> bool {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return false;
        }
        let tree = self.tree;
        let input = self.input;
        let start = tree.nodes[at].redirect.unwrap_or(at);
        let children = &tree.nodes[start].children;
        let word = &input[pos..word_end(input, pos)];
        // Brigadier: a literal that matches the word wins; otherwise try the arguments.
        let literal = children
            .iter()
            .copied()
            .find(|&c| tree.nodes[c].literal.as_deref() == Some(word));
        let candidates: Vec<usize> = match literal {
            Some(c) => vec![c],
            None => children
                .iter()
                .copied()
                .filter(|&c| tree.nodes[c].argument.is_some())
                .collect(),
        };
        // The scan above and each candidate tried count, so wide trees run out of steps too.
        self.steps += children.len();
        for child in candidates {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                return false;
            }
            let node = &tree.nodes[child];
            let end = match &node.argument {
                None => pos + word.len(),
                Some((_, parser)) => match self.read_argument(parser, pos) {
                    Some(end) => end,
                    None => continue,
                },
            };
            if end == pos {
                continue;
            }
            let mark = self.found.len();
            if let Some((name, Parser::Message)) = &node.argument {
                self.found.push(Signable {
                    name: name.clone(),
                    value: input[pos..end].to_string(),
                });
            }
            if end == input.len() {
                if node.executable {
                    return true;
                }
            } else if input.as_bytes()[end] == b' ' && self.from(child, end + 1) {
                return true;
            }
            self.found.truncate(mark);
        }
        false
    }

    /// Where an argument starting at `pos` ends (exclusive).
    fn read_argument(&self, parser: &Parser, pos: usize) -> Option<usize> {
        let input = self.input;
        match parser {
            Parser::Message | Parser::Text(2) => Some(input.len()),
            Parser::Text(1) if input[pos..].starts_with(['"', '\'']) => quoted(input, pos),
            Parser::Text(_) => Some(word_end(input, pos)),
            Parser::Target if input[pos..].starts_with('@') && !self.selectors => None,
            Parser::Target | Parser::Token => token(input, pos),
            Parser::Words(n) => {
                let mut end = token(input, pos)?;
                for _ in 1..*n {
                    if input.as_bytes().get(end) != Some(&b' ') {
                        return None;
                    }
                    end = token(input, end + 1)?;
                }
                Some(end)
            }
        }
    }
}

fn word_end(input: &str, pos: usize) -> usize {
    input[pos..].find(' ').map_or(input.len(), |i| pos + i)
}

/// A quoted string starting at `pos`, with backslash escapes; ends after the close quote.
fn quoted(input: &str, pos: usize) -> Option<usize> {
    let quote = input[pos..].chars().next()?;
    let mut escaped = false;
    for (i, ch) in input[pos + 1..].char_indices() {
        match ch {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == quote => return Some(pos + 1 + i + 1),
            _ => {}
        }
    }
    None
}

/// One word, where `[...]`, `{...}`, `(...)` and quotes may contain spaces
/// (selectors, SNBT, JSON text).
fn token(input: &str, pos: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (i, ch) in input[pos..].char_indices() {
        if let Some(q) = quote {
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                c if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = depth.checked_sub(1)?,
            ' ' if depth == 0 => return Some(pos + i),
            _ => {}
        }
    }
    (depth == 0 && quote.is_none()).then_some(input.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mvmcc_proto::Writer;

    const TYPES: &[&str] = &[
        "minecraft:bool",
        "minecraft:float",
        "minecraft:double",
        "minecraft:integer",
        "minecraft:long",
        "minecraft:word",
        "minecraft:entity",
        "minecraft:game_profile",
        "minecraft:block_pos",
        "minecraft:message",
    ];

    enum N<'a> {
        Root(&'a [i32]),
        Lit(&'a str, &'a [i32], bool, Option<i32>),
        Arg(&'a str, i32, &'a [u8], &'a [i32], bool),
    }

    fn packet(nodes: &[N<'_>]) -> Vec<u8> {
        let mut out = Writer::new();
        out.varint(nodes.len() as i32);
        for node in nodes {
            let (flags, children) = match node {
                N::Root(c) => (0u8, *c),
                N::Lit(_, c, exec, redirect) => (
                    LITERAL
                        | if *exec { EXECUTABLE } else { 0 }
                        | if redirect.is_some() { REDIRECT } else { 0 },
                    *c,
                ),
                N::Arg(_, _, _, c, exec) => (ARGUMENT | if *exec { EXECUTABLE } else { 0 }, *c),
            };
            out.u8(flags);
            out.varint(children.len() as i32);
            for c in children {
                out.varint(*c);
            }
            match node {
                N::Root(_) => {}
                N::Lit(name, _, _, redirect) => {
                    if let Some(r) = redirect {
                        out.varint(*r);
                    }
                    out.string(name);
                }
                N::Arg(name, id, props, _, _) => {
                    out.string(name);
                    out.varint(*id);
                    out.bytes(props);
                }
            }
        }
        out.varint(0);
        out.into_vec()
    }

    /// A slice of vanilla's tree: msg/tell (redirect), say, tp with a position, give
    /// with an integer that has a minimum, and execute ... run (redirect to the root).
    fn vanilla() -> Tree {
        let nodes = [
            /* 0 */ N::Root(&[1, 4, 5, 7, 10, 12]),
            /* 1 */ N::Lit("msg", &[2], false, None),
            /* 2 */ N::Arg("targets", 6, &[0], &[3], false),
            /* 3 */ N::Arg("message", 9, &[], &[], true),
            /* 4 */ N::Lit("tell", &[], false, Some(1)),
            /* 5 */ N::Lit("say", &[6], false, None),
            /* 6 */ N::Arg("message", 9, &[], &[], true),
            /* 7 */ N::Lit("tp", &[8], false, None),
            /* 8 */ N::Arg("location", 8, &[], &[], true),
            /* 9 */ N::Arg("count", 3, &[1, 0, 0, 0, 5], &[], true),
            /* 10 */ N::Lit("execute", &[11], false, None),
            /* 11 */ N::Lit("run", &[], false, Some(0)),
            /* 12 */ N::Lit("give", &[13], false, None),
            /* 13 */ N::Arg("item", 5, &[], &[9], true),
        ];
        decode(&packet(&nodes), TYPES).expect("tree")
    }

    fn sig(name: &str, value: &str) -> Signable {
        Signable {
            name: name.into(),
            value: value.into(),
        }
    }

    #[test]
    fn msg_signs_the_message_text_as_typed() {
        let tree = vanilla();
        assert_eq!(
            tree.signable("msg Bob hi there  :)", false),
            Some(vec![sig("message", "hi there  :)")])
        );
        assert_eq!(
            tree.signable("msg @a[name=\"B b\",limit=1] hey", true),
            Some(vec![sig("message", "hey")])
        );
    }

    #[test]
    fn selectors_parse_only_for_operators() {
        let tree = vanilla();
        assert_eq!(tree.signable("msg @s hi", false), None);
        assert_eq!(
            tree.signable("msg @s hi", true),
            Some(vec![sig("message", "hi")])
        );
    }

    #[test]
    fn redirects_are_followed() {
        let tree = vanilla();
        assert_eq!(
            tree.signable("tell Bob yo", false),
            Some(vec![sig("message", "yo")])
        );
        assert_eq!(
            tree.signable("execute run say hello", false),
            Some(vec![sig("message", "hello")])
        );
    }

    #[test]
    fn commands_without_message_arguments_sign_nothing() {
        let tree = vanilla();
        assert_eq!(tree.signable("tp ~ ~1 ~", false), Some(vec![]));
        assert_eq!(tree.signable("give stone 5", false), Some(vec![]));
        assert_eq!(tree.signable("give stone", false), Some(vec![]));
    }

    #[test]
    fn lines_that_do_not_parse_are_none() {
        let tree = vanilla();
        assert_eq!(tree.signable("msg Bob", false), None, "not executable");
        assert_eq!(
            tree.signable("tp ~ ~", false),
            None,
            "position needs 3 words"
        );
        assert_eq!(tree.signable("nope hi", false), None);
        assert_eq!(
            tree.signable("msg @a[name=x hi", true),
            None,
            "open bracket"
        );
        assert_eq!(tree.signable("", false), None);
    }

    #[test]
    fn malformed_trees_are_refused() {
        assert!(decode(&[], TYPES).is_none());
        // Child index out of range.
        assert!(decode(&packet(&[N::Root(&[3])]), TYPES).is_none());
        // Parser id this protocol doesn't list.
        let unknown = [N::Root(&[1]), N::Arg("x", 99, &[], &[], true)];
        assert!(decode(&packet(&unknown), TYPES).is_none());
        // Truncated properties (an integer range missing its bound).
        let cut = [N::Root(&[1]), N::Arg("x", 3, &[1, 0], &[], true)];
        assert!(decode(&packet(&cut), TYPES).is_none());
    }

    #[test]
    fn a_redirect_loop_ends() {
        // execute run -> root, typed many times, still parses; a self-loop with no
        // executable node ends.
        let tree = vanilla();
        let line = format!("{}say hi", "execute run ".repeat(20));
        assert_eq!(
            tree.signable(&line, false),
            Some(vec![sig("message", "hi")])
        );
        let looped = [N::Root(&[1]), N::Lit("a", &[], false, Some(0))];
        let tree = decode(&packet(&looped), TYPES).unwrap();
        assert_eq!(tree.signable(&"a ".repeat(100), false), None);
    }

    /// Many argument nodes that all lead to each other: the search is cut short by a
    /// budget that counts the candidates tried, not only the calls.
    #[test]
    fn a_wide_hostile_tree_is_given_up_on_quickly() {
        let all: Vec<i32> = (1..=2000).collect();
        let mut nodes = vec![N::Root(&all)];
        for _ in 0..2000 {
            nodes.push(N::Arg("w", 5, &[], &all, false));
        }
        let tree = decode(&packet(&nodes), TYPES).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(tree.signable(&"x ".repeat(30), false), None);
        assert!(
            started.elapsed().as_millis() < 250,
            "{:?}",
            started.elapsed()
        );
    }

    /// The trees vanilla 26.4 sends a non-operator and an operator (captured from a CI
    /// server). The operator's has nearly every argument type in it.
    #[test]
    fn vanillas_own_trees_sign_msg_me_and_teammsg() {
        let types = mvmcc_data::protocol(778).unwrap().argument_types;
        let player = include_bytes!("fixtures/commands-778.bin");
        let operator = include_bytes!("fixtures/commands-778-op.bin");
        let message = |text: &str| Some(vec![sig("message", text)]);
        for (body, selectors) in [(&player[..], false), (&operator[..], true)] {
            let tree = decode(body, types).expect("vanilla tree decodes");
            assert_eq!(
                tree.signable("msg Bob hi there", selectors),
                message("hi there")
            );
            assert_eq!(tree.signable("w Bob hi", selectors), message("hi"));
            assert_eq!(tree.signable("tm go team", selectors), message("go team"));
            assert_eq!(
                tree.signable("me waves", selectors),
                Some(vec![sig("action", "waves")])
            );
            assert_eq!(tree.signable("list", selectors), Some(vec![]));
        }
        let tree = decode(operator, types).expect("operator tree decodes");
        assert_eq!(tree.signable("msg @s hi", true), message("hi"));
        assert_eq!(tree.signable("tp ~ ~1 ~", true), Some(vec![]));
        assert_eq!(tree.signable("say hello", true), message("hello"));
    }
}
