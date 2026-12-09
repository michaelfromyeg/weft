//! `parse/parser.js`: builds the CST from the lexer's tokens with a stack of open
//! nodes. The collection states are in `collections`.

mod collections;

use super::lexer::lex;
use super::{CstError, Item, SourceToken, Token, Tt, token_type};

type Res<T> = Result<T, CstError>;

fn includes_token(list: &[SourceToken], ty: Tt) -> bool {
    list.iter().any(|t| t.ty == ty)
}

fn find_non_empty_index(list: &[SourceToken]) -> Option<usize> {
    list.iter()
        .position(|t| !matches!(t.ty, Tt::Space | Tt::Comment | Tt::Newline))
}

/// `getPrevProps(parent)`: the token list a new key's properties are taken from.
fn prev_props<'b, 'a>(parent: &'b mut Token<'a>) -> Option<&'b mut Vec<SourceToken<'a>>> {
    match parent {
        Token::Document { start, .. } => Some(start),
        Token::BlockMap { items, .. } => {
            let it = items.last_mut()?;
            Some(match &mut it.sep {
                Some(sep) => sep,
                None => &mut it.start,
            })
        }
        Token::BlockSeq { items, .. } => items.last_mut().map(|it| &mut it.start),
        _ => None,
    }
}

/// `getFirstKeyStartProps(prev)`: splice off the tokens after the last indicator or
/// newline (and the spaces right after it).
fn first_key_start_props<'a>(prev: Option<&mut Vec<SourceToken<'a>>>) -> Vec<SourceToken<'a>> {
    let Some(prev) = prev else {
        return Vec::new();
    };
    if prev.is_empty() {
        return Vec::new();
    }
    let mut i = prev.len() as isize;
    loop {
        i -= 1;
        if i < 0 {
            break;
        }
        if matches!(
            prev[i as usize].ty,
            Tt::DocStart | Tt::ExplicitKeyInd | Tt::MapValueInd | Tt::SeqItemInd | Tt::Newline
        ) {
            break;
        }
    }
    loop {
        i += 1;
        if prev.get(i as usize).map(|t| t.ty) != Some(Tt::Space) {
            break;
        }
    }
    let i = (i as usize).min(prev.len());
    prev.split_off(i)
}

fn fix_flow_seq_items(fc: &mut Token) {
    let Token::FlowCollection { start, items, .. } = fc else {
        return;
    };
    if start.ty != Tt::FlowSeqStart {
        return;
    }
    for it in items {
        let Some(sep) = &it.sep else { continue };
        if it.value.is_none()
            && !includes_token(&it.start, Tt::ExplicitKeyInd)
            && !includes_token(sep, Tt::MapValueInd)
        {
            let sep = it.sep.take().unwrap_or_default();
            if let Some(key) = it.key.take() {
                it.value = Some(key);
            }
            match it.value.as_deref_mut() {
                Some(v) if v.is_flow_token() => match v {
                    Token::FlowScalar { end, .. } => match end {
                        Some(e) => e.extend(sep),
                        None => *end = Some(sep),
                    },
                    Token::FlowCollection { end, .. } => end.extend(sep),
                    _ => {}
                },
                _ => it.start.extend(sep),
            }
        }
    }
}

struct Parser<'a> {
    at_new_line: bool,
    at_scalar: bool,
    indent: i64,
    on_key_line: bool,
    stack: Vec<Token<'a>>,
    source: &'a str,
    ty: Tt,
    out: Vec<Token<'a>>,
}

/// Parse YAML text into the package's CST: top-level tokens and documents.
pub fn parse(src: &str) -> Res<Vec<Token<'_>>> {
    let mut parser = Parser {
        at_new_line: true,
        at_scalar: false,
        indent: 0,
        on_key_line: false,
        stack: Vec::new(),
        source: "",
        ty: Tt::Newline,
        out: Vec::new(),
    };
    for lexeme in lex(src) {
        parser.next(lexeme)?;
    }
    while !parser.stack.is_empty() {
        parser.pop()?;
    }
    Ok(parser.out)
}

