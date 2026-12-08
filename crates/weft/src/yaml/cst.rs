//! The `yaml` package's lexer and concrete syntax tree parser (v2.9, `parse/lexer.js`
//! and `parse/parser.js`), ported line by line: comments and blank lines end up in the
//! same places as in the package, which is what decides where the document model
//! attaches them. Input is complete (never streamed), and positions are byte offsets.

/// A document starts with the next token.
const DOCUMENT: &str = "\x02";
/// Unexpected end of a flow collection.
const FLOW_END: &str = "\x18";
/// The next token is a scalar value.
const SCALAR: &str = "\x1f";
const BOM: &str = "\u{feff}";

fn is_empty(ch: u8) -> bool {
    matches!(ch, 0 | b' ' | b'\n' | b'\r' | b'\t')
}

fn is_flow_indicator(ch: u8) -> bool {
    matches!(ch, b',' | b'[' | b']' | b'{' | b'}')
}

fn is_not_anchor_char(ch: u8) -> bool {
    matches!(
        ch,
        0 | b' ' | b',' | b'[' | b']' | b'{' | b'}' | b'\n' | b'\r' | b'\t'
    )
}

fn is_tag_char(ch: u8) -> bool {
    ch.is_ascii_alphanumeric() || b"-#;/?:@&=+$_.!~*'()".contains(&ch)
}

/// Where the lexer continues. With complete input it never pauses mid-token, so the
/// package's other states are only entered by direct calls.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Stream,
    BlockStart,
    Doc,
    Flow,
}

/// Splits the source into lexical tokens: slices of the input plus the control
/// markers above.
struct Lexer<'a> {
    src: &'a str,
    buf: &'a [u8],
    out: Vec<&'a str>,
    block_scalar_indent: i64,
    block_scalar_keep: bool,
    flow_key: bool,
    flow_level: usize,
    indent_next: i64,
    indent_value: i64,
    pos: usize,
}

fn lex(src: &str) -> Vec<&str> {
    let mut lexer = Lexer {
        src,
        buf: src.as_bytes(),
        out: Vec::new(),
        block_scalar_indent: -1,
        block_scalar_keep: false,
        flow_key: false,
        flow_level: 0,
        indent_next: 0,
        indent_value: 0,
        pos: 0,
    };
    let mut next = State::Stream;
    while lexer.has_chars(1) {
        next = lexer.parse_next(next);
    }
    lexer.out
}

impl<'a> Lexer<'a> {
    fn at(&self, i: usize) -> u8 {
        self.buf.get(i).copied().unwrap_or(0)
    }

    fn char_at(&self, n: usize) -> u8 {
        self.at(self.pos + n)
    }

    fn at_line_end(&self) -> bool {
        let mut i = self.pos;
        let mut ch = self.at(i);
        while ch == b' ' || ch == b'\t' {
            i += 1;
            ch = self.at(i);
        }
        if ch == 0 || ch == b'#' || ch == b'\n' {
            return true;
        }
        if ch == b'\r' {
            return self.at(i + 1) == b'\n';
        }
        false
    }

    fn continue_scalar(&self, offset: usize) -> Option<usize> {
        let mut ch = self.at(offset);
        if self.indent_next > 0 {
            let mut indent = 0;
            while ch == b' ' {
                indent += 1;
                ch = self.at(indent + offset);
            }
            if ch == b'\r' {
                let next = self.at(indent + offset + 1);
                if next == b'\n' {
                    return Some(offset + indent + 1);
                }
            }
            return (ch == b'\n' || indent as i64 >= self.indent_next).then_some(offset + indent);
        }
        if ch == b'-' || ch == b'.' {
            let dt = self.buf.get(offset..offset + 3);
            if (dt == Some(b"---") || dt == Some(b"...")) && is_empty(self.at(offset + 3)) {
                return None;
            }
        }
        Some(offset)
    }

