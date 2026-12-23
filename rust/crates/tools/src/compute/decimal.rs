//! Exact fixed-point decimal arithmetic (`10^-9` scale) and recursive-descent
//! expression evaluator with zero IEEE-754 floating-point drift.

use anyhow::{bail, Context, Result};

const SCALE: i128 = 1_000_000_000;
const SCALE_DIGITS: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Decimal(i128);

impl Decimal {
    pub const ZERO: Self = Self(0);

    pub fn from_i64(value: i64) -> Result<Self> {
        i128::from(value)
            .checked_mul(SCALE)
            .map(Self)
            .context("decimal overflow")
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim().replace('_', "");
        if trimmed.is_empty() {
            bail!("empty number");
        }
        let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
            (true, r)
        } else if let Some(r) = trimmed.strip_prefix('+') {
            (false, r)
        } else {
            (false, trimmed.as_str())
        };
        if rest.is_empty() {
            bail!("invalid number '{raw}'");
        }
        let (int_str, frac_str) = match rest.split_once('.') {
            Some((i, f)) => {
                if f.contains('.') {
                    bail!("invalid number '{raw}'");
                }
                (i, f)
            }
            None => (rest, ""),
        };
        if int_str.is_empty() && frac_str.is_empty() {
            bail!("invalid number '{raw}'");
        }
        if !int_str.bytes().all(|b| b.is_ascii_digit())
            || !frac_str.bytes().all(|b| b.is_ascii_digit())
        {
            bail!("invalid number '{raw}'");
        }
        let int_part: i128 = if int_str.is_empty() {
            0
        } else {
            int_str
                .parse()
                .with_context(|| format!("number '{raw}' is too large"))?
        };
        let mut frac_scaled: i128 = 0;
        let mut weight = SCALE / 10;
        for (idx, b) in frac_str.bytes().enumerate() {
            let digit = i128::from(b - b'0');
            if idx < SCALE_DIGITS {
                frac_scaled += digit * weight;
                weight /= 10;
            } else if idx == SCALE_DIGITS && digit >= 5 {
                frac_scaled += 1;
            }
        }
        let abs_val = int_part
            .checked_mul(SCALE)
            .and_then(|v| v.checked_add(frac_scaled))
            .with_context(|| format!("number '{raw}' overflows decimal precision"))?;
        let signed = if neg {
            abs_val
                .checked_neg()
                .with_context(|| format!("number '{raw}' overflows decimal precision"))?
        } else {
            abs_val
        };
        Ok(Self(signed))
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .context("decimal addition overflow")
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .context("decimal subtraction overflow")
    }

    pub fn checked_neg(self) -> Result<Self> {
        self.0
            .checked_neg()
            .map(Self)
            .context("decimal negation overflow")
    }

    pub fn abs(self) -> Result<Self> {
        self.0
            .checked_abs()
            .map(Self)
            .context("decimal abs overflow")
    }

    pub fn checked_mul(self, rhs: Self) -> Result<Self> {
        // Split into integer + fractional parts so products of large numbers
        // (up to ~10^20) don't overflow `i128` before dividing by `SCALE`.
        let a_int = self.0 / SCALE;
        let a_frac = self.0 % SCALE;
        let b_int = rhs.0 / SCALE;
        let b_frac = rhs.0 % SCALE;

        let t1 = a_int
            .checked_mul(b_int)
            .and_then(|v| v.checked_mul(SCALE))
            .context("decimal multiplication overflow")?;
        let t2 = a_int
            .checked_mul(b_frac)
            .context("decimal multiplication overflow")?;
        let t3 = a_frac
            .checked_mul(b_int)
            .context("decimal multiplication overflow")?;
        let frac_prod = a_frac * b_frac;
        let t4 = rounded_div(frac_prod, SCALE);

        t1.checked_add(t2)
            .and_then(|v| v.checked_add(t3))
            .and_then(|v| v.checked_add(t4))
            .map(Self)
            .context("decimal multiplication overflow")
    }

    pub fn checked_div(self, rhs: Self) -> Result<Self> {
        if rhs.0 == 0 {
            bail!("division by zero");
        }
        // Try fast exact i128 scaling first; if |self| * SCALE overflows i128,
        // perform long division using quotient/remainder decomposition.
        if let Some(scaled) = self.0.checked_mul(SCALE) {
            return Ok(Self(rounded_div(scaled, rhs.0)));
        }
        let neg = (self.0 < 0) ^ (rhs.0 < 0);
        let num = self.0.unsigned_abs();
        let den = rhs.0.unsigned_abs();
        let q = num / den;
        let r = num % den;
        let q_scaled = q
            .checked_mul(SCALE as u128)
            .context("decimal division overflow")?;
        // r < den; scale r * SCALE iteratively or via u128 if it fits.
        let r_scaled = match r.checked_mul(SCALE as u128) {
            Some(prod) => (prod + den / 2) / den,
            None => {
                // Binary long division for (r * SCALE) / den without u128 overflow.
                let mut rem = r;
                let mut acc: u128 = 0;
                for _ in 0..SCALE_DIGITS {
                    rem *= 10;
                    acc = acc * 10 + (rem / den);
                    rem %= den;
                }
                if rem * 2 >= den {
                    acc += 1;
                }
                acc
            }
        };
        let total = q_scaled
            .checked_add(r_scaled)
            .and_then(|v| i128::try_from(v).ok())
            .context("decimal division overflow")?;
        Ok(Self(if neg { -total } else { total }))
    }

    pub fn checked_rem(self, rhs: Self) -> Result<Self> {
        if rhs.0 == 0 {
            bail!("modulo by zero");
        }
        Ok(Self(self.0 % rhs.0))
    }

    pub fn round(self, digits: u8) -> Result<Self> {
        if digits as usize >= SCALE_DIGITS {
            return Ok(self);
        }
        let step = 10_i128.pow((SCALE_DIGITS as u32) - u32::from(digits));
        let rounded = rounded_div(self.0, step)
            .checked_mul(step)
            .context("decimal round overflow")?;
        Ok(Self(rounded))
    }

    pub fn format(self, precision: Option<u8>) -> String {
        let value = match precision {
            Some(p) => self.round(p.min(SCALE_DIGITS as u8)).unwrap_or(self),
            None => self,
        };
        let sign = if value.0 < 0 { "-" } else { "" };
        let abs = value.0.unsigned_abs();
        let scale = SCALE as u128;
        let int_part = abs / scale;
        let frac_part = abs % scale;
        match precision {
            Some(0) => format!("{sign}{int_part}"),
            Some(p) => {
                let p = (p as usize).min(SCALE_DIGITS);
                let full_frac = format!("{frac_part:09}");
                format!("{sign}{int_part}.{}", &full_frac[..p])
            }
            None => {
                if frac_part == 0 {
                    format!("{sign}{int_part}")
                } else {
                    let full_frac = format!("{frac_part:09}");
                    let trimmed = full_frac.trim_end_matches('0');
                    format!("{sign}{int_part}.{trimmed}")
                }
            }
        }
    }
}