fn error<T>(message: &str) -> Res<T> {
    Err(CstError(message.to_string()))
}

impl<'a> Parser<'a> {
    fn next(&mut self, source: &'a str) -> Res<()> {
        self.source = source;
        if self.at_scalar {
            self.at_scalar = false;
            return self.step();
        }
        let Some(ty) = token_type(source) else {
            return error(&format!("Not a YAML token: {source}"));
        };
        if ty == Tt::Scalar {
            self.at_new_line = false;
            self.at_scalar = true;
            self.ty = Tt::Scalar;
            return Ok(());
        }
        self.ty = ty;
        self.step()?;
        match ty {
            Tt::Newline => {
                self.at_new_line = true;
                self.indent = 0;
            }
            Tt::Space => {
                if self.at_new_line && source.starts_with(' ') {
                    self.indent += source.len() as i64;
                }
            }
            Tt::ExplicitKeyInd | Tt::MapValueInd | Tt::SeqItemInd => {
                if self.at_new_line {
                    self.indent += source.len() as i64;
                }
            }
            Tt::DocMode | Tt::FlowErrorEnd => {}
            _ => self.at_new_line = false,
        }
        Ok(())
    }

    fn source_token(&self) -> SourceToken<'a> {
        SourceToken {
            ty: self.ty,
            indent: self.indent,
            source: self.source,
        }
    }

    fn step(&mut self) -> Res<()> {
        let top_is_doc_end = matches!(self.stack.last(), Some(Token::DocEnd { .. }));
        if self.ty == Tt::DocEnd && !top_is_doc_end {
            while !self.stack.is_empty() {
                self.pop()?;
            }
            self.stack.push(Token::DocEnd { end: None });
            return Ok(());
        }
        let Some(top) = self.stack.pop() else {
            return self.stream();
        };
        match top {
            Token::Document { .. } => self.document(top),
            Token::FlowScalar { .. } => self.scalar(top),
            Token::BlockScalar { .. } => self.block_scalar(top),
            Token::BlockMap { .. } => self.block_map(top),
            Token::BlockSeq { .. } => self.block_sequence(top),
            Token::FlowCollection { .. } => self.flow_collection(top),
            Token::DocEnd { .. } => self.document_end(top),
            _ => error("unexpected token on the stack"),
        }
    }

    fn pop(&mut self) -> Res<()> {
        match self.stack.pop() {
            Some(token) => self.attach(token),
            None => error("Tried to pop an empty stack"),
        }
    }

    /// The second half of `pop()`: attach a finished token to its parent.
    fn attach(&mut self, mut token: Token<'a>) -> Res<()> {
        let Some(top) = self.stack.last_mut() else {
            self.out.push(token);
            return Ok(());
        };
        if let Token::BlockScalar { .. } = token {
            // Block scalars use their parent rather than header indent.
            token.set_indent(top.indent().unwrap_or(0));
        } else if matches!(token, Token::FlowCollection { .. })
            && matches!(top, Token::Document { .. })
        {
            // Ignore all indent for top-level flow collections.
            token.set_indent(0);
        }
        if matches!(token, Token::FlowCollection { .. }) {
            fix_flow_seq_items(&mut token);
        }
        // A trailing item of only comments and space that isn't indented more than
        // the collection moves to the parent.
        let mut trailing = None;
        let fixes_up = matches!(
            top,
            Token::Document { .. } | Token::BlockMap { .. } | Token::BlockSeq { .. }
        ) && token.is_block_collection();
        let take_trailing = |token: &mut Token<'a>| -> Option<Vec<SourceToken<'a>>> {
            let indent = token.indent().unwrap_or(0);
            let items = token.items_mut()?;
            let last = items.last()?;
            if last.sep.is_none()
                && last.value.is_none()
                && !last.start.is_empty()
                && find_non_empty_index(&last.start).is_none()
                && (indent == 0
                    || last
                        .start
                        .iter()
                        .all(|st| st.ty != Tt::Comment || st.indent < indent))
            {
                return items.pop().map(|it| it.start);
            }
            None
        };
        match top {
            Token::Document { value, end, .. } => {
                if fixes_up {
                    trailing = take_trailing(&mut token);
                }
                *value = Some(Box::new(token));
                if let Some(t) = trailing {
                    *end = Some(t);
                }
            }
            Token::BlockScalar { .. } => return error("unexpected token in a block scalar"),
            Token::BlockMap { items, .. } => {
                let it = items.last_mut().expect("a block map has items");
                if it.value.is_some() {
                    items.push(Item::key(Vec::new(), Some(token), Vec::new()));
                    self.on_key_line = true;
                    return Ok(());
                } else if it.sep.is_some() {
                    if fixes_up {
                        trailing = take_trailing(&mut token);
                    }
                    it.value = Some(Box::new(token));
                } else {
                    it.key = Some(Box::new(token));
                    it.sep = Some(Vec::new());
                    self.on_key_line = !it.explicit_key;
                    return Ok(());
                }
                if let Some(t) = trailing {
                    items.push(Item::start(t));
                }
            }
            Token::BlockSeq { items, .. } => {
                if fixes_up {
                    trailing = take_trailing(&mut token);
                }
                let it = items.last_mut().expect("a block sequence has items");
                if it.value.is_some() {
                    items.push(Item {
                        value: Some(Box::new(token)),
                        ..Default::default()
                    });
                } else {
                    it.value = Some(Box::new(token));
                }
                if let Some(t) = trailing {
                    items.push(Item::start(t));
                }
            }
            Token::FlowCollection { items, .. } => {
                match items.last_mut() {
                    Some(it) if it.value.is_none() => {
                        if it.sep.is_some() {
                            it.value = Some(Box::new(token));
                        } else {
                            it.key = Some(Box::new(token));
                            it.sep = Some(Vec::new());
                        }
                    }
                    _ => items.push(Item::key(Vec::new(), Some(token), Vec::new())),
                }
                return Ok(());
            }
            _ => return error("unexpected parent token"),
        }
        Ok(())
    }

    fn stream(&mut self) -> Res<()> {
        match self.ty {
            Tt::DirectiveLine => self.out.push(Token::Directive),
            Tt::ByteOrderMark | Tt::Space | Tt::Comment | Tt::Newline => {
                self.out.push(Token::Stream(self.source_token()))
            }
            Tt::DocMode | Tt::DocStart => {
                let mut start = Vec::new();
                if self.ty == Tt::DocStart {
                    start.push(self.source_token());
                }
                self.stack.push(Token::Document {
                    start,
                    value: None,
                    end: None,
                });
            }
            _ => return error(&format!("Unexpected {:?} token in YAML stream", self.ty)),
        }
        Ok(())
    }

    fn document(&mut self, mut doc: Token<'a>) -> Res<()> {
        let Token::Document { start, value, .. } = &mut doc else {
            unreachable!()
        };
        if value.is_some() {
            return self.line_end(doc);
        }
        match self.ty {
            Tt::DocStart => {
                if find_non_empty_index(start).is_some() {
                    self.attach(doc)?;
                    return self.step();
                }
                start.push(self.source_token());
                self.stack.push(doc);
                return Ok(());
            }
            Tt::Anchor | Tt::Tag | Tt::Space | Tt::Comment | Tt::Newline => {
                start.push(self.source_token());
                self.stack.push(doc);
                return Ok(());
            }
            _ => {}
        }
        match self.start_block_value(&mut doc) {
            Some(bv) => {
                self.stack.push(doc);
                self.stack.push(bv);
                Ok(())
            }
            None => error(&format!("Unexpected {:?} token in YAML document", self.ty)),
        }
    }

    fn scalar(&mut self, mut scalar: Token<'a>) -> Res<()> {
        if self.ty != Tt::MapValueInd {
            return self.line_end(scalar);
        }
        let start = first_key_start_props(self.stack.last_mut().and_then(prev_props));
        let Token::FlowScalar { indent, end, .. } = &mut scalar else {
            unreachable!()
        };
        let indent = *indent;
        let mut sep = end.take().unwrap_or_default();
        sep.push(self.source_token());
        self.on_key_line = true;
        self.stack.push(Token::BlockMap {
            indent,
            items: vec![Item::key(start, Some(scalar), sep)],
        });
        Ok(())
    }

    fn block_scalar(&mut self, mut scalar: Token<'a>) -> Res<()> {
        let Token::BlockScalar { props, source, .. } = &mut scalar else {
            unreachable!()
        };
        match self.ty {
            Tt::Space | Tt::Comment | Tt::Newline => {
                props.push(self.source_token());
                self.stack.push(scalar);
                Ok(())
            }
            Tt::Scalar => {
                *source = self.source;
                // A block scalar's source includes its trailing newline.
                self.at_new_line = true;
                self.indent = 0;
                self.attach(scalar)
            }
            _ => {
                self.attach(scalar)?;
                self.step()
            }
        }
    }

    fn flow_scalar(&self) -> Token<'a> {
        Token::FlowScalar {
            ty: self.ty,
            indent: self.indent,
            source: self.source,
            end: None,
        }
    }

    fn start_block_value(&mut self, parent: &mut Token<'a>) -> Option<Token<'a>> {
        let tok = self.source_token();
        Some(match self.ty {
            Tt::Alias | Tt::Scalar | Tt::SingleQuotedScalar | Tt::DoubleQuotedScalar => {
                self.flow_scalar()
            }
            Tt::BlockScalarHeader => Token::BlockScalar {
                indent: self.indent,
                props: vec![tok],
                source: "",
            },
            Tt::FlowMapStart | Tt::FlowSeqStart => Token::FlowCollection {
                indent: self.indent,
                start: tok,
                items: Vec::new(),
                end: Vec::new(),
            },
            Tt::SeqItemInd => Token::BlockSeq {
                indent: self.indent,
                items: vec![Item::start(vec![tok])],
            },
            Tt::ExplicitKeyInd => {
                self.on_key_line = true;
                let mut start = first_key_start_props(prev_props(parent));
                start.push(tok);
                Token::BlockMap {
                    indent: self.indent,
                    items: vec![Item {
                        start,
                        explicit_key: true,
                        ..Default::default()
                    }],
                }
            }
            Tt::MapValueInd => {
                self.on_key_line = true;
                let start = first_key_start_props(prev_props(parent));
                Token::BlockMap {
                    indent: self.indent,
                    items: vec![Item::key(start, None, vec![tok])],
                }
            }
            _ => return None,
        })
    }

    fn at_indented_comment(&self, start: &[SourceToken], indent: i64) -> bool {
        self.ty == Tt::Comment
            && self.indent > indent
            && start
                .iter()
                .all(|st| st.ty == Tt::Newline || st.ty == Tt::Space)
    }

    fn document_end(&mut self, mut doc_end: Token<'a>) -> Res<()> {
        if self.ty != Tt::DocMode {
            let tok = self.source_token();
            if let Token::DocEnd { end } = &mut doc_end {
                end.get_or_insert_with(Vec::new).push(tok);
            }
            if self.ty == Tt::Newline {
                return self.attach(doc_end);
            }
        }
        self.stack.push(doc_end);
        Ok(())
    }

    fn line_end(&mut self, mut token: Token<'a>) -> Res<()> {
        match self.ty {
            Tt::Comma
            | Tt::DocStart
            | Tt::DocEnd
            | Tt::FlowSeqEnd
            | Tt::FlowMapEnd
            | Tt::MapValueInd => {
                self.attach(token)?;
                self.step()
            }
            _ => {
                if self.ty == Tt::Newline {
                    self.on_key_line = false;
                }
                let tok = self.source_token();
                match &mut token {
                    Token::FlowScalar { end, .. } | Token::Document { end, .. } => {
                        end.get_or_insert_with(Vec::new).push(tok)
                    }
                    Token::FlowCollection { end, .. } => end.push(tok),
                    _ => return error("unexpected token at line end"),
                }
                if self.ty == Tt::Newline {
                    self.attach(token)
                } else {
                    self.stack.push(token);
                    Ok(())
                }
            }
        }
    }
}
