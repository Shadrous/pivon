//! Evaluator behind `compute` `eval`: one expression, or a few `name = value`
//! lines ending in the values to return. A calculator, not a language: it has
//! no loops, conditions, strings or user-defined functions.

use super::decimal::Decimal;
use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

const MAX_CHARS: usize = 4_000;
const MAX_LINES: usize = 100;
const MAX_DEPTH: usize = 64;

/// Evaluates `input` and returns its value, or `label = value; label = value`
/// when the last line lists several expressions.
pub fn eval_expression(input: &str, precision: Option<u8>) -> Result<String> {
    if input.chars().count() > MAX_CHARS {
        bail!("expression is longer than {MAX_CHARS} characters; split it into several eval calls");
    }
    let tokens = tokenize(input)?;
    let lines: Vec<&[Token]> = tokens
        .split(|token| token.kind == Kind::Newline)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() > MAX_LINES {
        bail!("expression has more than {MAX_LINES} lines; split it into several eval calls");
    }
    let Some((last, earlier)) = lines.split_last() else {
        return Err(rejected("expression is empty"));
    };

    let mut names = HashMap::new();
    for line in earlier {
        if line_target(line).is_none() {
            return Err(rejected(&format!(
                "line '{}' needs a name, as in x = 5, because only the last line is returned",
                source(input, line)
            )));
        }
        eval_line(input, line, &mut names)?;
    }
    let values = eval_line(input, last, &mut names)?;
    if let [(_, value)] = values.as_slice() {
        return Ok(value.format(precision));
    }
    let labelled: Vec<_> = values
        .iter()
        .map(|(label, value)| format!("{label} = {}", value.format(precision)))
        .collect();
    Ok(labelled.join("; "))
}

/// An error for input `eval` cannot read, with what it does accept.
fn rejected(problem: &str) -> anyhow::Error {
    anyhow!(
        "{problem}. eval accepts numbers, + - * / ** % (modulo), parentheses, \
         abs round min max sum avg, # comments and lines like x = 5; \
         the last line is the result, or several separated by commas"
    )
}

/// The name a `name = expression` line sets.
fn line_target<'a>(line: &[Token<'a>]) -> Option<&'a str> {
    match line {
        [name, assign, ..] if name.kind == Kind::Name && assign.kind == Kind::Assign => {
            Some(name.text)
        }
        _ => None,
    }
}

/// The text a run of tokens was written as, on one line.
fn source(input: &str, tokens: &[Token]) -> String {
    let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
        return String::new();
    };
    input[first.start..last.start + last.text.len()]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Evaluates one line into its labelled values, setting its name if it has one.
fn eval_line<'a>(
    input: &str,
    line: &[Token<'a>],
    names: &mut HashMap<&'a str, Decimal>,
) -> Result<Vec<(String, Decimal)>> {
    let target = line_target(line);
    let mut parser = Parser {
        tokens: line,
        pos: if target.is_some() { 2 } else { 0 },
        depth: 0,
        names,
    };
    let mut values = Vec::new();
    loop {
        let start = parser.pos;
        let value = parser.parse_expr()?;
        values.push((source(input, &line[start..parser.pos]), value));
        if target.is_some() || !parser.take(Kind::Comma) {
            break;
        }
    }
    if parser.pos < line.len() {
        return Err(parser.unexpected());
    }
    if let (Some(name), [(_, value)]) = (target, values.as_slice()) {
        names.insert(name, *value);
    }
    Ok(values)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Number(Decimal),
    Name,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Power,
    LParen,
    RParen,
    Comma,
    Assign,
    Newline,
}

impl Kind {
    /// Whether a line ending here carries on to the next one. `%` does not:
    /// `x = 12%` is a percentage, not half a modulo.
    fn continues_line(self) -> bool {
        matches!(
            self,
            Self::Plus
                | Self::Minus
                | Self::Star
                | Self::Slash
                | Self::Power
                | Self::Comma
                | Self::Assign
        )
    }
}

