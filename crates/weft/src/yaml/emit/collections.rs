//! Block and flow collections, and the pairs in them.

use serde_json::Value;

use super::{
    Ctx, Flags, INDENT_STEP, LINE_WIDTH, comment_string, indent_comment, line_comment,
    stringify_node, strip_leading_newlines, utf16_len,
};
use crate::yaml::doc::{Kind, Node, Pair, Scalar, ScalarType, ScalarValue};

#[derive(Clone, Copy)]
pub(super) enum Item<'a> {
    Node(&'a Node),
    Pair(&'a Pair),
}

impl<'a> Item<'a> {
    /// The node whose `spaceBefore` and `commentBefore` go before the item.
    fn lead(&self) -> Option<&'a Node> {
        match self {
            Item::Node(n) => Some(n),
            Item::Pair(p) => (!p.bare_key).then_some(&p.key),
        }
    }

    fn stringify(&self, ctx: &mut Ctx, flags: &mut Flags) -> String {
        match self {
            Item::Node(n) => stringify_node(n, ctx, flags),
            Item::Pair(p) => stringify_pair(p, ctx, flags),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collection(
    items: &[Item],
    comment: &str,
    flow: bool,
    ctx: &Ctx,
    flow_chars: (&str, &str),
    block_item_prefix: &str,
    item_indent: String,
    flags: &mut Flags,
) -> String {
    if ctx.in_flow.unwrap_or(flow) {
        flow_collection(items, ctx, flow_chars, item_indent)
    } else {
        block_collection(
            items,
            comment,
            ctx,
            flow_chars,
            block_item_prefix,
            item_indent,
            flags,
        )
    }
}

fn add_comment_before(indent: &str, lines: &mut Vec<String>, comment: &str, chomp_keep: bool) {
    let comment = if chomp_keep {
        strip_leading_newlines(comment)
    } else {
        comment
    };
    if !comment.is_empty() {
        let ic = indent_comment(&comment_string(comment), indent);
        lines.push(ic.trim_start().to_string());
    }
}

fn block_collection(
    items: &[Item],
    comment: &str,
    ctx: &Ctx,
    flow_chars: (&str, &str),
    block_item_prefix: &str,
    item_indent: String,
    flags: &mut Flags,
) -> String {
    let indent = &ctx.indent;
    // One context for all items, as in the package: an item's anchor moves
    // `indentAtStart` for the items after it.
    let mut item_ctx = Ctx {
        indent: item_indent.clone(),
        ..ctx.clone()
    };
    let mut chomp_keep = false;
    let mut lines: Vec<String> = Vec::new();
    for item in items {
        let mut item_comment = String::new();
        if let Some(lead) = item.lead() {
            if !chomp_keep && lead.space_before {
                lines.push(String::new());
            }
            add_comment_before(indent, &mut lines, &lead.comment_before, chomp_keep);
            if let Item::Node(n) = item {
                item_comment = n.comment.clone();
            }
        }
        let mut item_flags = Flags::default();
        let mut s = item.stringify(&mut item_ctx, &mut item_flags);
        if item_flags.comment {
            item_comment.clear();
        }
        chomp_keep = item_flags.chomp_keep;
        if !item_comment.is_empty() {
            s.push_str(&line_comment(
                &s,
                &item_indent,
                &comment_string(&item_comment),
            ));
        }
        if chomp_keep && !item_comment.is_empty() {
            chomp_keep = false;
        }
        lines.push(format!("{block_item_prefix}{s}"));
    }
    let mut out = if lines.is_empty() {
        format!("{}{}", flow_chars.0, flow_chars.1)
    } else {
        let mut out = lines[0].clone();
        for line in &lines[1..] {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push('\n');
                out.push_str(indent);
                out.push_str(line);
            }
        }
        out
    };
    if !comment.is_empty() {
        out.push('\n');
        out.push_str(&indent_comment(&comment_string(comment), indent));
        flags.comment = true;
    } else if chomp_keep {
        flags.chomp_keep = true;
    }
    out
}

fn flow_collection(
    items: &[Item],
    ctx: &Ctx,
    flow_chars: (&str, &str),
    item_indent: String,
) -> String {
    let indent = &ctx.indent;
    let item_indent = format!("{item_indent}{INDENT_STEP}");
    let mut item_ctx = Ctx {
        indent: item_indent.clone(),
        in_flow: Some(true),
        ..ctx.clone()
    };
    let mut req_newline = false;
    let mut lines_at_value = 0;
    let mut lines: Vec<String> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let mut comment = String::new();
        match item {
            Item::Node(n) => {
                if n.space_before {
                    lines.push(String::new());
                }
                add_comment_before(indent, &mut lines, &n.comment_before, false);
                comment = n.comment.clone();
            }
            Item::Pair(p) => {
                let ik = (!p.bare_key).then_some(&p.key);
                if let Some(ik) = ik {
                    if ik.space_before {
                        lines.push(String::new());
                    }
                    add_comment_before(indent, &mut lines, &ik.comment_before, false);
                    if !ik.comment.is_empty() {
                        req_newline = true;
                    }
                }
                match &p.value {
                    Some(iv) => {
                        comment = iv.comment.clone();
                        if !iv.comment_before.is_empty() {
                            req_newline = true;
                        }
                    }
                    None => {
                        if let Some(ik) = ik.filter(|k| !k.comment.is_empty()) {
                            comment = ik.comment.clone();
                        }
                    }
                }
            }
        }
        if !comment.is_empty() {
            req_newline = true;
        }
        let mut item_flags = Flags::default();
        let mut s = item.stringify(&mut item_ctx, &mut item_flags);
        if item_flags.comment {
            comment.clear();
        }
        req_newline = req_newline || lines.len() > lines_at_value || s.contains('\n');
        if i < items.len() - 1 {
            s.push(',');
        }
        if !comment.is_empty() {
            s.push_str(&line_comment(&s, &item_indent, &comment_string(&comment)));
        }
        lines.push(s);
        lines_at_value = lines.len();
    }
    let (start, end) = flow_chars;
    if lines.is_empty() {
        return format!("{start}{end}");
    }
    if !req_newline {
        let len = lines.iter().map(|l| utf16_len(l) + 2).sum::<usize>() + 2;
        req_newline = len > LINE_WIDTH;
    }
    if req_newline {
        let mut out = start.to_string();
        for line in &lines {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push_str(&format!("\n{INDENT_STEP}{indent}{line}"));
            }
        }
        format!("{out}\n{indent}{end}")
    } else {
        format!("{start} {} {end}", lines.join(" "))
    }
}

