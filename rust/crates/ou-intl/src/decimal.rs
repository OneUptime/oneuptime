//! A number as its decimal digits, rounded as a person would on paper: 1.005 with two digits is
//! 1.01, though the computer's number is a little less than 1.005.

use std::cmp::Ordering;

use crate::value::Value;

/// Which way a number is rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl RoundingMode {
    pub(crate) const NAMES: [&'static str; 9] = [
        "ceil",
        "floor",
        "expand",
        "trunc",
        "halfCeil",
        "halfFloor",
        "halfExpand",
        "halfTrunc",
        "halfEven",
    ];

    pub(crate) fn named(name: &str) -> RoundingMode {
        match name {
            "ceil" => RoundingMode::Ceil,
            "floor" => RoundingMode::Floor,
            "expand" => RoundingMode::Expand,
            "trunc" => RoundingMode::Trunc,
            "halfCeil" => RoundingMode::HalfCeil,
            "halfFloor" => RoundingMode::HalfFloor,
            "halfTrunc" => RoundingMode::HalfTrunc,
            "halfEven" => RoundingMode::HalfEven,
            _ => RoundingMode::HalfExpand,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        RoundingMode::NAMES[self as usize]
    }

    /// Whether the last digit that stays grows, when what is left out compares to half of it so.
    fn grows(self, is_negative: bool, to_half: Ordering, is_odd: bool) -> bool {
        match self {
            RoundingMode::Ceil => !is_negative,
            RoundingMode::Floor => is_negative,
            RoundingMode::Expand => true,
            RoundingMode::Trunc => false,
            RoundingMode::HalfCeil => to_half.then(half(!is_negative)).is_gt(),
            RoundingMode::HalfFloor => to_half.then(half(is_negative)).is_gt(),
            RoundingMode::HalfExpand => to_half.is_ge(),
            RoundingMode::HalfTrunc => to_half.is_gt(),
            RoundingMode::HalfEven => to_half.then(half(is_odd)).is_gt(),
        }
    }
}

fn half(grows: bool) -> Ordering {
    if grows {
        Ordering::Greater
    } else {
        Ordering::Less
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Finite,
    Infinite,
    NotANumber,
}

/// See the module's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decimal {
    pub(crate) is_negative: bool,
    kind: Kind,
    /// Its digits without zeros at either end; none for zero.
    digits: Vec<u8>,
    /// The power of ten of the last one.
    scale: i32,
    /// How many digits are shown at least before and after the point.
    least_integer: i32,
    least_fraction: i32,
    /// The power of ten a word stands for that is written after it: 6 for "1.2 million".
    pub(crate) exponent: i32,
}

/// What a language's rules look at to choose between "1 day" and "2 days".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Operands {
    /// The whole part: exact up to 18 digits, else its last 18 and more than any rule names.
    pub(crate) i: u64,
    /// The digits after the point as they are shown, and how many.
    pub(crate) f: u64,
    pub(crate) v: u32,
    /// The same without zeros at the end.
    pub(crate) t: u64,
    pub(crate) e: u64,
}

impl Decimal {
    fn new(kind: Kind, is_negative: bool) -> Decimal {
        Decimal {
            is_negative,
            kind,
            digits: Vec::new(),
            scale: 0,
            least_integer: 1,
            least_fraction: 0,
            exponent: 0,
        }
    }

    pub(crate) fn of_number(number: f64) -> Decimal {
        if number.is_nan() {
            return Decimal::new(Kind::NotANumber, false);
        }
        if number.is_infinite() {
            return Decimal::new(Kind::Infinite, number < 0.0);
        }
        // The shortest digits that name the number, as JavaScript shows it.
        Decimal::of_digits(&format!("{number:e}"))
    }