struct Token<'a> {
    kind: Kind,
    text: &'a str,
    start: usize,
}

/// A name in any script, so models can use the words of the user's language.
fn name_length(rest: &str) -> Option<usize> {
    static NAME: OnceLock<Regex> = OnceLock::new();
    NAME.get_or_init(|| Regex::new(r"^[^\W\d]\w*").expect("valid pattern"))
        .find(rest)
        .map(|found| found.len())
}

fn tokenize(input: &str) -> Result<Vec<Token<'_>>> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut open_parens = 0_usize;
    let mut start = 0;
    while let Some(ch) = input[start..].chars().next() {
        let rest = &input[start..];
        let mut len = ch.len_utf8();
        let kind = match ch {
            '\n' if open_parens == 0
                && !tokens.last().is_some_and(|last| last.kind.continues_line()) =>
            {
                Kind::Newline
            }
            _ if ch.is_whitespace() => {
                start += len;
                continue;
            }
            '#' => {
                start += rest.find('\n').unwrap_or(rest.len());
                continue;
            }
            '*' if rest.starts_with("**") => {
                len = 2;
                Kind::Power
            }
            '^' => Kind::Power,
            '+' => Kind::Plus,
            '-' => Kind::Minus,
            '*' | '×' => Kind::Star,
            '/' | '÷' => Kind::Slash,
            '%' => Kind::Percent,
            '=' => Kind::Assign,
            '(' => {
                open_parens += 1;
                Kind::LParen
            }
            ')' => {
                open_parens = open_parens.saturating_sub(1);
                Kind::RParen
            }
            ',' => {
                let is_digit = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_digit);
                let bytes = input.as_bytes();
                if open_parens == 0
                    && is_digit(bytes[..start].last())
                    && is_digit(bytes.get(start + 1))
                {
                    bail!(
                        "a comma separates values: write 1250.40, not 1,250.40, \
                         and put a space after a comma between two values"
                    );
                }
                Kind::Comma
            }
            '0'..='9' | '.' => {
                len = rest
                    .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '_'))
                    .unwrap_or(rest.len());
                Kind::Number(Decimal::parse(&rest[..len])?)
            }
            _ => {
                len = name_length(rest)
                    .ok_or_else(|| rejected(&format!("unsupported character '{ch}'")))?;
                Kind::Name
            }
        };
        tokens.push(Token {
            kind,
            text: &rest[..len],
            start,
        });
        start += len;
    }
    Ok(tokens)
}

struct Parser<'t, 'a> {
    tokens: &'t [Token<'a>],
    pos: usize,
    depth: usize,
    names: &'t HashMap<&'a str, Decimal>,
}

impl Parser<'_, '_> {
    fn take(&mut self, kind: Kind) -> bool {
        let found = self
            .tokens
            .get(self.pos)
            .is_some_and(|token| token.kind == kind);
        if found {
            self.pos += 1;
        }
        found
    }

    fn unexpected(&self) -> anyhow::Error {
        match self.tokens.get(self.pos) {
            Some(token) => rejected(&format!("unexpected '{}'", token.text)),
            None => rejected("a line ends too early"),
        }
    }

    fn parse_expr(&mut self) -> Result<Decimal> {
        let mut left = self.parse_term()?;
        loop {
            if self.take(Kind::Plus) {
                left = left.checked_add(self.parse_term()?)?;
            } else if self.take(Kind::Minus) {
                left = left.checked_sub(self.parse_term()?)?;
            } else {
                return Ok(left);
            }
        }
    }

    fn parse_term(&mut self) -> Result<Decimal> {
        let mut left = self.parse_unary()?;
        loop {
            if self.take(Kind::Star) {
                left = left.checked_mul(self.parse_unary()?)?;
            } else if self.take(Kind::Slash) {
                left = left.checked_div(self.parse_unary()?)?;
            } else if self.take(Kind::Percent) {
                left = left.checked_rem(self.parse_unary()?)?;
            } else {
                return Ok(left);
            }
        }
    }