    fn get_line(&self) -> &'a str {
        let rest = &self.src[self.pos..];
        match rest.find('\n') {
            Some(i) => {
                let end = if i > 0 && rest.as_bytes()[i - 1] == b'\r' {
                    i - 1
                } else {
                    i
                };
                &rest[..end]
            }
            None => rest,
        }
    }

    fn has_chars(&self, n: usize) -> bool {
        self.pos + n <= self.buf.len()
    }

    fn peek(&self, n: usize) -> &'a [u8] {
        let end = (self.pos + n).min(self.buf.len());
        &self.buf[self.pos..end]
    }

    fn parse_next(&mut self, next: State) -> State {
        match next {
            State::Stream => self.parse_stream(),
            State::BlockStart => self.parse_block_start(),
            State::Doc => self.parse_document(),
            State::Flow => self.parse_flow_collection(),
        }
    }

    fn parse_stream(&mut self) -> State {
        let mut line = self.get_line();
        if line.starts_with(BOM) {
            self.push_count(BOM.len());
            line = &line[BOM.len()..];
        }
        if line.starts_with('%') {
            let lb = line.as_bytes();
            let mut dir_end = line.len();
            let mut cs = line.find('#');
            while let Some(c) = cs {
                let ch = if c > 0 { lb[c - 1] } else { 0 };
                if ch == b' ' || ch == b'\t' {
                    dir_end = c - 1;
                    break;
                }
                cs = line[c + 1..].find('#').map(|i| i + c + 1);
            }
            while dir_end > 0 && matches!(lb[dir_end - 1], b' ' | b'\t') {
                dir_end -= 1;
            }
            let n = self.push_count(dir_end) + self.push_spaces(true);
            self.push_count(line.len() - n);
            self.push_newline();
            return State::Stream;
        }
        if self.at_line_end() {
            let sp = self.push_spaces(true);
            self.push_count(line.len() - sp);
            self.push_newline();
            return State::Stream;
        }
        self.out.push(DOCUMENT);
        self.parse_line_start()
    }

    fn parse_line_start(&mut self) -> State {
        let ch = self.char_at(0);
        if ch == b'-' || ch == b'.' {
            let s = self.peek(3);
            if (s == b"---" || s == b"...") && is_empty(self.char_at(3)) {
                self.push_count(3);
                self.indent_value = 0;
                self.indent_next = 0;
                return if s == b"---" {
                    State::Doc
                } else {
                    State::Stream
                };
            }
        }
        self.indent_value = self.push_spaces(false) as i64;
        if self.indent_next > self.indent_value && !is_empty(self.char_at(1)) {
            self.indent_next = self.indent_value;
        }
        self.parse_block_start()
    }

    fn parse_block_start(&mut self) -> State {
        let ch0 = self.char_at(0);
        let ch1 = self.char_at(1);
        if (ch0 == b'-' || ch0 == b'?' || ch0 == b':') && is_empty(ch1) {
            let n = self.push_count(1) + self.push_spaces(true);
            self.indent_next = self.indent_value + 1;
            self.indent_value += n as i64;
            return State::BlockStart;
        }
        State::Doc
    }

    fn parse_document(&mut self) -> State {
        self.push_spaces(true);
        let line = self.get_line();
        let mut n = self.push_indicators();
        let lb = line.as_bytes();
        match lb.get(n).copied() {
            Some(b'#') | None => {
                if lb.get(n) == Some(&b'#') {
                    self.push_count(line.len() - n);
                }
                self.push_newline();
                self.parse_line_start()
            }
            Some(b'{' | b'[') => {
                self.push_count(1);
                self.flow_key = false;
                self.flow_level = 1;
                State::Flow
            }
            Some(b'}' | b']') => {
                self.push_count(1);
                State::Doc
            }
            Some(b'*') => {
                self.push_until(is_not_anchor_char);
                State::Doc
            }
            Some(b'"' | b'\'') => self.parse_quoted_scalar(),
            Some(b'|' | b'>') => {
                n += self.parse_block_scalar_header();
                n += self.push_spaces(true);
                self.push_count(line.len().saturating_sub(n));
                self.push_newline();
                self.parse_block_scalar()
            }
            _ => self.parse_plain_scalar(),
        }
    }

    fn parse_flow_collection(&mut self) -> State {
        let mut indent: i64 = -1;
        loop {
            let nl = self.push_newline();
            let mut sp;
            if nl > 0 {
                sp = self.push_spaces(false);
                indent = sp as i64;
                self.indent_value = indent;
            } else {
                sp = 0;
            }
            sp += self.push_spaces(true);
            if nl + sp == 0 {
                break;
            }
        }
        let line = self.get_line();
        let lb = line.as_bytes();
        let first = lb.first().copied().unwrap_or(0);
        if (indent != -1 && indent < self.indent_next && first != b'#')
            || (indent == 0
                && (line.starts_with("---") || line.starts_with("..."))
                && is_empty(lb.get(3).copied().unwrap_or(0)))
        {
            let at_flow_end_marker = indent == self.indent_next - 1
                && self.flow_level == 1
                && (first == b']' || first == b'}');
            if !at_flow_end_marker {
                self.flow_level = 0;
                self.out.push(FLOW_END);
                return self.parse_line_start();
            }
        }
        let mut n = 0;
        while lb.get(n) == Some(&b',') {
            n += self.push_count(1);
            n += self.push_spaces(true);
            self.flow_key = false;
        }
        n += self.push_indicators();
        match lb.get(n).copied() {
            None => State::Flow,
            Some(b'#') => {
                self.push_count(line.len() - n);
                State::Flow
            }
            Some(b'{' | b'[') => {
                self.push_count(1);
                self.flow_key = false;
                self.flow_level += 1;
                State::Flow
            }
            Some(b'}' | b']') => {
                self.push_count(1);
                self.flow_key = true;
                self.flow_level = self.flow_level.saturating_sub(1);
                if self.flow_level > 0 {
                    State::Flow
                } else {
                    State::Doc
                }
            }
            Some(b'*') => {
                self.push_until(is_not_anchor_char);
                State::Flow
            }
            Some(b'"' | b'\'') => {
                self.flow_key = true;
                self.parse_quoted_scalar()
            }
            Some(b':') => {
                let next = self.char_at(1);
                if self.flow_key || is_empty(next) || next == b',' {
                    self.flow_key = false;
                    self.push_count(1);
                    self.push_spaces(true);
                    return State::Flow;
                }
                self.flow_key = false;
                self.parse_plain_scalar()
            }
            _ => {
                self.flow_key = false;
                self.parse_plain_scalar()
            }
        }
    }

    fn find_from(&self, ch: u8, from: usize) -> Option<usize> {
        self.buf
            .get(from..)?
            .iter()
            .position(|&c| c == ch)
            .map(|i| i + from)
    }

    fn parse_quoted_scalar(&mut self) -> State {
        let quote = self.char_at(0);
        let mut end = self.find_from(quote, self.pos + 1);
        if quote == b'\'' {
            while let Some(e) = end {
                if self.at(e + 1) != b'\'' {
                    break;
                }
                end = self.find_from(b'\'', e + 2);
            }
        } else {
            while let Some(e) = end {
                let mut n = 0;
                while e > n && self.at(e - 1 - n) == b'\\' {
                    n += 1;
                }
                if n % 2 == 0 {
                    break;
                }
                end = self.find_from(b'"', e + 1);
            }
        }
        // Only looking for newlines within the quotes.
        let qb_end = end.unwrap_or(0);
        let find_nl = |from: usize| -> Option<usize> {
            self.buf
                .get(from..qb_end)?
                .iter()
                .position(|&c| c == b'\n')
                .map(|i| i + from)
        };
        let mut nl = if end.is_some() {
            find_nl(self.pos)
        } else {
            None
        };
        if nl.is_some() {
            while let Some(n) = nl {
                match self.continue_scalar(n + 1) {
                    None => break,
                    Some(cs) => nl = find_nl(cs),
                }
            }
            if let Some(n) = nl {
                // An error caused by an unexpected unindent.
                let back = if n > 0 && self.at(n - 1) == b'\r' {
                    2
                } else {
                    1
                };
                end = Some(n - back);
            }
        }
        let end = end.unwrap_or(self.buf.len());
        self.push_to_index(end + 1, false);
        if self.flow_level > 0 {
            State::Flow
        } else {
            State::Doc
        }
    }

    fn parse_block_scalar_header(&mut self) -> usize {
        self.block_scalar_indent = -1;
        self.block_scalar_keep = false;
        let mut i = self.pos;
        loop {
            i += 1;
            let ch = self.at(i);
            if ch == b'+' {
                self.block_scalar_keep = true;
            } else if ch > b'0' && ch <= b'9' {
                self.block_scalar_indent = (ch - b'0') as i64 - 1;
            } else if ch != b'-' {
                break;
            }
        }
        self.push_until(|ch| is_empty(ch) || ch == b'#')
    }

    fn parse_block_scalar(&mut self) -> State {
        let mut nl: isize = self.pos as isize - 1;
        let mut indent: i64 = 0;
        let mut i = self.pos;
        let mut ch;
        loop {
            ch = self.at(i);
            match ch {
                0 => break,
                b' ' => indent += 1,
                b'\n' => {
                    nl = i as isize;
                    indent = 0;
                }
                b'\r' if self.at(i + 1) == b'\n' => {}
                _ => break,
            }
            i += 1;
        }
        if indent >= self.indent_next {
            if self.block_scalar_indent == -1 {
                self.indent_next = indent;
            } else {
                self.indent_next = self.block_scalar_indent
                    + if self.indent_next == 0 {
                        1
                    } else {
                        self.indent_next
                    };
            }
            let mut found = true;
            loop {
                match self.continue_scalar((nl + 1) as usize) {
                    None => break,
                    Some(cs) => match self.find_from(b'\n', cs) {
                        Some(n) => nl = n as isize,
                        None => {
                            found = false;
                            break;
                        }
                    },
                }
            }
            if !found {
                nl = self.buf.len() as isize;
            }
        }
        // Trailing insufficiently indented tabs are invalid. To catch that during
        // parsing, they are included in the block scalar value.
        let mut i = (nl + 1) as usize;
        let mut ch = self.at(i);
        while ch == b' ' {
            i += 1;
            ch = self.at(i);
        }
        if ch == b'\t' {
            while matches!(ch, b'\t' | b' ' | b'\r' | b'\n') {
                i += 1;
                ch = self.at(i);
            }
            nl = i as isize - 1;
        } else if !self.block_scalar_keep {
            loop {
                let mut i = nl - 1;
                let mut ch = self.at_signed(i);
                if ch == b'\r' {
                    i -= 1;
                    ch = self.at_signed(i);
                }
                let last_char = i;
                while ch == b' ' {
                    i -= 1;
                    ch = self.at_signed(i);
                }
                if ch == b'\n' && i >= self.pos as isize && i + 1 + indent as isize > last_char {
                    nl = i;
                } else {
                    break;
                }
            }
        }
        self.out.push(SCALAR);
        self.push_to_index((nl + 1) as usize, true);
        self.parse_line_start()
    }

    fn at_signed(&self, i: isize) -> u8 {
        if i < 0 { 0 } else { self.at(i as usize) }
    }

    fn parse_plain_scalar(&mut self) -> State {
        let in_flow = self.flow_level > 0;
        let mut end: isize = self.pos as isize - 1;
        let mut i: isize = self.pos as isize - 1;
        loop {
            i += 1;
            let mut ch = self.at_signed(i);
            if ch == 0 {
                break;
            }
            if ch == b':' {
                let next = self.at_signed(i + 1);
                if is_empty(next) || (in_flow && is_flow_indicator(next)) {
                    break;
                }
                end = i;
            } else if is_empty(ch) {
                let mut next = self.at_signed(i + 1);
                if ch == b'\r' {
                    if next == b'\n' {
                        i += 1;
                        ch = b'\n';
                        next = self.at_signed(i + 1);
                    } else {
                        end = i;
                    }
                }
                if next == b'#' || (in_flow && is_flow_indicator(next)) {
                    break;
                }
                if ch == b'\n' {
                    match self.continue_scalar((i + 1) as usize) {
                        None => break,
                        Some(cs) => i = i.max(cs as isize - 2),
                    }
                }
            } else {
                if in_flow && is_flow_indicator(ch) {
                    break;
                }
                end = i;
            }
        }
        self.out.push(SCALAR);
        self.push_to_index((end + 1) as usize, true);
        if in_flow { State::Flow } else { State::Doc }
    }

    fn push_count(&mut self, n: usize) -> usize {
        if n > 0 {
            let end = (self.pos + n).min(self.buf.len());
            self.out.push(&self.src[self.pos..end]);
            self.pos += n;
            return n;
        }
        0
    }

    fn push_to_index(&mut self, i: usize, allow_empty: bool) -> usize {
        let end = i.min(self.buf.len());
        if end > self.pos {
            let s = &self.src[self.pos..end];
            self.out.push(s);
            self.pos += s.len();
            return s.len();
        } else if allow_empty {
            self.out.push("");
        }
        0
    }

    fn push_indicators(&mut self) -> usize {
        let mut n = 0;
        loop {
            match self.char_at(0) {
                b'!' => {
                    n += self.push_tag();
                    n += self.push_spaces(true);
                }
                b'&' => {
                    n += self.push_until(is_not_anchor_char);
                    n += self.push_spaces(true);
                }
                b'-' | b'?' | b':' => {
                    let in_flow = self.flow_level > 0;
                    let ch1 = self.char_at(1);
                    if is_empty(ch1) || (in_flow && is_flow_indicator(ch1)) {
                        if !in_flow {
                            self.indent_next = self.indent_value + 1;
                        } else if self.flow_key {
                            self.flow_key = false;
                        }
                        n += self.push_count(1);
                        n += self.push_spaces(true);
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        n
    }

    fn push_tag(&mut self) -> usize {
        if self.char_at(1) == b'<' {
            let mut i = self.pos + 2;
            let mut ch = self.at(i);
            while !is_empty(ch) && ch != b'>' {
                i += 1;
                ch = self.at(i);
            }
            self.push_to_index(if ch == b'>' { i + 1 } else { i }, false)
        } else {
            let mut i = self.pos + 1;
            let mut ch = self.at(i);
            while ch != 0 {
                if is_tag_char(ch) {
                    i += 1;
                    ch = self.at(i);
                } else if ch == b'%'
                    && self.at(i + 1).is_ascii_hexdigit()
                    && self.at(i + 2).is_ascii_hexdigit()
                {
                    i += 3;
                    ch = self.at(i);
                } else {
                    break;
                }
            }
            self.push_to_index(i, false)
        }
    }

    fn push_newline(&mut self) -> usize {
        let ch = self.at(self.pos);
        if ch == b'\n' {
            self.push_count(1)
        } else if ch == b'\r' && self.char_at(1) == b'\n' {
            self.push_count(2)
        } else {
            0
        }
    }

    fn push_spaces(&mut self, allow_tabs: bool) -> usize {
        let mut i = self.pos;
        while self.at(i) == b' ' || (allow_tabs && self.at(i) == b'\t') {
            i += 1;
        }
        let n = i - self.pos;
        if n > 0 {
            self.out.push(&self.src[self.pos..i]);
            self.pos = i;
        }
        n
    }

    fn push_until(&mut self, test: impl Fn(u8) -> bool) -> usize {
        let mut i = self.pos;
        while !test(self.at(i)) {
            i += 1;
        }
        self.push_to_index(i, false)
    }
}

// --- the parser ------------------------------------------------------------------

/// The kind of a lexical token, from `tokenType()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tt {
    ByteOrderMark,
    DocMode,
    FlowErrorEnd,
    Scalar,
    DocStart,
    DocEnd,
    Newline,
    SeqItemInd,
    ExplicitKeyInd,
    MapValueInd,
    FlowMapStart,
    FlowMapEnd,
    FlowSeqStart,
    FlowSeqEnd,
    Comma,
    Space,
    Comment,
    DirectiveLine,
    Alias,
    Anchor,
    Tag,
    SingleQuotedScalar,
    DoubleQuotedScalar,
    BlockScalarHeader,
}

fn token_type(source: &str) -> Option<Tt> {
    Some(match source {
        BOM => Tt::ByteOrderMark,
        DOCUMENT => Tt::DocMode,
        FLOW_END => Tt::FlowErrorEnd,
        SCALAR => Tt::Scalar,
        "---" => Tt::DocStart,
        "..." => Tt::DocEnd,
        "" | "\n" | "\r\n" => Tt::Newline,
        "-" => Tt::SeqItemInd,
        "?" => Tt::ExplicitKeyInd,
        ":" => Tt::MapValueInd,
        "{" => Tt::FlowMapStart,
        "}" => Tt::FlowMapEnd,
        "[" => Tt::FlowSeqStart,
        "]" => Tt::FlowSeqEnd,
        "," => Tt::Comma,
        _ => match source.as_bytes()[0] {
            b' ' | b'\t' => Tt::Space,
            b'#' => Tt::Comment,
            b'%' => Tt::DirectiveLine,
            b'*' => Tt::Alias,
            b'&' => Tt::Anchor,
            b'!' => Tt::Tag,
            b'\'' => Tt::SingleQuotedScalar,
            b'"' => Tt::DoubleQuotedScalar,
            b'|' | b'>' => Tt::BlockScalarHeader,
            _ => return None,
        },
    })
}

/// A single lexical token with its position.
#[derive(Clone, Debug)]
pub struct SourceToken<'a> {
    pub ty: Tt,
    pub indent: i64,
    pub source: &'a str,
}

/// An item of a collection: properties and comments before it, then a key and a
/// separator (maps), then a value.
#[derive(Debug, Default)]
pub struct Item<'a> {
    pub start: Vec<SourceToken<'a>>,
    pub key: Option<Box<Token<'a>>>,
    pub sep: Option<Vec<SourceToken<'a>>>,
    pub value: Option<Box<Token<'a>>>,
    pub explicit_key: bool,
}

