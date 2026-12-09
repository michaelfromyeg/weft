//! `foldFlowLines`: folding long lines at the line width.

use super::{Ctx, LINE_WIDTH, MIN_CONTENT_WIDTH, utf16_len};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fold {
    Flow,
    Block,
    Quoted,
}

pub(super) struct FoldOptions<'a> {
    pub(super) indent_at_start: Option<usize>,
    pub(super) on_overflow: Option<&'a mut bool>,
}

pub(super) fn fold_options<'a>(ctx: &Ctx, is_block: bool) -> FoldOptions<'a> {
    FoldOptions {
        indent_at_start: if is_block {
            Some(utf16_len(&ctx.indent))
        } else {
            ctx.indent_at_start
        },
        on_overflow: None,
    }
}

/// Keep lines within the line width by splitting on single spaces (or, in quoted
/// strings, anywhere, with an escape). A port of the `yaml` package's foldFlowLines.
pub(super) fn fold_flow_lines(text: &str, indent: &str, mode: Fold, opts: FoldOptions) -> String {
    let t: Vec<u16> = text.encode_utf16().collect();
    let indent_len = utf16_len(indent) as isize;
    let line_width = LINE_WIDTH as isize;
    let min_content_width = MIN_CONTENT_WIDTH as isize;
    let end_step = (1 + min_content_width).max(1 + line_width - indent_len);
    if t.len() as isize <= end_step {
        return text.to_string();
    }
    let ch_at = |i: isize| -> Option<u16> {
        if i < 0 {
            None
        } else {
            t.get(i as usize).copied()
        }
    };
    let is = |ch: Option<u16>, c: char| ch == Some(c as u16);
    let mut folds: Vec<isize> = Vec::new();
    let mut escaped_folds: Vec<isize> = Vec::new();
    let mut end = line_width - indent_len;
    if let Some(at_start) = opts.indent_at_start {
        if at_start as isize > line_width - 2.max(min_content_width) {
            folds.push(0);
        } else {
            end = line_width - at_start as isize;
        }
    }
    let mut split: Option<isize> = None;
    let mut prev: Option<u16> = None;
    let mut overflow = false;
    let mut i: isize = -1;
    let mut esc_start: isize = -1;
    let mut esc_end: isize = -1;
    if mode == Fold::Block {
        i = consume_more_indented_lines(&t, i, indent_len);
        if i != -1 {
            end = i + end_step;
        }
    }
    loop {
        i += 1;
        let Some(mut ch) = ch_at(i) else { break };
        if mode == Fold::Quoted && ch == b'\\' as u16 {
            esc_start = i;
            match ch_at(i + 1).map(|u| u as u8 as char) {
                Some('x') => i += 3,
                Some('u') => i += 5,
                Some('U') => i += 9,
                _ => i += 1,
            }
            esc_end = i;
        }
        if ch == b'\n' as u16 {
            if mode == Fold::Block {
                i = consume_more_indented_lines(&t, i, indent_len);
            }
            end = i + indent_len + end_step;
            split = None;
        } else {
            if ch == b' ' as u16
                && prev.is_some()
                && !is(prev, ' ')
                && !is(prev, '\n')
                && !is(prev, '\t')
            {
                // A space between non-spaces can become a newline + indent.
                let next = ch_at(i + 1);
                if next.is_some() && !is(next, ' ') && !is(next, '\n') && !is(next, '\t') {
                    split = Some(i);
                }
            }
            if i >= end {
                if let Some(s) = split.filter(|s| *s != 0) {
                    folds.push(s);
                    end = s + end_step;
                    split = None;
                } else if mode == Fold::Quoted {
                    // White-space collected at the end may stretch past the width.
                    while is(prev, ' ') || is(prev, '\t') {
                        prev = Some(ch);
                        i += 1;
                        ch = ch_at(i).unwrap_or(0);
                        overflow = true;
                    }
                    // Account for a newline escape, but don't break a preceding escape.
                    let j = if i > esc_end + 1 {
                        i - 2
                    } else {
                        esc_start - 1
                    };
                    if escaped_folds.contains(&j) {
                        return text.to_string();
                    }
                    folds.push(j);
                    escaped_folds.push(j);
                    end = j + end_step;
                    split = None;
                } else {
                    overflow = true;
                }
            }
        }
        prev = Some(ch);
    }
    if overflow && let Some(flag) = opts.on_overflow {
        *flag = true;
    }
    if folds.is_empty() {
        return text.to_string();
    }
    let indent16: Vec<u16> = indent.encode_utf16().collect();
    let slice = |a: isize, b: isize| &t[a as usize..(b as usize).min(t.len())];
    let mut res: Vec<u16> = slice(0, folds[0]).to_vec();
    for (k, &fold) in folds.iter().enumerate() {
        let end = folds
            .get(k + 1)
            .copied()
            .filter(|e| *e != 0)
            .unwrap_or(t.len() as isize);
        if fold == 0 {
            res = vec![b'\n' as u16];
            res.extend_from_slice(&indent16);
            res.extend_from_slice(slice(0, end));
        } else {
            if mode == Fold::Quoted && escaped_folds.contains(&fold) {
                res.push(t[fold as usize]);
                res.push(b'\\' as u16);
            }
            res.push(b'\n' as u16);
            res.extend_from_slice(&indent16);
            res.extend_from_slice(slice(fold + 1, end));
        }
    }
    String::from_utf16_lossy(&res)
}

/// Presumes `i + 1` is at the start of a line; returns the index of the last newline
/// in a run of more-indented lines.
fn consume_more_indented_lines(t: &[u16], mut i: isize, indent: isize) -> isize {
    let at = |i: isize| t.get(i as usize).copied();
    let mut end = i;
    let mut start = i + 1;
    let mut ch = at(start);
    while ch == Some(b' ' as u16) || ch == Some(b'\t' as u16) {
        if i < start + indent {
            i += 1;
            ch = at(i);
        } else {
            loop {
                i += 1;
                ch = at(i);
                if ch.is_none() || ch == Some(b'\n' as u16) {
                    break;
                }
            }
            end = i;
            start = i + 1;
            ch = at(start);
        }
    }
    end
}