    /// Every way to nest passes through here, so this is where depth is bounded.
    fn parse_unary(&mut self) -> Result<Decimal> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            bail!("expression is nested too deeply; split it into lines like x = 5");
        }
        let value = if self.take(Kind::Plus) {
            self.parse_unary()?
        } else if self.take(Kind::Minus) {
            self.parse_unary()?.checked_neg()?
        } else {
            self.parse_power()?
        };
        self.depth -= 1;
        Ok(value)
    }

    /// Binds tighter than a sign on its left and takes one on its right, so
    /// `-2 ** 2` is -4, `2 ** -1` is 0.5 and `2 ** 3 ** 2` is 512.
    fn parse_power(&mut self) -> Result<Decimal> {
        let base = self.parse_primary()?;
        if self.take(Kind::Power) {
            base.checked_pow(self.parse_unary()?)
        } else {
            Ok(base)
        }
    }

    fn parse_primary(&mut self) -> Result<Decimal> {
        let Some(token) = self.tokens.get(self.pos) else {
            return Err(self.unexpected());
        };
        match token.kind {
            Kind::Number(value) => {
                self.pos += 1;
                Ok(value)
            }
            Kind::LParen => {
                self.pos += 1;
                let inner = self.parse_expr()?;
                self.close_paren()?;
                Ok(inner)
            }
            Kind::Name => {
                self.pos += 1;
                if self.take(Kind::LParen) {
                    let args = self.parse_args()?;
                    return eval_function(token.text, &args);
                }
                self.names.get(token.text).copied().with_context(|| {
                    format!(
                        "unknown name '{0}'; give it a value on an earlier line, as in {0} = 5",
                        token.text
                    )
                })
            }
            _ => Err(self.unexpected()),
        }
    }

    fn parse_args(&mut self) -> Result<Vec<Decimal>> {
        let mut args = Vec::new();
        if self.take(Kind::RParen) {
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if !self.take(Kind::Comma) {
                self.close_paren()?;
                return Ok(args);
            }
        }
    }

    fn close_paren(&mut self) -> Result<()> {
        if self.take(Kind::RParen) {
            Ok(())
        } else if self.pos < self.tokens.len() {
            Err(self.unexpected())
        } else {
            Err(rejected("missing closing ')'"))
        }
    }
}

fn eval_function(name: &str, args: &[Decimal]) -> Result<Decimal> {
    match name.to_ascii_lowercase().as_str() {
        "abs" => {
            if args.len() != 1 {
                bail!("abs() expects 1 argument");
            }
            args[0].abs()
        }
        "round" => {
            if args.is_empty() || args.len() > 2 {
                bail!("round() expects 1 or 2 arguments");
            }
            let digits = if args.len() == 2 {
                let d = args[1].format(None);
                let parsed: u8 = d
                    .parse()
                    .with_context(|| format!("round() precision '{d}' must be 0..=9"))?;
                parsed.min(9)
            } else {
                0
            };
            args[0].round(digits)
        }
        "min" => args
            .iter()
            .copied()
            .min()
            .context("min() requires at least 1 argument"),
        "max" => args
            .iter()
            .copied()
            .max()
            .context("max() requires at least 1 argument"),
        "sum" => {
            let mut acc = Decimal::ZERO;
            for &arg in args {
                acc = acc.checked_add(arg)?;
            }
            Ok(acc)
        }
        "avg" => {
            if args.is_empty() {
                bail!("avg() requires at least 1 argument");
            }
            let mut acc = Decimal::ZERO;
            for &arg in args {
                acc = acc.checked_add(arg)?;
            }
            let count = Decimal::from_i64(args.len() as i64)?;
            acc.checked_div(count)
        }
        _ => bail!("unknown function '{name}'; supported: abs, round, min, max, sum, avg"),
    }
}
