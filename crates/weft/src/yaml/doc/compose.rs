//! `compose/*`: the document model from the CST.

use super::scalar::{compose_scalar, plain_scalar};
use super::{Document, Kind, Node, Pair, Res, Unsupported, YamlMap, YamlSeq, unsupported};
use crate::yaml::cst::{self, SourceToken, Token, Tt};

/// `parseDocument(src)`: the document model of one YAML document.
pub fn parse_document(src: &str) -> Res<Document> {
    let tokens = cst::parse(src).map_err(|e| Unsupported(e.0))?;
    let mut prelude: Vec<&str> = Vec::new();
    let mut doc: Option<Document> = None;
    for token in &tokens {
        match token {
            Token::Directive => return unsupported("directives"),
            Token::Document { .. } => {
                if doc.is_some() {
                    return unsupported("several documents");
                }
                let mut d = compose_doc(token)?;
                decorate(&mut d, &prelude, false);
                prelude.clear();
                doc = Some(d);
            }
            Token::Stream(t) => match t.ty {
                Tt::ByteOrderMark | Tt::Space => {}
                Tt::Comment | Tt::Newline => prelude.push(t.source),
                _ => return unsupported("an unexpected token"),
            },
            Token::DocEnd { end } => {
                let Some(d) = doc.as_mut() else {
                    return unsupported("a document end without a document");
                };
                d.doc_end = true;
                let comment = resolve_end(end.as_deref())?;
                decorate(d, &prelude, true);
                prelude.clear();
                if !comment.is_empty() {
                    d.comment = if d.comment.is_empty() {
                        comment
                    } else {
                        format!("{}\n{comment}", d.comment)
                    };
                }
            }
            _ => return unsupported("an unexpected token"),
        }
    }
    Ok(match doc {
        Some(mut d) => {
            decorate(&mut d, &prelude, true);
            d
        }
        None => {
            let mut d = Document::default();
            decorate(&mut d, &prelude, false);
            d
        }
    })
}

/// `parsePrelude`: the comment lines before (or after) a document, and whether a blank
/// line follows them.
fn parse_prelude(prelude: &[&str]) -> (String, bool) {
    let mut comment = String::new();
    let mut at_comment = false;
    let mut after_empty_line = false;
    for source in prelude {
        if let Some(text) = source.strip_prefix('#') {
            if !comment.is_empty() {
                comment.push_str(if after_empty_line { "\n\n" } else { "\n" });
            }
            comment.push_str(if text.is_empty() { " " } else { text });
            at_comment = true;
            after_empty_line = false;
        } else {
            if !at_comment {
                after_empty_line = true;
            }
            at_comment = false;
        }
    }
    (comment, after_empty_line)
}

fn prepend(comment: &str, before: &mut String) {
    *before = if before.is_empty() {
        comment.to_string()
    } else {
        format!("{comment}\n{before}")
    };
}

fn decorate(doc: &mut Document, prelude: &[&str], after_doc: bool) {
    let (comment, after_empty_line) = parse_prelude(prelude);
    if comment.is_empty() {
        return;
    }
    if after_doc {
        doc.comment = if doc.comment.is_empty() {
            comment
        } else {
            format!("{}\n{comment}", doc.comment)
        };
        return;
    }
    let to_document = after_empty_line || doc.doc_start;
    let Some(dc) = doc.contents.as_mut().filter(|_| !to_document) else {
        doc.comment_before = comment;
        return;
    };
    match &mut dc.kind {
        Kind::Map(map) if !map.flow && !map.items.is_empty() => {
            prepend(&comment, &mut map.items[0].key.comment_before)
        }
        Kind::Seq(seq) if !seq.flow && !seq.items.is_empty() => {
            prepend(&comment, &mut seq.items[0].comment_before)
        }
        _ => prepend(&comment, &mut dc.comment_before),
    }
}

fn compose_doc(token: &Token) -> Res<Document> {
    let Token::Document { start, value, end } = token else {
        unreachable!()
    };
    let props = resolve_props(start, Tt::DocStart, true, false)?;
    let mut doc = Document {
        doc_start: props.found,
        ..Default::default()
    };
    doc.contents = Some(match value {
        Some(v) => compose_node(v, &props)?,
        None => compose_empty_node(&props),
    });
    doc.comment = resolve_end(end.as_deref())?;
    Ok(doc)
}

/// What `resolveProps` finds in the tokens before a node.
#[derive(Default)]
struct Props {
    found: bool,
    space_before: bool,
    comment: String,
    anchor: Option<String>,
}

