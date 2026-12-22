//! A set of the characters a pattern reads (Node's `LinearRegExp/CharacterSet.ts`).
//!
//! A character class, an escape such as `\d` or `\p{L}`, the dot and a letter matched without
//! regard to case each come down to one of these. A pattern without the `u` flag reads one
//! UTF-16 code unit at a time, 0 to U+FFFF; one with it reads whole code points.
//!
//! Kept as sorted, non-overlapping inclusive ranges. Membership is a bit test for ASCII - most
//! of what a scan reads - and a binary search over the ranges above it.

/// The last UTF-16 code unit: what a pattern without the `u` flag reads up to.
pub const MAX_CODE_UNIT: u32 = 0xffff;

/// The last code point: what a pattern with the `u` flag reads up to.
pub const MAX_CODE_POINT: u32 = 0x10_ffff;

const ASCII_LIMIT: u32 = 128;

/// A set of code units or code points.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CharacterSet {
    /// `(first, last)`: sorted, never overlapping or touching.
    ranges: Vec<(u32, u32)>,
    /// The ASCII members, a bit each.
    ascii: u128,
}

impl CharacterSet {
    /// From ranges in any order, overlapping or not; one whose first is past its last is none.
    pub fn from_ranges(pairs: impl IntoIterator<Item = (u32, u32)>) -> Self {
        let mut pairs: Vec<(u32, u32)> = pairs
            .into_iter()
            .filter(|(first, last)| first <= last)
            .collect();
        pairs.sort_unstable();
        let mut ranges: Vec<(u32, u32)> = Vec::with_capacity(pairs.len());
        for (first, last) in pairs {
            match ranges.last_mut() {
                Some(previous) if first <= previous.1.saturating_add(1) => {
                    previous.1 = previous.1.max(last);
                }
                _ => ranges.push((first, last)),
            }
        }
        Self::sorted(ranges)
    }

    /// From ranges already sorted and apart.
    fn sorted(ranges: Vec<(u32, u32)>) -> Self {
        let mut ascii = 0u128;
        for &(first, last) in &ranges {
            for character in first..ASCII_LIMIT.min(last.saturating_add(1)) {
                ascii |= 1 << character;
            }
        }
        Self { ranges, ascii }
    }

    /// One character.
    pub fn of(character: u32) -> Self {
        Self::sorted(vec![(character, character)])
    }

    /// Its ranges, in order.
    pub fn ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    /// Whether it holds a character.
    #[inline]
    pub fn has(&self, character: u32) -> bool {
        if character < ASCII_LIMIT {
            return (self.ascii >> character) & 1 == 1;
        }
        let at = self.ranges.partition_point(|range| range.1 < character);
        self.ranges
            .get(at)
            .is_some_and(|range| range.0 <= character)
    }

    /// What either set holds.
    pub fn union(&self, other: &Self) -> Self {
        Self::from_ranges(self.ranges.iter().chain(&other.ranges).copied())
    }

    /// What the set does not hold, up to `max`.
    pub fn complement(&self, max: u32) -> Self {
        let mut ranges = Vec::with_capacity(self.ranges.len() + 1);
        let mut next = 0u32;
        for &(first, last) in &self.ranges {
            if first > max {
                break;
            }
            if first > next {
                ranges.push((next, first - 1));
            }
            next = last.saturating_add(1);
        }
        if next <= max {
            ranges.push((next, max));
        }
        Self::sorted(ranges)
    }

