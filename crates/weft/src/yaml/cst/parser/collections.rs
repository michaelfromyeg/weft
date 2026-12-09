//! The parser states for block maps, block sequences and flow collections.

use super::{
    Parser, Res, error, first_key_start_props, fix_flow_seq_items, includes_token, prev_props,
};
use crate::yaml::cst::{Item, Token, Tt};

impl<'a> Parser<'a> {
    pub(super) fn block_map(&mut self, mut map: Token<'a>) -> Res<()> {
        let tok = self.source_token();
        let Token::BlockMap {
            indent: map_indent,
            items,
        } = &mut map
        else {
            unreachable!()
        };
        let map_indent = *map_indent;
        let n_items = items.len();
        match self.ty {
            Tt::Newline => {
                self.on_key_line = false;
                let it = items.last_mut().expect("a block map has items");
                if let Some(value) = it.value.as_deref_mut() {
                    match value.end_array() {
                        Some(end) if end.last().is_some_and(|t| t.ty == Tt::Comment) => {
                            end.push(tok)
                        }
                        _ => items.push(Item::start(vec![tok])),
                    }
                } else if let Some(sep) = &mut it.sep {
                    sep.push(tok);
                } else {
                    it.start.push(tok);
                }
                self.stack.push(map);
                return Ok(());
            }
            Tt::Space | Tt::Comment => {
                let it = items.last_mut().expect("a block map has items");
                if it.value.is_some() {
                    items.push(Item::start(vec![tok]));
                } else if let Some(sep) = &mut it.sep {
                    sep.push(tok);
                } else {
                    if self.at_indented_comment(&it.start, map_indent) && n_items >= 2 {
                        let start = std::mem::take(&mut it.start);
                        let prev = &mut items[n_items - 2];
                        if let Some(end) = prev.value.as_deref_mut().and_then(Token::end_array) {
                            end.extend(start);
                            end.push(tok);
                            items.pop();
                            self.stack.push(map);
                            return Ok(());
                        }
                        items[n_items - 1].start = start;
                    }
                    items
                        .last_mut()
                        .expect("a block map has items")
                        .start
                        .push(tok);
                }
                self.stack.push(map);
                return Ok(());
            }
            _ => {}
        }
        if self.indent >= map_indent {
            let at_map_indent = !self.on_key_line && self.indent == map_indent;
            let it = items.last_mut().expect("a block map has items");
            let at_next_item =
                at_map_indent && (it.sep.is_some() || it.explicit_key) && self.ty != Tt::SeqItemInd;
            // For empty nodes, assign newline-separated not indented empty tokens to
            // the following node.
            let mut start = Vec::new();
            if at_next_item
                && it.value.is_none()
                && let Some(sep) = &mut it.sep
            {
                let mut nl: Vec<usize> = Vec::new();
                for (i, st) in sep.iter().enumerate() {
                    match st.ty {
                        Tt::Newline => nl.push(i),
                        Tt::Space => {}
                        Tt::Comment => {
                            if st.indent > map_indent {
                                nl.clear();
                            }
                        }
                        _ => nl.clear(),
                    }
                }
                if nl.len() >= 2 {
                    start = sep.split_off(nl[1]);
                }
            }
            match self.ty {
                Tt::Anchor | Tt::Tag => {
                    if at_next_item || it.value.is_some() {
                        start.push(tok);
                        items.push(Item::start(start));
                        self.on_key_line = true;
                    } else if let Some(sep) = &mut it.sep {
                        sep.push(tok);
                    } else {
                        it.start.push(tok);
                    }
                    self.stack.push(map);
                    return Ok(());
                }
                Tt::ExplicitKeyInd => {
                    if it.sep.is_none() && !it.explicit_key {
                        it.start.push(tok);
                        it.explicit_key = true;
                        self.stack.push(map);
                    } else if at_next_item || it.value.is_some() {
                        start.push(tok);
                        items.push(Item {
                            start,
                            explicit_key: true,
                            ..Default::default()
                        });
                        self.stack.push(map);
                    } else {
                        self.stack.push(map);
                        self.stack.push(Token::BlockMap {
                            indent: self.indent,
                            items: vec![Item {
                                start: vec![tok],
                                explicit_key: true,
                                ..Default::default()
                            }],
                        });
                    }
                    self.on_key_line = true;
                    return Ok(());
                }
                Tt::MapValueInd => {
                    let mut nested = None;
                    if it.explicit_key {
                        if it.sep.is_none() {
                            if includes_token(&it.start, Tt::Newline) {
                                it.key = None;
                                it.sep = Some(vec![tok]);
                            } else {
                                let start = first_key_start_props(Some(&mut it.start));
                                nested = Some(Item::key(start, None, vec![tok]));
                            }
                        } else if it.value.is_some() {
                            items.push(Item::key(Vec::new(), None, vec![tok]));
                        } else if includes_token(it.sep.as_ref().unwrap(), Tt::MapValueInd) {
                            nested = Some(Item::key(start, None, vec![tok]));
                        } else if it.key.as_ref().is_some_and(|k| k.is_flow_token())
                            && !includes_token(it.sep.as_ref().unwrap(), Tt::Newline)
                        {
                            let start = first_key_start_props(Some(&mut it.start));
                            let key = it.key.take();
                            let mut sep = it.sep.take().unwrap_or_default();
                            sep.push(tok);
                            nested = Some(Item {
                                start,
                                key,
                                sep: Some(sep),
                                ..Default::default()
                            });
                        } else if !start.is_empty() {
                            // Not actually at the next item.
                            let sep = it.sep.as_mut().unwrap();
                            sep.extend(start);
                            sep.push(tok);
                        } else {
                            it.sep.as_mut().unwrap().push(tok);
                        }
                    } else if it.sep.is_none() {
                        it.key = None;
                        it.sep = Some(vec![tok]);
                    } else if it.value.is_some() || at_next_item {
                        items.push(Item::key(start, None, vec![tok]));
                    } else if includes_token(it.sep.as_ref().unwrap(), Tt::MapValueInd) {
                        nested = Some(Item::key(Vec::new(), None, vec![tok]));
                    } else {
                        it.sep.as_mut().unwrap().push(tok);
                    }
                    self.stack.push(map);
                    if let Some(item) = nested {
                        self.stack.push(Token::BlockMap {
                            indent: self.indent,
                            items: vec![item],
                        });
                    }
                    self.on_key_line = true;
                    return Ok(());
                }
                Tt::Alias | Tt::Scalar | Tt::SingleQuotedScalar | Tt::DoubleQuotedScalar => {
                    let fs = self.flow_scalar();
                    if at_next_item || it.value.is_some() {
                        items.push(Item::key(start, Some(fs), Vec::new()));
                        self.on_key_line = true;
                        self.stack.push(map);
                    } else if it.sep.is_some() {
                        self.stack.push(map);
                        self.stack.push(fs);
                    } else {
                        it.key = Some(Box::new(fs));
                        it.sep = Some(Vec::new());
                        self.on_key_line = true;
                        self.stack.push(map);
                    }
                    return Ok(());
                }
                _ => {
                    let explicit_key = it.explicit_key;
                    let sep_without_newline = it
                        .sep
                        .as_ref()
                        .is_some_and(|s| !includes_token(s, Tt::Newline));
                    if let Some(bv) = self.start_block_value(&mut map) {
                        if matches!(bv, Token::BlockSeq { .. }) {
                            if !explicit_key && sep_without_newline {
                                return error("Unexpected block-seq-ind on same line with key");
                            }
                        } else if at_map_indent && let Token::BlockMap { items, .. } = &mut map {
                            items.push(Item::start(start));
                        }
                        self.stack.push(map);
                        self.stack.push(bv);
                        return Ok(());
                    }
                }
            }
        }
        self.attach(map)?;
        self.step()
    }

