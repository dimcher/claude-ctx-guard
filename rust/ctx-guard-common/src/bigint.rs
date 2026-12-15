use std::cmp::Ordering;

/// Python's unbounded `int`, limited to what the compiled tools do with one: decimal text, add,
/// subtract, multiply by a small number, compare, and convert to and from `float` the way CPython rounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigInt {
    negative: bool,
    magnitude: Vec<u32>,
}

const DECIMAL_CHUNK: u64 = 1_000_000_000;

impl BigInt {
    pub fn zero() -> BigInt {
        BigInt {
            negative: false,
            magnitude: Vec::new(),
        }
    }

    pub fn from_i64(value: i64) -> BigInt {
        let mut out = BigInt::from_u128(value.unsigned_abs() as u128);
        out.negative = value < 0;
        out.normalized()
    }

    pub fn from_u128(mut value: u128) -> BigInt {
        let mut magnitude = Vec::new();
        while value > 0 {
            magnitude.push(value as u32);
            value >>= 32;
        }
        BigInt {
            negative: false,
            magnitude,
        }
    }

    /// Decimal text with an optional sign, as JSON writes an integer.
    pub fn parse(text: &str) -> Option<BigInt> {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut magnitude: Vec<u32> = Vec::new();
        for chunk in digits.as_bytes().chunks(9) {
            let scale = 10u64.pow(chunk.len() as u32);
            let value = chunk
                .iter()
                .fold(0u64, |acc, b| acc * 10 + (b - b'0') as u64);
            mul_add_small(&mut magnitude, scale, value);
        }
        Some(
            BigInt {
                negative,
                magnitude,
            }
            .normalized(),
        )
    }

    fn normalized(mut self) -> BigInt {
        self.magnitude = trimmed(self.magnitude);
        if self.magnitude.is_empty() {
            self.negative = false;
        }
        self
    }

    pub fn is_zero(&self) -> bool {
        self.magnitude.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn to_i64(&self) -> Option<i64> {
        if self.magnitude.len() > 2 {
            return None;
        }
        let value = low_u64(&self.magnitude) as i128;
        i64::try_from(if self.negative { -value } else { value }).ok()
    }

    pub fn negated(&self) -> BigInt {
        BigInt {
            negative: !self.negative,
            magnitude: self.magnitude.clone(),
        }
        .normalized()
    }

    pub fn add(&self, other: &BigInt) -> BigInt {
        if self.negative == other.negative {
            return BigInt {
                negative: self.negative,
                magnitude: add_magnitudes(&self.magnitude, &other.magnitude),
            }
            .normalized();
        }
        let (negative, magnitude) = match cmp_magnitudes(&self.magnitude, &other.magnitude) {
            Ordering::Less => (
                other.negative,
                sub_magnitudes(&other.magnitude, &self.magnitude),
            ),
            _ => (
                self.negative,
                sub_magnitudes(&self.magnitude, &other.magnitude),
            ),
        };
        BigInt {
            negative,
            magnitude,
        }
        .normalized()
    }

    pub fn mul_small(&self, factor: u64) -> BigInt {
        let mut magnitude = self.magnitude.clone();
        mul_add_small(&mut magnitude, factor, 0);
        BigInt {
            negative: self.negative,
            magnitude,
        }
        .normalized()
    }

    pub fn sub(&self, other: &BigInt) -> BigInt {
        self.add(&other.negated())
    }

    pub fn abs(&self) -> BigInt {
        BigInt {
            negative: false,
            magnitude: self.magnitude.clone(),
        }
    }

    pub fn bit_length(&self) -> u64 {
        magnitude_bits(&self.magnitude)
    }

    /// `float(n)`: rounded half to even; `None` where Python raises `OverflowError`.
    pub fn to_f64(&self) -> Option<f64> {
        let magnitude = rounded_magnitude(&self.magnitude, false)?;
        Some(if self.negative { -magnitude } else { magnitude })
    }

    /// `n / d` for a positive `d`, rounded once as CPython's true division does; `None` on overflow.
    pub fn div_to_f64(&self, divisor: u64) -> Option<f64> {
        let bits = self.bit_length();
        if bits <= 53 && divisor < (1 << 53) {
            return self.to_f64().map(|n| n / divisor as f64);
        }
        let divisor_bits = 64 - divisor.leading_zeros() as u64;
        let shift = (56 + divisor_bits).saturating_sub(bits);
        let shifted = shl_magnitude(&self.magnitude, shift);
        let (quotient, remainder) = divmod_small(&shifted, divisor);
        let magnitude = rounded_magnitude(&quotient, remainder != 0)?;
        let scaled = scale(magnitude, -(shift as i64));
        if scaled.is_infinite() {
            return None;
        }
        Some(if self.negative { -scaled } else { scaled })
    }

    /// `int(x)` for a finite float: the value with its fraction cut off.
    pub fn from_f64_trunc(value: f64) -> Option<BigInt> {
        if !value.is_finite() {
            return None;
        }
        let bits = value.trunc().abs().to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as i64;
        if exponent == 0 {
            return Some(BigInt::zero());
        }
        let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
        let shift = exponent - 1075;
        let magnitude = if shift >= 0 {
            shl_magnitude(&BigInt::from_u128(mantissa as u128).magnitude, shift as u64)
        } else {
            BigInt::from_u128((mantissa >> (-shift) as u64) as u128).magnitude
        };
        Some(
            BigInt {
                negative: value < 0.0,
                magnitude,
            }
            .normalized(),
        )
    }

    /// Exact comparison with a float, as Python compares `int` and `float`; `None` for NaN.
    pub fn cmp_f64(&self, other: f64) -> Option<Ordering> {
        if other.is_nan() {
            return None;
        }
        if other.is_infinite() {
            return Some(if other > 0.0 {
                Ordering::Less
            } else {
                Ordering::Greater
            });
        }
        let whole = BigInt::from_f64_trunc(other)?;
        Some(self.cmp(&whole).then_with(|| fraction_order(other)))
    }
}

fn fraction_order(other: f64) -> Ordering {
    let fraction = other - other.trunc();
    if fraction > 0.0 {
        Ordering::Less
    } else if fraction < 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

impl std::fmt::Display for BigInt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&decimal_text(self))
    }
}