    /// The set as a pattern with the `i` flag and no `u` reads it: a character matches when its
    /// capital is the capital of one the set holds.
    ///
    /// The capital is JavaScript's `Canonicalize`: the character itself where its upper case is
    /// more than one code unit, and where an ASCII letter would be the upper case of one beyond
    /// ASCII (`ſ` is no `s`).
    pub fn ignoring_case(&self) -> Self {
        let mut pairs = self.ranges.clone();
        for &(first, last) in &self.ranges {
            for (low, high, offset) in [(0x41u32, 0x5au32, 0x20i32), (0x61, 0x7a, -0x20)] {
                let (from, to) = (first.max(low), last.min(high));
                if from <= to {
                    pairs.push((
                        from.saturating_add_signed(offset),
                        to.saturating_add_signed(offset),
                    ));
                }
            }
        }
        if self
            .ranges
            .last()
            .is_some_and(|(_, last)| *last >= ASCII_LIMIT)
        {
            let capitals: std::collections::HashSet<u32> = self
                .ranges
                .iter()
                .flat_map(|&(first, last)| first.max(ASCII_LIMIT)..=last.min(MAX_CODE_UNIT))
                .map(canonical)
                .collect();
            pairs.extend(
                (ASCII_LIMIT..=MAX_CODE_UNIT)
                    .filter(|character| capitals.contains(&canonical(*character)))
                    .map(|character| (character, character)),
            );
        }
        Self::from_ranges(pairs)
    }
}

/// JavaScript's `Canonicalize` of a code unit, for a pattern with the `i` flag and no `u`.
fn canonical(unit: u32) -> u32 {
    let Some(character) = char::from_u32(unit) else {
        return unit;
    };
    let mut upper = character.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(capital), None) => {
            let capital = u32::from(capital);
            let is_one_unit = capital <= MAX_CODE_UNIT;
            let leaves_ascii = unit >= ASCII_LIMIT && capital < ASCII_LIMIT;
            if is_one_unit && !leaves_ascii {
                capital
            } else {
                unit
            }
        }
        _ => unit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_sorted_and_joined() {
        let set = CharacterSet::from_ranges([(0x61, 0x7a), (0x30, 0x35), (0x36, 0x39), (5, 4)]);
        assert_eq!(set.ranges(), [(0x30, 0x39), (0x61, 0x7a)]);
        assert!(set.has(0x30) && set.has(0x39) && !set.has(0x3a) && !set.has(0xff10));
        assert_eq!(
            set.complement(MAX_CODE_UNIT).ranges(),
            [(0, 0x2f), (0x3a, 0x60), (0x7b, MAX_CODE_UNIT)]
        );
        assert_eq!(
            CharacterSet::default().complement(MAX_CODE_POINT).ranges(),
            [(0, MAX_CODE_POINT)]
        );
        assert_eq!(
            CharacterSet::of(0x20).union(&set).ranges(),
            [(0x20, 0x20), (0x30, 0x39), (0x61, 0x7a)]
        );
    }

    #[test]
    fn a_character_beyond_ascii_is_found_in_its_range() {
        let set = CharacterSet::from_ranges([(0xa0, 0xa0), (0x660, 0x669), (0x1_0000, 0x1_00ff)]);
        for inside in [0xa0, 0x660, 0x669, 0x1_0000, 0x1_00ff] {
            assert!(set.has(inside));
        }
        for outside in [0x80, 0xa1, 0x65f, 0x66a, 0xffff, 0x1_0100, MAX_CODE_POINT] {
            assert!(!set.has(outside));
        }
    }

    #[test]
    fn case_is_ignored_as_javascript_ignores_it() {
        let ks = CharacterSet::from_ranges([(0x6b, 0x6b), (0x73, 0x73)]).ignoring_case();
        assert!(ks.has(0x4b) && ks.has(0x53));
        // The Kelvin sign and the long s are no K and no S without the `u` flag.
        assert!(!ks.has(0x212a) && !ks.has(0x17f));
        let accented = CharacterSet::of(0xe9).ignoring_case();
        assert!(accented.has(0xc9) && accented.has(0xe9) && !accented.has(0x65));
        // The micro sign and the Greek mu share a capital; ß has none of one character.
        assert!(CharacterSet::of(0xb5).ignoring_case().has(0x3bc));
        assert_eq!(
            CharacterSet::of(0xdf).ignoring_case(),
            CharacterSet::of(0xdf)
        );
    }
}
