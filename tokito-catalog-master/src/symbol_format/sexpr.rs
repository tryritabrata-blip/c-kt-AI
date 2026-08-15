//! Minimal S-expression lexer/parser for Tokito symbol libraries.

#[derive(Debug, Clone, PartialEq)]
pub enum Sexpr {
    Atom(String),
    List(Vec<Sexpr>),
}

#[derive(Debug)]
pub struct ParseError {
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ParseError {}

pub fn parse(input: &str) -> Result<Sexpr, ParseError> {
    let tokens = tokenize(input)?;
    let mut p = Parser { tokens, pos: 0 };
    let expr = p.parse_expr()?;
    if p.pos < p.tokens.len() {
        return Err(ParseError {
            message: "trailing tokens after expression".into(),
        });
    }
    Ok(expr)
}

#[derive(Clone)]
enum Token {
    LParen,
    RParen,
    Atom(String),
}

fn tokenize(input: &str) -> Result<Vec<Token>, ParseError> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match c {
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b'"' => {
                i += 1;
                // Collect raw bytes (resolving escapes), then decode as UTF-8
                // once — byte-at-a-time `as char` would mangle multi-byte
                // characters (µ, Ω, CJK text in imported KiCad libraries).
                let mut raw: Vec<u8> = Vec::new();
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        match bytes[i] {
                            b'n' => raw.push(b'\n'),
                            b't' => raw.push(b'\t'),
                            b'r' => raw.push(b'\r'),
                            other => raw.push(other),
                        }
                        i += 1;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        raw.push(bytes[i]);
                        i += 1;
                    }
                }
                let s = String::from_utf8(raw).map_err(|_| ParseError {
                    message: "invalid utf-8 in quoted string".into(),
                })?;
                tokens.push(Token::Atom(s));
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'('
                    && bytes[i] != b')'
                {
                    i += 1;
                }
                let atom = std::str::from_utf8(&bytes[start..i])
                    .map_err(|_| ParseError {
                        message: "invalid utf-8 in atom".into(),
                    })?
                    .to_string();
                tokens.push(Token::Atom(atom));
            }
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn parse_expr(&mut self) -> Result<Sexpr, ParseError> {
        match self.peek() {
            Some(Token::LParen) => {
                self.pos += 1;
                let mut items = Vec::new();
                while !matches!(self.peek(), Some(Token::RParen) | None) {
                    items.push(self.parse_expr()?);
                }
                if !matches!(self.peek(), Some(Token::RParen)) {
                    return Err(ParseError {
                        message: "unclosed list".into(),
                    });
                }
                self.pos += 1;
                Ok(Sexpr::List(items))
            }
            Some(Token::Atom(a)) => {
                let a = a.clone();
                self.pos += 1;
                Ok(Sexpr::Atom(a))
            }
            _ => Err(ParseError {
                message: "unexpected token".into(),
            }),
        }
    }
}

/// Escape a string for embedding in a quoted s-expression atom.
pub fn quote_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

pub fn list_head(list: &Sexpr) -> Option<(&str, &[Sexpr])> {
    let Sexpr::List(items) = list else {
        return None;
    };
    let head = items.first()?.as_atom()?;
    Some((head, &items[1..]))
}

impl Sexpr {
    pub fn as_atom(&self) -> Option<&str> {
        match self {
            Sexpr::Atom(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn child_list(&self, head: &str) -> Option<&Sexpr> {
        let Sexpr::List(items) = self else {
            return None;
        };
        for child in items {
            if let Some((h, _)) = list_head(child) {
                if h == head {
                    return Some(child);
                }
            }
        }
        None
    }

    pub fn as_point(&self) -> Option<[f64; 2]> {
        let (_, tail) = list_head(self)?;
        let x: f64 = tail.first()?.as_atom()?.parse().ok()?;
        let y: f64 = tail.get(1)?.as_atom()?.parse().ok()?;
        Some([x, y])
    }

    /// First tail atom of a list parsed as f64 — `(radius 0.5)` → `0.5`.
    pub fn as_f64_tail(&self) -> Option<f64> {
        let (_, tail) = list_head(self)?;
        tail.first()?.as_atom()?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_list() {
        let s = parse("(a (b 1 2) \"c\")").unwrap();
        assert!(matches!(s, Sexpr::List(_)));
    }

    #[test]
    fn quoted_strings_preserve_utf8_and_escapes() {
        let s = parse("(name \"10 µF Ω 抵抗\")").unwrap();
        let Sexpr::List(items) = &s else { panic!() };
        assert_eq!(items[1].as_atom(), Some("10 µF Ω 抵抗"));

        let s = parse(r#"(d "a \"quoted\" word\nnext")"#).unwrap();
        let Sexpr::List(items) = &s else { panic!() };
        assert_eq!(items[1].as_atom(), Some("a \"quoted\" word\nnext"));
    }

    #[test]
    fn quote_string_round_trips() {
        let original = "5V \"rail\" Ω\\path";
        let quoted = quote_string(original);
        let s = parse(&format!("(x {quoted})")).unwrap();
        let Sexpr::List(items) = &s else { panic!() };
        assert_eq!(items[1].as_atom(), Some(original));
    }
}
