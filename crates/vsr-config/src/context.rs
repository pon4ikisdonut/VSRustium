use std::collections::BTreeMap;

/// Value stored in a VS Code context key map for `when`-clause evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextValue {
    Bool(bool),
    String(String),
}

impl From<bool> for ContextValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<&str> for ContextValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for ContextValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

/// Active editor/workbench context keys evaluated by VS Code `when` clauses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextKeys {
    values: BTreeMap<String, ContextValue>,
}

impl ContextKeys {
    /// Creates an empty context key map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a boolean context key (chainable builder).
    #[must_use]
    pub fn with_bool(mut self, key: impl Into<String>, value: bool) -> Self {
        self.set_bool(key, value);
        self
    }

    /// Sets a string context key (chainable builder).
    #[must_use]
    pub fn with_str(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.set_str(key, value);
        self
    }

    /// Sets or replaces a boolean context key.
    pub fn set_bool(&mut self, key: impl Into<String>, value: bool) {
        self.values.insert(key.into(), ContextValue::Bool(value));
    }

    /// Sets or replaces a string context key.
    pub fn set_str(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.values.insert(key.into(), ContextValue::String(value.into()));
    }

    /// Looks up a context key value.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&ContextValue> {
        self.values.get(key)
    }

    /// Evaluates whether a key is truthy (unknown keys are falsy).
    #[must_use]
    pub fn is_truthy(&self, key: &str) -> bool {
        match key {
            "true" => true,
            "false" => false,
            _ => match self.values.get(key) {
                Some(ContextValue::Bool(b)) => *b,
                Some(ContextValue::String(s)) => !s.is_empty(),
                None => false,
            },
        }
    }

    /// Returns a string representation for equality comparisons.
    fn as_comparable(&self, key: &str) -> Option<String> {
        match self.values.get(key)? {
            ContextValue::Bool(b) => Some(b.to_string()),
            ContextValue::String(s) => Some(s.clone()),
        }
    }
}

const MAX_WHEN_DEPTH: usize = 64;

/// Evaluates a VS Code `when`-clause expression against [`ContextKeys`].
///
/// Supported syntax: `!`, `&&`, `||`, parentheses `(...)`, equality `==`, inequality `!=`,
/// boolean/string literals (`true`, `false`, `'rust'`, `"rust"`), and context keys such as
/// `editorTextFocus`, `terminalFocus`, `inQuickOpen`, `sideBarVisible`, `panelVisible`,
/// `findWidgetVisible`.
///
/// Malformed expressions safely return `false`.
#[must_use]
pub fn eval_when(expr: &str, ctx: &ContextKeys) -> bool {
    if expr.len() > 4096 {
        return false;
    }
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(tokens) = tokenize(trimmed) else {
        return false;
    };
    let mut parser = Parser { tokens, pos: 0, ctx };
    let result = parser.parse_or(MAX_WHEN_DEPTH);
    if parser.pos != parser.tokens.len() {
        return false;
    }
    result.unwrap_or(false)
}

/// Check a portable condition using the same grammar as the matcher. Require
/// every identifier and literal to be approved, even on a short-circuited side.
#[must_use]
pub fn portable_when(expr: &str, allowed: impl Fn(&str) -> bool) -> bool {
    if expr.len() > 256
        || expr.contains('\\')
        || !expr.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
    {
        return false;
    }
    let Some(tokens) = tokenize(expr) else { return false };
    if tokens.len() > 64
        || tokens.windows(2).any(|pair| {
            matches!(pair[0], Token::Eq | Token::Neq)
                && !matches!(pair[1], Token::Str(_) | Token::Ident(_))
        })
        || !tokens.iter().all(|token| match token {
            Token::Ident(s) | Token::Str(s) => allowed(s),
            _ => true,
        })
    {
        return false;
    }
    let ctx = ContextKeys::default();
    let mut parser = Parser { tokens, pos: 0, ctx: &ctx };
    parser.parse_or(MAX_WHEN_DEPTH).is_some() && parser.pos == parser.tokens.len()
}