fn decimal_text(value: &BigInt) -> String {
    if value.is_zero() {
        return "0".to_string();
    }
    let mut chunks = Vec::new();
    let mut rest = value.magnitude.clone();
    while !rest.is_empty() {
        let (quotient, remainder) = divmod_small(&rest, DECIMAL_CHUNK);
        chunks.push(remainder);
        rest = quotient;
    }
    let mut out = String::from(if value.negative { "-" } else { "" });
    let mut parts = chunks.iter().rev();
    if let Some(first) = parts.next() {
        out.push_str(&first.to_string());
    }
    for part in parts {
        out.push_str(&format!("{part:09}"));
    }
    out
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &BigInt) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &BigInt) -> Ordering {
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_magnitudes(&self.magnitude, &other.magnitude),
            (true, true) => cmp_magnitudes(&other.magnitude, &self.magnitude),
        }
    }
}

fn trimmed(mut magnitude: Vec<u32>) -> Vec<u32> {
    while magnitude.last() == Some(&0) {
        magnitude.pop();
    }
    magnitude
}

fn low_u64(magnitude: &[u32]) -> u64 {
    let low = magnitude.first().copied().unwrap_or(0) as u64;
    let high = magnitude.get(1).copied().unwrap_or(0) as u64;
    low | (high << 32)
}

fn mul_add_small(magnitude: &mut Vec<u32>, factor: u64, addend: u64) {
    let mut carry = addend as u128;
    for limb in magnitude.iter_mut() {
        let product = *limb as u128 * factor as u128 + carry;
        *limb = product as u32;
        carry = product >> 32;
    }
    while carry > 0 {
        magnitude.push(carry as u32);
        carry >>= 32;
    }
}

fn add_magnitudes(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    let mut carry = 0u64;
    for index in 0..a.len().max(b.len()) {
        let sum = *a.get(index).unwrap_or(&0) as u64 + *b.get(index).unwrap_or(&0) as u64 + carry;
        out.push(sum as u32);
        carry = sum >> 32;
    }
    if carry > 0 {
        out.push(carry as u32);
    }
    out
}

fn sub_magnitudes(larger: &[u32], smaller: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(larger.len());
    let mut borrow = 0i64;
    for (index, limb) in larger.iter().enumerate() {
        let mut diff = *limb as i64 - *smaller.get(index).unwrap_or(&0) as i64 - borrow;
        borrow = 0;
        if diff < 0 {
            diff += 1 << 32;
            borrow = 1;
        }
        out.push(diff as u32);
    }
    trimmed(out)
}

fn cmp_magnitudes(a: &[u32], b: &[u32]) -> Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

fn magnitude_bits(magnitude: &[u32]) -> u64 {
    match magnitude.last() {
        None => 0,
        Some(top) => (magnitude.len() as u64 - 1) * 32 + (32 - top.leading_zeros() as u64),
    }
}

fn shl_magnitude(magnitude: &[u32], shift: u64) -> Vec<u32> {
    let bits = (shift % 32) as u32;
    let mut out = vec![0u32; (shift / 32) as usize];
    let mut carry = 0u32;
    for limb in magnitude {
        if bits == 0 {
            out.push(*limb);
        } else {
            out.push((limb << bits) | carry);
            carry = limb >> (32 - bits);
        }
    }
    if carry > 0 {
        out.push(carry);
    }
    trimmed(out)
}