    pub(super) fn block_sequence(&mut self, mut seq: Token<'a>) -> Res<()> {
        let tok = self.source_token();
        let Token::BlockSeq {
            indent: seq_indent,
            items,
        } = &mut seq
        else {
            unreachable!()
        };
        let seq_indent = *seq_indent;
        let n_items = items.len();
        let it = items.last_mut().expect("a block sequence has items");
        match self.ty {
            Tt::Newline => {
                if let Some(value) = it.value.as_deref_mut() {
                    match value.end_array() {
                        Some(end) if end.last().is_some_and(|t| t.ty == Tt::Comment) => {
                            end.push(tok)
                        }
                        _ => items.push(Item::start(vec![tok])),
                    }
                } else {
                    it.start.push(tok);
                }
                self.stack.push(seq);
                return Ok(());
            }
            Tt::Space | Tt::Comment => {
                if it.value.is_some() {
                    items.push(Item::start(vec![tok]));
                } else {
                    if self.at_indented_comment(&it.start, seq_indent) && n_items >= 2 {
                        let start = std::mem::take(&mut it.start);
                        let prev = &mut items[n_items - 2];
                        if let Some(end) = prev.value.as_deref_mut().and_then(Token::end_array) {
                            end.extend(start);
                            end.push(tok);
                            items.pop();
                            self.stack.push(seq);
                            return Ok(());
                        }
                        items[n_items - 1].start = start;
                    }
                    items
                        .last_mut()
                        .expect("a block sequence has items")
                        .start
                        .push(tok);
                }
                self.stack.push(seq);
                return Ok(());
            }
            Tt::Anchor | Tt::Tag => {
                if it.value.is_none() && self.indent > seq_indent {
                    it.start.push(tok);
                    self.stack.push(seq);
                    return Ok(());
                }
            }
            Tt::SeqItemInd if self.indent == seq_indent => {
                if it.value.is_some() || includes_token(&it.start, Tt::SeqItemInd) {
                    items.push(Item::start(vec![tok]));
                } else {
                    it.start.push(tok);
                }
                self.stack.push(seq);
                return Ok(());
            }
            _ => {}
        }
        if self.indent > seq_indent
            && let Some(bv) = self.start_block_value(&mut seq)
        {
            self.stack.push(seq);
            self.stack.push(bv);
            return Ok(());
        }
        self.attach(seq)?;
        self.step()
    }