/// Prove that two simple conjunctions cannot both match. Used when copying a
/// shortcut without its overrides. Unknown expressions may overlap. In
/// particular, unquoted comparison operands may resolve to other context keys.
#[must_use]
pub fn disjoint_when(a: &str, b: &str) -> bool {
    use Token::{And, Eq, Ident, Neq, Not, Str};
    let terms = |expr: &str| {
        if expr.len() > 256 {
            return None;
        }
        let tokens = tokenize(expr)?;
        (tokens.len() <= 64
            && !tokens.iter().any(|t| matches!(t, Token::Or | Token::LParen | Token::RParen)))
        .then_some(tokens)
    };
    let (Some(a), Some(b)) = (terms(a), terms(b)) else { return false };
    a.split(|t| *t == And).any(|x| {
        b.split(|t| *t == And).any(|y| match (x, y) {
            ([Ident(k)], [Not, Ident(l)]) | ([Not, Ident(k)], [Ident(l)]) => k == l,
            ([Ident(k), Eq, Str(v)], [Ident(l), Eq, Str(w)]) => k == l && v != w,
            ([Ident(k), Eq, v], [Ident(l), Neq, w]) | ([Ident(k), Neq, v], [Ident(l), Eq, w]) => {
                k == l && v == w
            }
            _ => false,
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    And,
    Or,
    Not,
    Eq,
    Neq,
    LParen,
    RParen,
    Str(String),
    Ident(String),
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if tokens.len() >= 256 {
            return None;
        }
        match ch {
            '(' => {
                let _ = chars.next();
                tokens.push(Token::LParen);
            }
            ')' => {
                let _ = chars.next();
                tokens.push(Token::RParen);
            }
            '&' => {
                let _ = chars.next();
                if chars.next() != Some('&') {
                    return None;
                }
                tokens.push(Token::And);
            }
            '|' => {
                let _ = chars.next();
                if chars.next() != Some('|') {
                    return None;
                }
                tokens.push(Token::Or);
            }
            '!' => {
                let _ = chars.next();
                if chars.peek() == Some(&'=') {
                    let _ = chars.next();
                    tokens.push(Token::Neq);
                } else {
                    tokens.push(Token::Not);
                }
            }
            '=' => {
                let _ = chars.next();
                if chars.next() != Some('=') {
                    return None;
                }
                tokens.push(Token::Eq);
            }
            '\'' | '"' => {
                let quote = ch;
                let _ = chars.next();
                let mut buf = String::new();
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        let escaped = chars.next()?;
                        buf.push(escaped);
                    } else if c == quote {
                        closed = true;
                        break;
                    } else {
                        buf.push(c);
                    }
                }
                if !closed {
                    return None;
                }
                tokens.push(Token::Str(buf));
            }
            _ => {
                let mut buf = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || matches!(c, '(' | ')' | '&' | '|' | '!' | '=') {
                        break;
                    }
                    buf.push(c);
                    let _ = chars.next();
                }
                if buf.is_empty() {
                    return None;
                }
                tokens.push(Token::Ident(buf));
            }
        }
    }

    Some(tokens)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    ctx: &'a ContextKeys,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_or(&mut self, remaining: usize) -> Option<bool> {
        let mut lhs = self.parse_and(remaining)?;
        while self.peek() == Some(&Token::Or) {
            let _ = self.bump();
            let rhs = self.parse_and(remaining)?;
            lhs = lhs || rhs;
        }
        Some(lhs)
    }

    fn parse_and(&mut self, remaining: usize) -> Option<bool> {
        let mut lhs = self.parse_not(remaining)?;
        while self.peek() == Some(&Token::And) {
            let _ = self.bump();
            let rhs = self.parse_not(remaining)?;
            lhs = lhs && rhs;
        }
        Some(lhs)
    }

    fn parse_not(&mut self, remaining: usize) -> Option<bool> {
        if self.peek() == Some(&Token::Not) {
            let _ = self.bump();
            return Some(!self.parse_not(remaining.checked_sub(1)?)?);
        }
        self.parse_primary(remaining)
    }

    fn parse_primary(&mut self, remaining: usize) -> Option<bool> {
        if self.peek() == Some(&Token::LParen) {
            let _ = self.bump();
            let val = self.parse_or(remaining.checked_sub(1)?)?;
            if self.bump() != Some(Token::RParen) {
                return None;
            }
            return Some(val);
        }

        let lhs = self.bump()?;
        if matches!(self.peek(), Some(Token::Eq | Token::Neq)) {
            let op = self.bump()?;
            let rhs = self.bump()?;
            let left_val = self.eval_operand(&lhs)?;
            let right_val = self.eval_operand_literal(&rhs);
            let eq = left_val == right_val;
            return Some(if op == Token::Eq { eq } else { !eq });
        }

        match lhs {
            Token::Ident(key) => Some(self.ctx.is_truthy(&key)),
            Token::Str(s) => Some(!s.is_empty()),
            _ => None,
        }
    }

    fn eval_operand(&self, token: &Token) -> Option<String> {
        match token {
            Token::Str(s) => Some(s.clone()),
            Token::Ident(key) => {
                if key == "true" || key == "false" {
                    Some(key.clone())
                } else {
                    Some(self.ctx.as_comparable(key).unwrap_or_default())
                }
            }
            _ => None,
        }
    }

    fn eval_operand_literal(&self, token: &Token) -> String {
        match token {
            Token::Str(s) => s.clone(),
            Token::Ident(s) => self.ctx.as_comparable(s).unwrap_or_else(|| s.clone()),
            _ => String::new(),
        }
    }
}

#[test]
fn disjoint_when_only_accepts_proven_contradictions() {
    for (a, b) in [
        ("editorTextFocus && !terminalFocus", "terminalFocus"),
        ("editorLangId == 'rust'", "editorTextFocus && editorLangId == 'python'"),
        ("resourceScheme == file", "resourceScheme != file"),
    ] {
        assert!(disjoint_when(a, b) && disjoint_when(b, a));
    }
    for b in [
        "editorTextFocus",
        "editorLangId == rust",
        "!editorTextFocus || terminalFocus",
        "editorLangId != 'python'",
        "editorLangId == 'rust'",
    ] {
        assert!(!disjoint_when("editorTextFocus && editorLangId == 'rust'", b));
    }
}

#[test]
fn when_limits_fail_closed() {
    let ctx = ContextKeys::new();
    for n in [64, 66, 10_000] {
        assert_eq!(eval_when(&format!("{}true", "!".repeat(n)), &ctx), n == 64);
        assert_eq!(eval_when(&format!("{}true{}", "(".repeat(n), ")".repeat(n)), &ctx), n == 64);
    }
    assert!(!eval_when(&format!("{}(true)", "!".repeat(64)), &ctx));
    assert!(!eval_when(&format!("{}true", "true || ".repeat(128)), &ctx));
    assert!(!eval_when(&format!("true{}", " ".repeat(4096)), &ctx));
}