/// `stringifyPair`.
fn stringify_pair(pair: &Pair, parent: &Ctx, flags: &mut Flags) -> String {
    let key = &pair.key;
    let value = pair.value.as_ref();
    let mut key_comment = if pair.bare_key {
        ""
    } else {
        key.comment.as_str()
    };
    let key_is_empty_bare = pair.bare_key
        && matches!(&key.kind, Kind::Scalar(Scalar { value: ScalarValue::String(s), .. }) if s.is_empty());
    let mut explicit_key = key_is_empty_bare
        || (!key_comment.is_empty() && value.is_none() && !parent.in_flow())
        || key.is_collection()
        || match &key.kind {
            Kind::Scalar(s) => matches!(
                s.ty,
                Some(ScalarType::BlockFolded | ScalarType::BlockLiteral)
            ),
            _ => !pair.bare_key,
        };
    let mut ctx = Ctx {
        all_null_values: false,
        implicit_key: !explicit_key && !parent.all_null_values,
        indent: format!("{}{INDENT_STEP}", parent.indent),
        ..parent.clone()
    };
    let mut key_flags = Flags::default();
    let mut s = if pair.bare_key {
        // A plain string key is stringified as a fresh node.
        let fresh = Node::from_value(&match &key.kind {
            Kind::Scalar(Scalar {
                value: ScalarValue::String(s),
                ..
            }) => Value::String(s.clone()),
            _ => Value::Null,
        });
        stringify_node(&fresh, &mut ctx, &mut key_flags)
    } else {
        stringify_node(key, &mut ctx, &mut key_flags)
    };
    let key_comment_done = key_flags.comment;
    if !explicit_key && !ctx.in_flow() && utf16_len(&s) > 1024 {
        explicit_key = true;
    }
    if ctx.in_flow() {
        if parent.all_null_values || value.is_none() {
            if key_comment_done {
                flags.comment = true;
            }
            return if s.is_empty() {
                "?".into()
            } else if explicit_key {
                format!("? {s}")
            } else {
                s
            };
        }
    } else if parent.all_null_values || (value.is_none() && explicit_key) {
        s = format!("? {s}");
        if !key_comment.is_empty() && !key_comment_done {
            s.push_str(&line_comment(&s, &ctx.indent, &comment_string(key_comment)));
        } else if key_flags.chomp_keep {
            flags.chomp_keep = true;
        }
        return s;
    }
    if key_comment_done {
        key_comment = "";
    }
    if explicit_key {
        if !key_comment.is_empty() {
            s.push_str(&line_comment(&s, &ctx.indent, &comment_string(key_comment)));
        }
        s = format!("? {s}\n{}:", parent.indent);
    } else {
        s.push(':');
        if !key_comment.is_empty() {
            s.push_str(&line_comment(&s, &ctx.indent, &comment_string(key_comment)));
        }
    }
    let (vsb, vcb, value_comment) = match value {
        Some(v) => (
            v.space_before,
            v.comment_before.as_str(),
            v.comment.as_str(),
        ),
        None => (false, "", ""),
    };
    ctx.implicit_key = false;
    let value_is_scalar = match value {
        Some(v) => matches!(v.kind, Kind::Scalar(_)),
        None => false,
    };
    if !explicit_key && key_comment.is_empty() && value_is_scalar {
        ctx.indent_at_start = Some(utf16_len(&s) + 1);
    }
    let null = Node::from_value(&Value::Null);
    let value_node = value.unwrap_or(&null);
    let mut value_flags = Flags::default();
    let value_str = stringify_node(value_node, &mut ctx, &mut value_flags);
    let mut ws = " ".to_string();
    if !key_comment.is_empty() || vsb || !vcb.is_empty() {
        ws = if vsb { "\n".into() } else { String::new() };
        if !vcb.is_empty() {
            ws.push('\n');
            ws.push_str(&indent_comment(&comment_string(vcb), &ctx.indent));
        }
        if value_str.is_empty() && !ctx.in_flow() {
            if ws == "\n" && !value_comment.is_empty() {
                ws = "\n\n".into();
            }
        } else {
            ws.push('\n');
            ws.push_str(&ctx.indent);
        }
    } else if !explicit_key && value_node.is_collection() {
        let empty = match &value_node.kind {
            Kind::Map(m) => m.items.is_empty(),
            Kind::Seq(q) => q.items.is_empty(),
            _ => false,
        };
        let value_flow = match &value_node.kind {
            Kind::Map(m) => m.flow,
            Kind::Seq(q) => q.flow,
            _ => false,
        };
        let nl0 = value_str.find('\n');
        let flow = ctx.in_flow.unwrap_or(value_flow || empty);
        if nl0.is_some() || !flow {
            let mut has_props_line = false;
            if let Some(nl0) = nl0
                && (value_str.starts_with('&') || value_str.starts_with('!'))
            {
                let mut sp0 = value_str.find(' ');
                if value_str.starts_with('&')
                    && let Some(sp) = sp0
                    && sp < nl0
                    && value_str[sp + 1..].starts_with('!')
                {
                    sp0 = value_str[sp + 1..].find(' ').map(|i| i + sp + 1);
                }
                if sp0.is_none_or(|sp| nl0 < sp) {
                    has_props_line = true;
                }
            }
            if !has_props_line {
                ws = format!("\n{}", ctx.indent);
            }
        }
    } else if value_str.is_empty() || value_str.starts_with('\n') {
        ws = String::new();
    }
    s.push_str(&ws);
    s.push_str(&value_str);
    if ctx.in_flow() {
        if value_flags.comment {
            flags.comment = true;
        }
    } else if !value_comment.is_empty() && !value_flags.comment {
        s.push_str(&line_comment(
            &s,
            &ctx.indent,
            &comment_string(value_comment),
        ));
    } else if value_flags.chomp_keep {
        flags.chomp_keep = true;
    }
    s
}