impl<'a> Item<'a> {
    fn start(start: Vec<SourceToken<'a>>) -> Self {
        Item {
            start,
            ..Default::default()
        }
    }

    fn key(start: Vec<SourceToken<'a>>, key: Option<Token<'a>>, sep: Vec<SourceToken<'a>>) -> Self {
        Item {
            start,
            key: key.map(Box::new),
            sep: Some(sep),
            ..Default::default()
        }
    }
}

/// A node of the concrete syntax tree.
#[derive(Debug)]
pub enum Token<'a> {
    /// Space, comments and newlines outside documents.
    Stream(SourceToken<'a>),
    Directive,
    Document {
        start: Vec<SourceToken<'a>>,
        value: Option<Box<Token<'a>>>,
        end: Option<Vec<SourceToken<'a>>>,
    },
    DocEnd {
        end: Option<Vec<SourceToken<'a>>>,
    },
    /// An alias, plain or quoted scalar.
    FlowScalar {
        ty: Tt,
        indent: i64,
        source: &'a str,
        end: Option<Vec<SourceToken<'a>>>,
    },
    BlockScalar {
        indent: i64,
        props: Vec<SourceToken<'a>>,
        source: &'a str,
    },
    BlockMap {
        indent: i64,
        items: Vec<Item<'a>>,
    },
    BlockSeq {
        indent: i64,
        items: Vec<Item<'a>>,
    },
    FlowCollection {
        indent: i64,
        start: SourceToken<'a>,
        items: Vec<Item<'a>>,
        end: Vec<SourceToken<'a>>,
    },
}