    /// The number a script gives a formatter; `BigInt` and texts stay exact.
    pub(crate) fn of_value(value: &Value) -> Decimal {
        let number = value.to_number();
        let text = match value {
            Value::BigInt(text) | Value::Text(text) => text.trim(),
            _ => return Decimal::of_number(number),
        };
        let is_decimal = text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'+' | b'e' | b'E'));
        let is_exact = number.is_finite() && number != 0.0 && is_decimal;
        // A BigInt may be larger than any number.
        if is_exact || (matches!(value, Value::BigInt(_)) && number != 0.0) {
            Decimal::of_digits(text)
        } else {
            Decimal::of_number(number)
        }
    }

    /// Reads "-12.5e3".
    fn of_digits(text: &str) -> Decimal {
        let (text, power) = match text.split_once(['e', 'E']) {
            Some((digits, power)) => (digits, power.parse::<i32>().unwrap_or_default()),
            None => (text, 0),
        };
        let is_negative = text.starts_with('-');
        let text = text.trim_start_matches(['-', '+']);
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        let mut decimal = Decimal::new(Kind::Finite, is_negative);
        decimal.digits = whole
            .bytes()
            .chain(fraction.bytes())
            .map(|byte| byte.wrapping_sub(b'0') % 10)
            .collect();
        decimal.scale = power - i32::try_from(fraction.len()).unwrap_or(i32::MAX);
        decimal.tidy();
        decimal
    }

    fn tidy(&mut self) {
        while self.digits.last() == Some(&0) {
            self.digits.pop();
            self.scale += 1;
        }
        let zeros = self.digits.iter().take_while(|digit| **digit == 0).count();
        self.digits.drain(..zeros);
        if self.digits.is_empty() {
            self.scale = 0;
        }
    }

    pub(crate) fn is_nan(&self) -> bool {
        self.kind == Kind::NotANumber
    }

    pub(crate) fn is_infinite(&self) -> bool {
        self.kind == Kind::Infinite
    }

    /// Whether it has no digits: zero, "NaN" and "∞".
    pub(crate) fn has_no_digits(&self) -> bool {
        self.digits.is_empty()
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.kind == Kind::Finite && self.digits.is_empty()
    }

    fn length(&self) -> i32 {
        i32::try_from(self.digits.len()).unwrap_or(i32::MAX)
    }

    /// The power of ten of its first digit; 0 for zero.
    pub(crate) fn magnitude(&self) -> i32 {
        if self.digits.is_empty() {
            0
        } else {
            self.scale + self.length() - 1
        }
    }

    /// Multiplies it with a power of ten.
    pub(crate) fn shift(&mut self, power: i32) {
        if !self.digits.is_empty() {
            self.scale += power;
        }
    }

    pub(crate) fn show_integer_digits(&mut self, least: usize) {
        self.least_integer = i32::try_from(least).unwrap_or(i32::MAX);
    }

    pub(crate) fn show_fraction_digits(&mut self, least: i32) {
        self.least_fraction = least;
    }

    /// How many digits it shows before the point.
    pub(crate) fn integer_digits(&self) -> i32 {
        let length = if self.digits.is_empty() {
            0
        } else {
            self.scale + self.length()
        };
        length.max(self.least_integer)
    }

    /// How many digits it shows after the point.
    pub(crate) fn fraction_digits(&self) -> i32 {
        (-self.scale).max(0).max(self.least_fraction)
    }

    /// The digit at a power of ten.
    pub(crate) fn digit(&self, power: i32) -> usize {
        let from_end = power - self.scale;
        if from_end < 0 {
            return 0;
        }
        usize::try_from(self.length() - 1 - from_end)
            .ok()
            .and_then(|at| self.digits.get(at))
            .map_or(0, |digit| usize::from(*digit))
    }

    /// Rounds it to a multiple of `step` times ten to the power of `magnitude`.
    pub(crate) fn round(&mut self, magnitude: i32, step: u32, mode: RoundingMode) {
        if self.digits.is_empty() || (step == 1 && self.scale >= magnitude) {
            return;
        }
        // The digits before `magnitude` are divided by the step; those behind it are the rest.
        let (whole, rest) = self.cut_at(magnitude);
        let mut quotient = Vec::with_capacity(whole.len());
        let mut remainder = 0;
        for digit in whole {
            remainder = remainder * 10 + u32::from(digit);
            quotient.push((remainder / step) as u8);
            remainder %= step;
        }
        let is_rest = rest.iter().any(|digit| *digit != 0);
        if remainder != 0 || is_rest {
            // Twice what is left out against the step.
            let first = rest.first().copied().unwrap_or_default();
            let after_first = rest.iter().skip(1).any(|digit| *digit != 0);
            let twice = remainder * 2 + u32::from(first >= 5);
            let is_more = after_first || !matches!(first, 0 | 5);
            let to_half = match twice.cmp(&step) {
                Ordering::Equal if is_more => Ordering::Greater,
                order => order,
            };
            let is_odd = quotient.last().is_some_and(|digit| digit % 2 == 1);
            if mode.grows(self.is_negative, to_half, is_odd) {
                add_one(&mut quotient);
            }
        }
        self.digits = times(&quotient, step);
        self.scale = magnitude;
        self.tidy();
    }

    /// Its digits down to a power of ten, and those behind.
    fn cut_at(&self, magnitude: i32) -> (Vec<u8>, Vec<u8>) {
        let behind = magnitude - self.scale;
        if behind <= 0 {
            let mut whole = self.digits.clone();
            whole.extend(std::iter::repeat_n(0, behind.unsigned_abs() as usize));
            return (whole, Vec::new());
        }
        if behind >= self.length() {
            let zeros = (behind - self.length()) as usize;
            let mut rest = vec![0; zeros.min(2)];
            rest.extend(&self.digits);
            return (Vec::new(), rest);
        }
        let (whole, rest) = self.digits.split_at((self.length() - behind) as usize);
        (whole.to_vec(), rest.to_vec())
    }

    /// What the rules of plurals look at.
    pub(crate) fn operands(&self) -> Operands {
        const MOST: i32 = 18;
        let read = |from: i32, count: i32| {
            (0..count).fold(0_u64, |number, at| {
                number * 10 + self.digit(from - at - self.exponent) as u64
            })
        };
        let digits = if self.digits.is_empty() {
            0
        } else {
            self.magnitude() + self.exponent + 1
        };
        let mut i = read(digits.min(MOST) - 1, digits.clamp(0, MOST));
        if digits > MOST {
            i += 10_u64.pow(MOST as u32);
        }
        let shown = (self.fraction_digits() - self.exponent).clamp(0, MOST);
        let f = read(-1, shown);
        let mut t = f;
        while t != 0 && t % 10 == 0 {
            t /= 10;
        }
        Operands {
            i,
            f,
            v: shown as u32,
            t,
            // No rule means one below zero, but some leave it out: "e != 0..5".
            e: u64::try_from(self.exponent).unwrap_or(u64::MAX),
        }
    }
}

fn add_one(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        if *digit < 9 {
            *digit += 1;
            return;
        }
        *digit = 0;
    }
    digits.insert(0, 1);
}

fn times(digits: &[u8], factor: u32) -> Vec<u8> {
    if factor == 1 {
        return digits.to_vec();
    }
    let mut product = Vec::with_capacity(digits.len() + 4);
    let mut carry = 0;
    for digit in digits.iter().rev() {
        carry += u32::from(*digit) * factor;
        product.push((carry % 10) as u8);
        carry /= 10;
    }
    while carry != 0 {
        product.push((carry % 10) as u8);
        carry /= 10;
    }
    product.reverse();
    product
}