fn rounded_div(num: i128, den: i128) -> i128 {
    let q = num / den;
    let r = num % den;
    if r == 0 {
        return q;
    }
    let same_sign = (num < 0) == (den < 0);
    if r.unsigned_abs().saturating_mul(2) >= den.unsigned_abs() {
        if same_sign {
            q + 1
        } else {
            q - 1
        }
    } else {
        q
    }
}

pub fn eval_expression(expression: &str, precision: Option<u8>) -> Result<String> {
    let tokens = tokenize(expression)?;
    if tokens.is_empty() {
        bail!("expression cannot be empty");
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
    };
    let value = parser.parse_expr()?;
    if parser.pos < parser.tokens.len() {
        bail!(
            "unexpected token near '{}'",
            describe_token(&parser.tokens[parser.pos])
        );
    }
    Ok(value.format(precision))
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(Decimal),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    LParen,
    RParen,
    Comma,
}

fn describe_token(tok: &Token) -> String {
    match tok {
        Token::Number(d) => d.format(None),
        Token::Ident(s) => s.clone(),
        Token::Plus => "+".into(),
        Token::Minus => "-".into(),
        Token::Star => "*".into(),
        Token::Slash => "/".into(),
        Token::Percent => "%".into(),
        Token::LParen => "(".into(),
        Token::RParen => ")".into(),
        Token::Comma => ",".into(),
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        match ch {
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            '*' | '×' => {
                tokens.push(Token::Star);
                i += ch.len_utf8();
            }
            '/' | '÷' => {
                tokens.push(Token::Slash);
                i += ch.len_utf8();
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '0'..='9' | '.' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_digit() || matches!(bytes[i], b'.' | b'_'))
                {
                    i += 1;
                }
                tokens.push(Token::Number(Decimal::parse(&input[start..i])?));
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(Token::Ident(input[start..i].to_ascii_lowercase()));
            }
            _ => bail!("unsupported character '{ch}' in expression"),
        }
    }
    Ok(tokens)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_expr(&mut self) -> Result<Decimal> {
        let mut left = self.parse_term()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Plus => {
                    self.next();
                    left = left.checked_add(self.parse_term()?)?;
                }
                Token::Minus => {
                    self.next();
                    left = left.checked_sub(self.parse_term()?)?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<Decimal> {
        let mut left = self.parse_unary()?;
        while let Some(op) = self.peek().cloned() {
            match op {
                Token::Star => {
                    self.next();
                    left = left.checked_mul(self.parse_unary()?)?;
                }
                Token::Slash => {
                    self.next();
                    left = left.checked_div(self.parse_unary()?)?;
                }
                Token::Percent => {
                    self.next();
                    left = left.checked_rem(self.parse_unary()?)?;
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Decimal> {
        match self.peek().cloned() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                self.parse_unary()?.checked_neg()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Decimal> {
        match self.next().cloned() {
            Some(Token::Number(val)) => {
                // Support postfix percentage literal like `20%` -> `0.20` when NOT followed by primary.
                // Wait: `%` in `10 % 3` is modulo! So treat `%` strictly as binary modulo operator,
                // OR allow `round`/`0.20`. Keeping `%` unambiguously modulo avoids `10 % 3` surprises.
                Ok(val)
            }
            Some(Token::LParen) => {
                let inner = self.parse_expr()?;
                match self.next() {
                    Some(Token::RParen) => Ok(inner),
                    _ => bail!("missing closing ')' in expression"),
                }
            }
            Some(Token::Ident(name)) => {
                if !matches!(self.peek(), Some(Token::LParen)) {
                    bail!("unknown identifier '{name}' in expression");
                }
                self.next();
                let mut args = Vec::new();
                if !matches!(self.peek(), Some(Token::RParen)) {
                    loop {
                        args.push(self.parse_expr()?);
                        match self.peek() {
                            Some(Token::Comma) => {
                                self.next();
                            }
                            Some(Token::RParen) => break,
                            _ => bail!("expected ',' or ')' in call to {name}()"),
                        }
                    }
                }
                self.next();
                eval_function(&name, &args)
            }
            Some(other) => bail!("unexpected token '{}'", describe_token(&other)),
            None => bail!("unexpected end of expression"),
        }
    }
}

fn eval_function(name: &str, args: &[Decimal]) -> Result<Decimal> {
    match name {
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
                parsed.min(SCALE_DIGITS as u8)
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
