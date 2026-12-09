//! Translation lookup and `%s` / `%1$s` placeholder substitution.

use crate::lang;
use crate::style::{extend_spans, push_legacy, push_span, Style};
use crate::Span;

pub(crate) fn translate_spans(
    key: &str,
    fallback: Option<&str>,
    args: &[Vec<Span>],
    style: &Style,
    out: &mut Vec<Span>,
) {
    let found = lang::lookup(key);
    let pattern = found.as_deref().or(fallback);
    match pattern {
        Some(pattern) => apply_spans(pattern, args, style, out),
        // Unknown key that looks like a format string: format it, as vanilla does.
        None if key.contains('%') => apply_spans(key, args, style, out),
        None if args.is_empty() => push_legacy(out, key, style),
        None => {
            push_legacy(out, key, style);
            push_span(out, ": ", style);
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    push_span(out, ", ", style);
                }
                extend_spans(out, arg);
            }
        }
    }
}

pub(crate) fn apply_spans(pattern: &str, args: &[Vec<Span>], style: &Style, out: &mut Vec<Span>) {
    apply_spans_marked(pattern, args, style, out, None);
}

/// Like `apply_spans`, and also returns where argument `mark` landed in the plain text
/// (byte range), the first time the pattern uses it.
pub(crate) fn apply_spans_marked(
    pattern: &str,
    args: &[Vec<Span>],
    style: &Style,
    out: &mut Vec<Span>,
    mark: Option<usize>,
) -> Option<std::ops::Range<usize>> {
    let plain_len = |out: &Vec<Span>| out.iter().map(|s| s.text.len()).sum::<usize>();
    let mut marked = None;
    let bytes = pattern.as_bytes();
    let mut i = 0;
    let mut auto = 0usize;
    let mut literal = String::new();
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let ch = pattern[i..].chars().next().unwrap();
            literal.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if bytes.get(i + 1) == Some(&b'%') {
            literal.push('%');
            i += 2;
            continue;
        }
        let mut j = i + 1;
        let digits = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        let (index, spec) = if j > digits && bytes.get(j) == Some(&b'$') {
            let n = pattern[digits..j].parse::<usize>().unwrap_or(1);
            (n.saturating_sub(1), j + 1)
        } else {
            let n = auto;
            auto += 1;
            (n, i + 1)
        };
        if matches!(bytes.get(spec), Some(b's' | b'd')) {
            if !literal.is_empty() {
                push_legacy(out, &literal, style);
                literal.clear();
            }
            if let Some(arg) = args.get(index) {
                let first = marked.is_none() && mark == Some(index);
                let before = if first { plain_len(out) } else { 0 };
                extend_spans(out, arg);
                if first {
                    marked = Some(before..plain_len(out));
                }
            }
            i = spec + 1;
        } else {
            literal.push('%');
            i += 1;
        }
    }
    if !literal.is_empty() {
        push_legacy(out, &literal, style);
    }
    marked
}
