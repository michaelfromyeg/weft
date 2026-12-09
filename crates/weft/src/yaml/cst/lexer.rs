//! `parse/lexer.js`: splits the source into lexical tokens.

use super::{BOM, DOCUMENT, FLOW_END, SCALAR};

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

pub(super) fn lex(src: &str) -> Vec<&str> {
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