fn resolve_props(
    tokens: &[SourceToken],
    indicator: Tt,
    start_on_newline: bool,
    flow: bool,
) -> Res<Props> {
    let mut props = Props::default();
    let mut at_newline = start_on_newline;
    let mut comment_sep = String::new();
    for token in tokens {
        match token.ty {
            Tt::Space => {}
            Tt::Comment => {
                let cb = match &token.source[1..] {
                    "" => " ",
                    text => text,
                };
                if props.comment.is_empty() {
                    props.comment = cb.to_string();
                } else {
                    props.comment.push_str(&comment_sep);
                    props.comment.push_str(cb);
                }
                comment_sep.clear();
                at_newline = false;
            }
            Tt::Newline => {
                if at_newline {
                    if !props.comment.is_empty() {
                        props.comment.push_str(token.source);
                    } else if !props.found || indicator != Tt::SeqItemInd {
                        props.space_before = true;
                    }
                } else {
                    comment_sep.push_str(token.source);
                }
                at_newline = true;
            }
            Tt::Anchor => {
                props.anchor = Some(token.source[1..].to_string());
                at_newline = false;
            }
            Tt::Tag => return unsupported("tags"),
            ty if ty == indicator => {
                props.found = true;
                at_newline = indicator == Tt::SeqItemInd || indicator == Tt::ExplicitKeyInd;
            }
            Tt::Comma if flow => at_newline = false,
            _ => return unsupported("an unexpected token"),
        }
    }
    Ok(props)
}

/// `resolveEnd`: the comment after a node on its line (and the lines that follow).
pub(super) fn resolve_end(end: Option<&[SourceToken]>) -> Res<String> {
    let mut comment = String::new();
    let mut sep = String::new();
    for token in end.unwrap_or_default() {
        match token.ty {
            Tt::Space => {}
            Tt::Comment => {
                let cb = match &token.source[1..] {
                    "" => " ",
                    text => text,
                };
                if comment.is_empty() {
                    comment = cb.to_string();
                } else {
                    comment.push_str(&sep);
                    comment.push_str(cb);
                }
                sep.clear();
            }
            Tt::Newline => {
                if !comment.is_empty() {
                    sep.push_str(token.source);
                }
            }
            _ => return unsupported("an unexpected token at a node's end"),
        }
    }
    Ok(comment)
}

fn compose_node(token: &Token, props: &Props) -> Res<Node> {
    let mut node = match token {
        Token::FlowScalar {
            ty: Tt::Alias,
            source,
            end,
            ..
        } => {
            if props.anchor.is_some() {
                return unsupported("an alias with an anchor");
            }
            let mut node = Node::new(Kind::Alias(source[1..].to_string()));
            node.comment = resolve_end(end.as_deref())?;
            node
        }
        Token::FlowScalar { .. } | Token::BlockScalar { .. } => compose_scalar(token)?,
        Token::BlockMap { items, .. } => resolve_block_map(items)?,
        Token::BlockSeq { items, .. } => resolve_block_seq(items)?,
        Token::FlowCollection {
            start, items, end, ..
        } => resolve_flow_collection(start.ty == Tt::FlowMapStart, items, end)?,
        _ => return unsupported("an unexpected token"),
    };
    if let Some(anchor) = &props.anchor {
        node.anchor = anchor.clone();
    }
    if props.space_before {
        node.space_before = true;
    }
    if !props.comment.is_empty() {
        let empty_plain = matches!(
            token,
            Token::FlowScalar {
                ty: Tt::Scalar,
                source: "",
                ..
            }
        );
        if empty_plain {
            node.comment = props.comment.clone();
        } else {
            node.comment_before = props.comment.clone();
        }
    }
    Ok(node)
}

fn compose_empty_node(props: &Props) -> Node {
    let mut node = plain_scalar("");
    if let Some(anchor) = &props.anchor {
        node.anchor = anchor.clone();
    }
    if props.space_before {
        node.space_before = true;
    }
    if !props.comment.is_empty() {
        node.comment = props.comment.clone();
    }
    node
}

fn is_key_token_supported(key: &Token) -> bool {
    matches!(key, Token::FlowScalar { ty, .. } if *ty != Tt::Alias)
        || matches!(key, Token::BlockScalar { .. })
}

fn resolve_block_map(items: &[cst::Item]) -> Res<Node> {
    let mut map = YamlMap::default();
    let mut map_comment = String::new();
    for item in items {
        let key_props = resolve_props(&item.start, Tt::ExplicitKeyInd, true, false)?;
        let implicit_key = !key_props.found;
        if implicit_key && key_props.anchor.is_none() && item.sep.is_none() {
            if !key_props.comment.is_empty() {
                if map_comment.is_empty() {
                    map_comment = key_props.comment;
                } else {
                    map_comment.push('\n');
                    map_comment.push_str(&key_props.comment);
                }
            }
            continue;
        }
        let key_node = match item.key.as_deref() {
            Some(key) if is_key_token_supported(key) => compose_node(key, &key_props)?,
            Some(_) => return unsupported("a key that is a collection or an alias"),
            None => compose_empty_node(&key_props),
        };
        let starts_on_newline =
            matches!(item.key.as_deref(), None | Some(Token::BlockScalar { .. }));
        let sep = item.sep.as_deref().unwrap_or_default();
        let value_props = resolve_props(sep, Tt::MapValueInd, starts_on_newline, false)?;
        let mut key_node = key_node;
        let value = if value_props.found {
            Some(match item.value.as_deref() {
                Some(v) => compose_node(v, &value_props)?,
                None => compose_empty_node(&value_props),
            })
        } else {
            if !value_props.comment.is_empty() {
                append_line(&mut key_node.comment, &value_props.comment);
            }
            None
        };
        map.items.push(Pair {
            key: key_node,
            value,
            bare_key: false,
        });
    }
    let mut node = Node::new(Kind::Map(map));
    node.comment = map_comment;
    Ok(node)
}