fn shr_magnitude(magnitude: &[u32], shift: u64) -> Vec<u32> {
    let limbs = (shift / 32) as usize;
    let bits = (shift % 32) as u32;
    if limbs >= magnitude.len() {
        return Vec::new();
    }
    let rest = &magnitude[limbs..];
    let out = (0..rest.len())
        .map(|index| {
            let low = rest[index] as u64;
            let high = *rest.get(index + 1).unwrap_or(&0) as u64;
            (((high << 32) | low) >> bits) as u32
        })
        .collect();
    trimmed(out)
}

fn any_bit_below(magnitude: &[u32], shift: u64) -> bool {
    let limbs = (shift / 32) as usize;
    let bits = (shift % 32) as u32;
    let whole = magnitude.iter().take(limbs).any(|limb| *limb != 0);
    let partial = bits > 0
        && magnitude
            .get(limbs)
            .is_some_and(|l| l & ((1 << bits) - 1) != 0);
    whole || partial
}

fn divmod_small(magnitude: &[u32], divisor: u64) -> (Vec<u32>, u64) {
    let mut quotient = vec![0u32; magnitude.len()];
    let mut remainder = 0u128;
    for (index, limb) in magnitude.iter().enumerate().rev() {
        let current = (remainder << 32) | *limb as u128;
        quotient[index] = (current / divisor as u128) as u32;
        remainder = current % divisor as u128;
    }
    (trimmed(quotient), remainder as u64)
}

/// The magnitude as a float, rounded once. `sticky` says nonzero bits lie below it; callers
/// pass it only with at least 56 significant bits, so it sits under the rounding bit.
fn rounded_magnitude(magnitude: &[u32], sticky: bool) -> Option<f64> {
    let bits = magnitude_bits(magnitude);
    let shift = bits.saturating_sub(64);
    let top = low_u64(&shr_magnitude(magnitude, shift));
    let lost = sticky || any_bit_below(magnitude, shift);
    let value = scale((top | lost as u64) as f64, shift as i64);
    value.is_finite().then_some(value)
}

fn scale(mut value: f64, mut shift: i64) -> f64 {
    while shift != 0 && value.is_finite() && value != 0.0 {
        let step = shift.clamp(-1000, 1000);
        value *= 2f64.powi(step as i32);
        shift -= step;
    }
    value
}

#[cfg(test)]
mod tests {
    use super::BigInt;
    use std::cmp::Ordering;

    fn big(text: &str) -> BigInt {
        BigInt::parse(text).unwrap()
    }

    #[test]
    fn mul_small_keeps_the_sign_and_carries() {
        assert_eq!(big("-7").mul_small(86400).to_string(), "-604800");
        assert_eq!(
            big("99999999999999999999").mul_small(86400).to_string(),
            "8639999999999999999913600"
        );
        assert_eq!(big("-5").mul_small(0).to_string(), "0");
    }

    #[test]
    fn decimal_text_round_trips() {
        for text in [
            "0",
            "7",
            "-12",
            "4294967296",
            "123456789012345678901234567890",
        ] {
            assert_eq!(big(text).to_string(), text);
        }
        assert_eq!(big("-0").to_string(), "0");
    }

    #[test]
    fn adds_and_subtracts_across_signs() {
        assert_eq!(big("5").sub(&big("12")).to_string(), "-7");
        assert_eq!(
            big("18446744073709551615").add(&big("1")).to_string(),
            "18446744073709551616"
        );
    }

    #[test]
    fn converts_to_float_rounding_half_to_even() {
        assert_eq!(big("9007199254740993").to_f64(), Some(9007199254740992.0));
        assert_eq!(big("9007199254740995").to_f64(), Some(9007199254740996.0));
        assert_eq!(
            big("9007199254740993000000000001").to_f64(),
            Some(9.007199254740993e27)
        );
        assert_eq!(BigInt::parse(&"9".repeat(400)).unwrap().to_f64(), None);
    }

    #[test]
    fn divides_with_one_rounding() {
        assert_eq!(big("1").div_to_f64(3), Some(1.0 / 3.0));
        assert_eq!(
            big("123456789012345678901234567").div_to_f64(7),
            Some(1.763668414462081e25)
        );
    }

    #[test]
    fn truncates_floats_exactly() {
        assert_eq!(BigInt::from_f64_trunc(-2.9).unwrap().to_string(), "-2");
        assert_eq!(
            BigInt::from_f64_trunc(1e22).unwrap().to_string(),
            "10000000000000000000000"
        );
    }

    #[test]
    fn compares_with_floats_exactly() {
        assert_eq!(
            big("9007199254740993").cmp_f64(9007199254740992.0),
            Some(Ordering::Greater)
        );
        assert_eq!(big("2").cmp_f64(2.5), Some(Ordering::Less));
        assert_eq!(big("2").cmp_f64(f64::NAN), None);
    }
}
