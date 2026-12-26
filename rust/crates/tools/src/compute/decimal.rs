//! Exact fixed-point decimal arithmetic (`10^-9` scale) with zero IEEE-754
//! floating-point drift.

use anyhow::{bail, Context, Result};

const SCALE: i128 = 1_000_000_000;
const SCALE_DIGITS: usize = 9;
/// Covers daily compounding over 27 years while keeping a power quick to work out.
const MAX_EXPONENT: i128 = 10_000;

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

    /// Raises to a whole power. A negative exponent is one over the positive
    /// power, so `(1 + rate) ** -12` works as in loan formulas.
    pub fn checked_pow(self, exponent: Self) -> Result<Self> {
        let count = exponent.0 / SCALE;
        if exponent.0 % SCALE != 0 || count.abs() > MAX_EXPONENT {
            bail!(
                "exponent {} must be a whole number from -{MAX_EXPONENT} to {MAX_EXPONENT}",
                exponent.format(None)
            );
        }
        let one = Self(SCALE);
        // Below 1 the power runs out of decimals, so there the inverse goes first.
        let invert_first = count < 0 && self.0.unsigned_abs() < SCALE as u128;
        let base = if invert_first {
            one.checked_div(self)?
        } else {
            self
        };
        let mut power = one;
        for _ in 0..count.abs() {
            power = power
                .checked_mul(base)
                .ok()
                .context("the power is too large to calculate")?;
        }
        if count < 0 && !invert_first {
            one.checked_div(power)
        } else {
            Ok(power)
        }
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