impl<'a> Token<'a> {
    fn is_flow_token(&self) -> bool {
        matches!(
            self,
            Token::FlowScalar { .. } | Token::FlowCollection { .. }
        )
    }

    fn is_block_collection(&self) -> bool {
        matches!(self, Token::BlockMap { .. } | Token::BlockSeq { .. })
    }

    fn items_mut(&mut self) -> Option<&mut Vec<Item<'a>>> {
        match self {
            Token::BlockMap { items, .. }
            | Token::BlockSeq { items, .. }
            | Token::FlowCollection { items, .. } => Some(items),
            _ => None,
        }
    }

    fn indent(&self) -> Option<i64> {
        match self {
            Token::FlowScalar { indent, .. }
            | Token::BlockScalar { indent, .. }
            | Token::BlockMap { indent, .. }
            | Token::BlockSeq { indent, .. }
            | Token::FlowCollection { indent, .. } => Some(*indent),
            _ => None,
        }
    }

    fn set_indent(&mut self, value: i64) {
        if let Token::FlowScalar { indent, .. }
        | Token::BlockScalar { indent, .. }
        | Token::BlockMap { indent, .. }
        | Token::BlockSeq { indent, .. }
        | Token::FlowCollection { indent, .. } = self
        {
            *indent = value;
        }
    }

    /// The `end` array, for a token that has one (`Array.isArray(token.end)`).
    fn end_array(&mut self) -> Option<&mut Vec<SourceToken<'a>>> {
        match self {
            Token::FlowScalar { end, .. } => end.as_mut(),
            Token::FlowCollection { end, .. } => Some(end),
            _ => None,
        }
    }
}

/// A CST parse failed; the input is valid YAML only in ways weft doesn't edit.
#[derive(Debug)]
pub struct CstError(pub String);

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

    fn block_map(&mut self, mut map: Token<'a>) -> Res<()> {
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

    fn block_sequence(&mut self, mut seq: Token<'a>) -> Res<()> {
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

    fn flow_collection(&mut self, mut fc: Token<'a>) -> Res<()> {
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
