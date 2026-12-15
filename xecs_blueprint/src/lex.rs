use crate::{Error, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kw {
    Namespace,
    Use,
    Component,
    Relation,
    Table,
    Struct,
    Enum,
    Template,
    For,
    In,
    Super,
    True,
    False,
}

const KEYWORDS: [(&str, Kw); 13] = [
    ("namespace", Kw::Namespace),
    ("use", Kw::Use),
    ("component", Kw::Component),
    ("relation", Kw::Relation),
    ("table", Kw::Table),
    ("struct", Kw::Struct),
    ("enum", Kw::Enum),
    ("template", Kw::Template),
    ("for", Kw::For),
    ("in", Kw::In),
    ("super", Kw::Super),
    ("true", Kw::True),
    ("false", Kw::False),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum P {
    ColonColon,
    Colon,
    Comma,
    Semi,
    DotDot,
    Arrow,
    LArrow,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Lt,
    Gt,
    Hash,
    Dollar,
    Eq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
}

impl P {
    pub(crate) fn text(self) -> &'static str {
        match self {
            P::ColonColon => "::",
            P::Colon => ":",
            P::Comma => ",",
            P::Semi => ";",
            P::DotDot => "..",
            P::Arrow => "->",
            P::LArrow => "<-",
            P::LParen => "(",
            P::RParen => ")",
            P::LBracket => "[",
            P::RBracket => "]",
            P::LBrace => "{",
            P::RBrace => "}",
            P::Lt => "<",
            P::Gt => ">",
            P::Hash => "#",
            P::Dollar => "$",
            P::Eq => "=",
            P::Plus => "+",
            P::Minus => "-",
            P::Star => "*",
            P::Slash => "/",
            P::Percent => "%",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    Ident(Box<str>),
    Kw(Kw),
    Int(u128),
    Float(f64),
    Str(Box<str>),
    P(P),
    Eof,
}

/// Splits `src` into tokens, ending with `Tok::Eof`.
pub(crate) fn lex(src: &str) -> Result<Vec<(Tok, Span)>, Error> {
    let mut lexer = Lexer {
        src,
        bytes: src.as_bytes(),
        pos: 0,
    };
    let mut toks = Vec::new();
    loop {
        lexer.skip_trivia()?;
        let start = lexer.pos;
        let Some(&c) = lexer.bytes.get(start) else {
            toks.push((Tok::Eof, Span::new(start, start)));
            return Ok(toks);
        };
        let tok = match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => lexer.word()?,
            b'0'..=b'9' => lexer.number()?,
            b'"' => lexer.string()?,
            _ => Tok::P(lexer.punct()?),
        };
        toks.push((tok, Span::new(start, lexer.pos)));
    }
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.pos + ahead).copied()
    }

    fn error(&self, start: usize, message: impl Into<String>) -> Error {
        Error::new(Span::new(start, self.pos.max(start + 1)), message)
    }

    fn skip_trivia(&mut self) -> Result<(), Error> {
        loop {
            match (self.peek(0), self.peek(1)) {
                (Some(c), _) if c.is_ascii_whitespace() => self.pos += 1,
                (Some(b'/'), Some(b'/')) => {
                    while self.peek(0).is_some_and(|c| c != b'\n') {
                        self.pos += 1;
                    }
                }
                (Some(b'/'), Some(b'*')) => {
                    let start = self.pos;
                    match self.src[(self.pos + 2)..].find("*/") {
                        Some(end) => self.pos += end + 4,
                        None => {
                            self.pos = self.bytes.len();
                            return Err(self.error(start, "unterminated comment"));
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn word(&mut self) -> Result<Tok, Error> {
        let start = self.pos;
        while self
            .peek(0)
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            self.pos += 1;
        }
        let word = &self.src[start..self.pos];
        if word == "_" {
            return Err(self.error(start, "`_` is not a name"));
        }
        Ok(match KEYWORDS.iter().find(|(k, _)| *k == word) {
            Some(&(_, kw)) => Tok::Kw(kw),
            None => Tok::Ident(word.into()),
        })
    }

    fn digits(&mut self) {
        while self
            .peek(0)
            .is_some_and(|c| c.is_ascii_digit() || c == b'_')
        {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Result<Tok, Error> {
        let start = self.pos;
        self.digits();

        let mut float = false;
        if self.peek(0) == Some(b'.') && self.peek(1).is_some_and(|c| c.is_ascii_digit()) {
            float = true;
            self.pos += 1;
            self.digits();
        }
        if matches!(self.peek(0), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(self.peek(1), Some(b'+' | b'-')));
            if self.peek(1 + sign).is_some_and(|c| c.is_ascii_digit()) {
                float = true;
                self.pos += 1 + sign;
                self.digits();
            }
        }
        if self
            .peek(0)
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        {
            return Err(self.error(start, "numbers take no suffix"));
        }

        let text: String = self.src[start..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();
        if float {
            text.parse()
                .map(Tok::Float)
                .map_err(|_| self.error(start, "invalid number"))
        } else {
            text.parse()
                .map(Tok::Int)
                .map_err(|_| self.error(start, "integer too large"))
        }
    }

    fn string(&mut self) -> Result<Tok, Error> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.src[self.pos..].chars().next() else {
                return Err(self.error(start, "unterminated string"));
            };
            self.pos += c.len_utf8();
            match c {
                '"' => return Ok(Tok::Str(out.into())),
                '\\' => out.push(self.escape()?),
                '\0' => return Err(self.error(start, "strings cannot hold NUL")),
                c => out.push(c),
            }
        }
    }

    fn escape(&mut self) -> Result<char, Error> {
        let start = self.pos - 1;
        let Some(c) = self.peek(0) else {
            return Err(self.error(start, "unterminated string"));
        };
        self.pos += 1;
        match c {
            b'n' => Ok('\n'),
            b't' => Ok('\t'),
            b'r' => Ok('\r'),
            b'\\' => Ok('\\'),
            b'"' => Ok('"'),
            b'u' => {
                if self.peek(0) != Some(b'{') {
                    return Err(self.error(start, "expected `\\u{...}`"));
                }
                let Some(close) = self.src[self.pos..].find('}') else {
                    return Err(self.error(start, "expected `\\u{...}`"));
                };
                let hex = &self.src[(self.pos + 1)..(self.pos + close)];
                self.pos += close + 1;
                match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                    Some('\0') => Err(self.error(start, "strings cannot hold NUL")),
                    Some(c) => Ok(c),
                    None => Err(self.error(start, "invalid unicode escape")),
                }
            }
            _ => Err(self.error(start, "unknown escape")),
        }
    }

    fn punct(&mut self) -> Result<P, Error> {
        let start = self.pos;
        let two = match (self.peek(0), self.peek(1)) {
            (Some(b':'), Some(b':')) => Some(P::ColonColon),
            (Some(b'.'), Some(b'.')) => Some(P::DotDot),
            (Some(b'-'), Some(b'>')) => Some(P::Arrow),
            (Some(b'<'), Some(b'-')) => Some(P::LArrow),
            _ => None,
        };
        if let Some(p) = two {
            self.pos += 2;
            return Ok(p);
        }

        let p = match self.peek(0) {
            Some(b':') => P::Colon,
            Some(b',') => P::Comma,
            Some(b';') => P::Semi,
            Some(b'(') => P::LParen,
            Some(b')') => P::RParen,
            Some(b'[') => P::LBracket,
            Some(b']') => P::RBracket,
            Some(b'{') => P::LBrace,
            Some(b'}') => P::RBrace,
            Some(b'<') => P::Lt,
            Some(b'>') => P::Gt,
            Some(b'#') => P::Hash,
            Some(b'$') => P::Dollar,
            Some(b'=') => P::Eq,
            Some(b'+') => P::Plus,
            Some(b'-') => P::Minus,
            Some(b'*') => P::Star,
            Some(b'/') => P::Slash,
            Some(b'%') => P::Percent,
            _ => {
                let c = self.src[start..].chars().next().unwrap_or(' ');
                self.pos += c.len_utf8();
                return Err(self.error(start, format!("unexpected `{c}`")));
            }
        };
        self.pos += 1;
        Ok(p)
    }
}