fn append_line(target: &mut String, line: &str) {
    if target.is_empty() {
        *target = line.to_string();
    } else {
        target.push('\n');
        target.push_str(line);
    }
}

fn resolve_block_seq(items: &[cst::Item]) -> Res<Node> {
    let mut seq = YamlSeq::default();
    let mut seq_comment = String::new();
    for item in items {
        let props = resolve_props(&item.start, Tt::SeqItemInd, true, false)?;
        if !props.found {
            if props.anchor.is_some() || item.value.is_some() {
                return unsupported("a sequence item without -");
            }
            if !props.comment.is_empty() {
                seq_comment = props.comment;
            }
            continue;
        }
        seq.items.push(match item.value.as_deref() {
            Some(v) => compose_node(v, &props)?,
            None => compose_empty_node(&props),
        });
    }
    let mut node = Node::new(Kind::Seq(seq));
    node.comment = seq_comment;
    Ok(node)
}

fn resolve_flow_collection(is_map: bool, items: &[cst::Item], end: &[SourceToken]) -> Res<Node> {
    let mut map_items: Vec<Pair> = Vec::new();
    let mut seq_items: Vec<Node> = Vec::new();
    let mut coll_comment = String::new();
    for (i, item) in items.iter().enumerate() {
        let mut props = resolve_props(&item.start, Tt::ExplicitKeyInd, false, true)?;
        if !props.found && props.anchor.is_none() && item.sep.is_none() && item.value.is_none() {
            if !props.comment.is_empty() {
                append_line(&mut coll_comment, &props.comment);
            }
            continue;
        }
        if i > 0 && !props.comment.is_empty() {
            // A comment right after the comma belongs to the previous item.
            let mut prev_item_comment = "";
            for st in &item.start {
                match st.ty {
                    Tt::Comma | Tt::Space => {}
                    Tt::Comment => {
                        prev_item_comment = &st.source[1..];
                        break;
                    }
                    _ => break,
                }
            }
            if !prev_item_comment.is_empty() {
                let prev = if is_map {
                    map_items
                        .last_mut()
                        .map(|p| p.value.as_mut().unwrap_or(&mut p.key))
                } else {
                    seq_items.last_mut()
                };
                if let Some(prev) = prev {
                    append_line(&mut prev.comment, prev_item_comment);
                }
                props.comment = props
                    .comment
                    .get(prev_item_comment.len() + 1..)
                    .unwrap_or("")
                    .to_string();
            }
        }
        if !is_map && item.sep.is_none() && !props.found {
            let node = match item.value.as_deref() {
                Some(v) => compose_node(v, &props)?,
                None => compose_empty_node(&props),
            };
            seq_items.push(node);
            continue;
        }
        let mut key_node = match item.key.as_deref() {
            Some(key) if is_key_token_supported(key) => compose_node(key, &props)?,
            Some(_) => return unsupported("a key that is a collection or an alias"),
            None => compose_empty_node(&props),
        };
        let sep = item.sep.as_deref().unwrap_or_default();
        let value_props = resolve_props(sep, Tt::MapValueInd, false, true)?;
        let value = match item.value.as_deref() {
            Some(v) => Some(compose_node(v, &value_props)?),
            None if value_props.found => Some(compose_empty_node(&value_props)),
            None => {
                if !value_props.comment.is_empty() {
                    append_line(&mut key_node.comment, &value_props.comment);
                }
                None
            }
        };
        let pair = Pair {
            key: key_node,
            value,
            bare_key: false,
        };
        if is_map {
            map_items.push(pair);
        } else {
            seq_items.push(Node::new(Kind::Map(YamlMap {
                items: vec![pair],
                flow: true,
            })));
        }
    }
    let close = if is_map { "}" } else { "]" };
    let (ce, ee) = match end.split_first() {
        Some((ce, ee)) if ce.source == close => (Some(ce), ee),
        _ => return unsupported("an unterminated flow collection"),
    };
    debug_assert!(ce.is_some());
    if !ee.is_empty() {
        let comment = resolve_end(Some(ee))?;
        if !comment.is_empty() {
            append_line(&mut coll_comment, &comment);
        }
    }
    let kind = if is_map {
        Kind::Map(YamlMap {
            items: map_items,
            flow: true,
        })
    } else {
        Kind::Seq(YamlSeq {
            items: seq_items,
            flow: true,
        })
    };
    let mut node = Node::new(kind);
    node.comment = coll_comment;
    Ok(node)
}