    pub(super) fn flow_collection(&mut self, mut fc: Token<'a>) -> Res<()> {
        let tok = self.source_token();
        if self.ty == Tt::FlowErrorEnd {
            return error("Unexpected end of flow collection");
        }
        let Token::FlowCollection {
            indent: fc_indent,
            items,
            end,
            ..
        } = &mut fc
        else {
            unreachable!()
        };
        let fc_indent = *fc_indent;
        if end.is_empty() {
            let it = items.last_mut();
            match self.ty {
                Tt::Comma | Tt::ExplicitKeyInd => {
                    match it {
                        Some(it) if it.sep.is_none() => it.start.push(tok),
                        _ => items.push(Item::start(vec![tok])),
                    }
                    self.stack.push(fc);
                    return Ok(());
                }
                Tt::MapValueInd => {
                    match it {
                        Some(it) if it.value.is_none() => match &mut it.sep {
                            Some(sep) => sep.push(tok),
                            None => {
                                it.key = None;
                                it.sep = Some(vec![tok]);
                            }
                        },
                        _ => items.push(Item::key(Vec::new(), None, vec![tok])),
                    }
                    self.stack.push(fc);
                    return Ok(());
                }
                Tt::Space | Tt::Comment | Tt::Newline | Tt::Anchor | Tt::Tag => {
                    match it {
                        Some(it) if it.value.is_none() => match &mut it.sep {
                            Some(sep) => sep.push(tok),
                            None => it.start.push(tok),
                        },
                        _ => items.push(Item::start(vec![tok])),
                    }
                    self.stack.push(fc);
                    return Ok(());
                }
                Tt::Alias | Tt::Scalar | Tt::SingleQuotedScalar | Tt::DoubleQuotedScalar => {
                    let fs = self.flow_scalar();
                    match it {
                        Some(it) if it.value.is_none() => {
                            if it.sep.is_some() {
                                self.stack.push(fc);
                                self.stack.push(fs);
                                return Ok(());
                            }
                            it.key = Some(Box::new(fs));
                            it.sep = Some(Vec::new());
                        }
                        _ => items.push(Item::key(Vec::new(), Some(fs), Vec::new())),
                    }
                    self.stack.push(fc);
                    return Ok(());
                }
                Tt::FlowMapEnd | Tt::FlowSeqEnd => {
                    end.push(tok);
                    self.stack.push(fc);
                    return Ok(());
                }
                _ => {}
            }
            return match self.start_block_value(&mut fc) {
                Some(bv) => {
                    self.stack.push(fc);
                    self.stack.push(bv);
                    Ok(())
                }
                None => {
                    self.attach(fc)?;
                    self.step()
                }
            };
        }
        let parent = self
            .stack
            .last_mut()
            .expect("a flow collection has a parent");
        let pops = match parent {
            Token::BlockMap { indent, items } => {
                (self.ty == Tt::MapValueInd && *indent == fc_indent)
                    || (self.ty == Tt::Newline && items.last().is_some_and(|it| it.sep.is_none()))
            }
            _ => false,
        };
        if pops {
            self.attach(fc)?;
            self.step()
        } else if self.ty == Tt::MapValueInd && !matches!(parent, Token::FlowCollection { .. }) {
            let start = first_key_start_props(prev_props(parent));
            fix_flow_seq_items(&mut fc);
            let Token::FlowCollection { end, .. } = &mut fc else {
                unreachable!()
            };
            let mut sep = if end.len() > 1 {
                end.split_off(1)
            } else {
                Vec::new()
            };
            sep.push(tok);
            self.on_key_line = true;
            self.stack.push(Token::BlockMap {
                indent: fc_indent,
                items: vec![Item::key(start, Some(fc), sep)],
            });
            Ok(())
        } else {
            self.line_end(fc)
        }
    }
}
