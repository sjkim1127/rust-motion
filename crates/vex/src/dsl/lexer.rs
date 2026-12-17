//! Hand-written lexer for the VEX text DSL.
//!
//! The lexer is intentionally small: identifiers, numbers, `WIDTHxHEIGHT` dimensions, hex
//! colours, a few punctuation marks and `//` line comments. It records byte offsets and 1-based
//! line/column positions for every token.

use crate::error::{Diagnostic, ErrorCode, Span};
use crate::hir::Color;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TokenKind {
    Ident(String),
    Number(f64),
    Dimension(u32, u32),
    Color(Color),
    LeftBrace,
    RightBrace,
    Semicolon,
    Slash,
    Equals,
    Eof,
}

impl TokenKind {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Ident(value) => format!("identifier '{value}'"),
            Self::Number(value) => format!("number {value}"),
            Self::Dimension(width, height) => format!("dimension {width}x{height}"),
            Self::Color(color) => format!("colour {color}"),
            Self::LeftBrace => "'{'".to_owned(),
            Self::RightBrace => "'}'".to_owned(),
            Self::Semicolon => "';'".to_owned(),
            Self::Slash => "'/'".to_owned(),
            Self::Equals => "'='".to_owned(),
            Self::Eof => "end of file".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub(crate) fn lex(source: &str) -> Result<Vec<Token>, Diagnostic> {
    let lexer = Lexer {
        source,
        pos: 0,
        line: 1,
        column: 1,
    };
    lexer.tokens()
}

struct Lexer<'a> {
    source: &'a str,
    pos: usize,
    line: u32,
    column: u32,
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.source[self.pos..]
    }

    fn peek_byte(&self) -> Option<u8> {
        self.rest().as_bytes().first().copied()
    }

    fn peek_byte_at(&self, offset: usize) -> Option<u8> {
        self.rest().as_bytes().get(offset).copied()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.rest().chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    fn mark(&self) -> (usize, u32, u32) {
        (self.pos, self.line, self.column)
    }

    fn span_from(&self, mark: (usize, u32, u32)) -> Span {
        Span::new(mark.0, self.pos.saturating_sub(mark.0), mark.1, mark.2)
    }

    fn error(
        &self,
        code: ErrorCode,
        mark: (usize, u32, u32),
        message: impl Into<String>,
    ) -> Diagnostic {
        let mut end = self.pos;
        if end == mark.0 {
            if let Some(ch) = self.rest().chars().next() {
                end += ch.len_utf8();
            }
        }
        let span = Span::new(mark.0, end.saturating_sub(mark.0), mark.1, mark.2);
        Diagnostic::new(code, message).with_span(span)
    }

    fn tokens(mut self) -> Result<Vec<Token>, Diagnostic> {
        let mut output = Vec::new();
        loop {
            self.skip_trivia()?;
            let mark = self.mark();
            let Some(byte) = self.peek_byte() else {
                output.push(Token {
                    kind: TokenKind::Eof,
                    span: self.span_from(mark),
                });
                return Ok(output);
            };
            let kind = match byte {
                b'{' => {
                    self.advance_char();
                    TokenKind::LeftBrace
                }
                b'}' => {
                    self.advance_char();
                    TokenKind::RightBrace
                }
                b';' => {
                    self.advance_char();
                    TokenKind::Semicolon
                }
                b'/' => {
                    self.advance_char();
                    if self.peek_byte() == Some(b'/') {
                        self.advance_char();
                        while let Some(ch) = self.rest().chars().next() {
                            if ch == '\n' {
                                break;
                            }
                            self.advance_char();
                        }
                        continue;
                    }
                    TokenKind::Slash
                }
                b'=' => {
                    self.advance_char();
                    TokenKind::Equals
                }
                b'#' => self.lex_color(mark)?,
                b'-' | b'0'..=b'9' => self.lex_number_or_dimension(mark)?,
                _ => {
                    let ch = self.rest().chars().next().unwrap_or('\0');
                    if ch.is_ascii_alphabetic() || ch == '_' {
                        self.lex_ident()
                    } else if ch.is_whitespace() {
                        self.advance_char();
                        continue;
                    } else {
                        self.advance_char();
                        return Err(self.error(
                            ErrorCode::ParseUnexpectedToken,
                            mark,
                            format!("unexpected character '{ch}'"),
                        ));
                    }
                }
            };
            output.push(Token {
                kind,
                span: self.span_from(mark),
            });
        }
    }

    fn skip_trivia(&mut self) -> Result<(), Diagnostic> {
        loop {
            match self.rest().chars().next() {
                Some(ch) if ch.is_whitespace() => {
                    self.advance_char();
                }
                Some('/') if self.peek_byte_at(1) == Some(b'/') => {
                    let mark = self.mark();
                    self.advance_char();
                    self.advance_char();
                    while let Some(ch) = self.rest().chars().next() {
                        if ch == '\n' {
                            break;
                        }
                        self.advance_char();
                    }
                    let _ = mark;
                }
                Some('/') => break,
                _ => break,
            }
        }
        Ok(())
    }

    fn lex_ident(&mut self) -> TokenKind {
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                self.advance_char();
            } else {
                break;
            }
        }
        TokenKind::Ident(self.source[start..self.pos].to_owned())
    }

    fn lex_color(&mut self, mark: (usize, u32, u32)) -> Result<TokenKind, Diagnostic> {
        self.advance_char(); // '#'
        let start = self.pos;
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_hexdigit() {
                self.advance_char();
            } else {
                break;
            }
        }
        let digits = &self.source[start..self.pos];
        if let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                return Err(self.error(
                    ErrorCode::ParseInvalidColor,
                    mark,
                    "invalid colour token; expected #rrggbb or #rrggbbaa",
                ));
            }
        }
        if let Some(color) = Color::from_hex(digits) {
            Ok(TokenKind::Color(color))
        } else {
            Err(self
                .error(
                    ErrorCode::ParseInvalidColor,
                    mark,
                    format!("invalid colour '#{digits}'; expected #rrggbb or #rrggbbaa"),
                )
                .with_hint("colours are lowercase or uppercase hex, for example #ff4d8d"))
        }
    }

    fn lex_number_or_dimension(
        &mut self,
        mark: (usize, u32, u32),
    ) -> Result<TokenKind, Diagnostic> {
        let start = self.pos;
        let negative = self.peek_byte() == Some(b'-');
        if negative {
            self.advance_char();
        }
        let integer_start = self.pos;
        while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
            self.advance_char();
        }
        if self.pos == integer_start {
            return Err(self.error(
                ErrorCode::ParseInvalidNumber,
                mark,
                "expected digits after '-'",
            ));
        }
        // `1920x1080` is a dimension token, only in unsigned integer form.
        if !negative
            && self.peek_byte() == Some(b'x')
            && matches!(self.peek_byte_at(1), Some(b'0'..=b'9'))
        {
            let width_text = &self.source[start..self.pos];
            self.advance_char(); // 'x'
            let height_start = self.pos;
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                self.advance_char();
            }
            let height_text = &self.source[height_start..self.pos];
            if self
                .rest()
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
            {
                return Err(self.error(
                    ErrorCode::ParseInvalidDimension,
                    mark,
                    "invalid dimension token; expected WIDTHxHEIGHT with unsigned integers",
                ));
            }
            let width = width_text.parse::<u32>().map_err(|_| {
                self.error(
                    ErrorCode::ParseInvalidDimension,
                    mark,
                    format!("dimension width '{width_text}' does not fit in u32"),
                )
            })?;
            let height = height_text.parse::<u32>().map_err(|_| {
                self.error(
                    ErrorCode::ParseInvalidDimension,
                    mark,
                    format!("dimension height '{height_text}' does not fit in u32"),
                )
            })?;
            return Ok(TokenKind::Dimension(width, height));
        }

        if self.peek_byte() == Some(b'.') {
            self.advance_char();
            let fraction_start = self.pos;
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                self.advance_char();
            }
            if self.pos == fraction_start {
                return Err(self.error(
                    ErrorCode::ParseInvalidNumber,
                    mark,
                    "expected digits after the decimal point",
                ));
            }
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            self.advance_char();
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                self.advance_char();
            }
            let exponent_start = self.pos;
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                self.advance_char();
            }
            if self.pos == exponent_start {
                return Err(self.error(
                    ErrorCode::ParseInvalidNumber,
                    mark,
                    "expected digits in the exponent",
                ));
            }
        }
        if let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_alphabetic() || ch == '_' || ch == '#' {
                return Err(self
                    .error(
                        ErrorCode::ParseInvalidNumber,
                        mark,
                        "invalid number suffix; VEX numbers have no units",
                    )
                    .with_hint("write pixel values as plain numbers, for example 120"));
            }
        }
        let text = &self.source[start..self.pos];
        let value = text.parse::<f64>().map_err(|_| {
            self.error(
                ErrorCode::ParseInvalidNumber,
                mark,
                format!("invalid number '{text}'"),
            )
        })?;
        if !value.is_finite() {
            return Err(self.error(
                ErrorCode::ParseInvalidNumber,
                mark,
                format!("number '{text}' is not finite"),
            ));
        }
        Ok(TokenKind::Number(value))
    }
}
