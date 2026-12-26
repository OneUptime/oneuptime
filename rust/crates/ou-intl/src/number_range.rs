//! `formatRange` of numbers: "$3 – $5", "3–5 km", "~3" (icu4c/source/i18n/numrange_impl.cpp).

use crate::decimal::Decimal;
use crate::number::{NumberFormat, Prepared};
use crate::value::{joined, Part, Source, Value};

/// The parts of a range, each with the end it is of.
pub(crate) fn range_parts(
    format: &NumberFormat,
    start: &Value,
    end: &Value,
) -> Vec<(Part, Source)> {
    let numbers = [Decimal::of_value(start), Decimal::of_value(end)];
    let is_same = numbers[0] == numbers[1];
    let approximate = numbers[0].clone();
    let [first, second] = numbers.map(|number| format.prepare(number, false));
    let has_same_affixes = first.inner == second.inner && first.middle == second.middle;
    if has_same_affixes && (is_same || first.number == second.number) {
        let prepared = format.prepare(approximate, true);
        let parts = format.with_inner(&prepared, format.write_digits(&prepared.number));
        let parts = format.with_names(prepared.form, format.with_middle(&prepared.middle, parts));
        return parts
            .into_iter()
            .map(|part| (part, Source::Shared))
            .collect();
    }
    two_numbers(format, &first, &second)
}

fn two_numbers(format: &NumberFormat, first: &Prepared, second: &Prepared) -> Vec<(Part, Source)> {
    // A unit is written once; a sign only where it is longer than one letter.
    let shares_middle = first.middle == second.middle && first.middle.letters() > 1;
    let form = format.plurals.form_of_range(first.form, second.form);
    let with_middle = |parts: Vec<Part>, prepared: &Prepared| {
        if shares_middle {
            parts
        } else {
            format.with_middle(&prepared.middle, parts)
        }
    };
    let write = |prepared: &Prepared| {
        let parts = format.with_inner(prepared, format.write_digits(&prepared.number));
        with_middle(parts, prepared)
    };
    // Spaces around the dash where something stands between it and the first number's digits.
    let repeats = first.inner.letters() > 0 || (!shares_middle && first.middle.letters() > 0);
    let (before, rest) = format
        .range
        .split_once("{0}")
        .unwrap_or(("", &format.range));
    let (between, after) = rest.split_once("{1}").unwrap_or((rest, ""));
    let mut between = between.to_string();
    if repeats {
        if !between.starts_with(char::is_whitespace) {
            between.insert(0, ' ');
        }
        if !between.ends_with(char::is_whitespace) {
            between.push(' ');
        }
    }
    // The shared affixes go around both numbers; a mark holds the numbers' place meanwhile.
    let [from, to] = [first, second].map(write);
    let mark = Part::literal("\u{0}");
    let mut around = vec![mark.clone()];
    if shares_middle {
        let (signs, after) = format.middle_around(&first.middle, from.first(), to.last());
        around.splice(0..0, signs);
        around.extend(after);
    }
    let around = format.with_names(form, around);
    let shared = |part: Part| (part, Source::Shared);
    let mut numbers = from
        .into_iter()
        .map(|part| (part, Source::Start))
        .collect::<Vec<_>>();
    numbers.push(shared(Part::literal(between)));
    numbers.extend(to.into_iter().map(|part| (part, Source::End)));
    let mut parts = vec![shared(Part::literal(before))];
    for part in around {
        if part == mark {
            parts.append(&mut numbers);
        } else {
            parts.push(shared(part));
        }
    }
    parts.push(shared(Part::literal(after)));
    parts
}

/// The parts with spaces at the edges of names as texts of their own, and texts of the same end
/// in one.
pub(crate) fn tidy(parts: Vec<(Part, Source)>) -> Vec<(Part, Source)> {
    let mut out = Vec::with_capacity(parts.len());
    let mut rest = parts.into_iter().peekable();
    while let Some((part, source)) = rest.next() {
        let mut same = vec![part];
        while let Some((part, _)) = rest.next_if(|(_, next)| *next == source) {
            same.push(part);
        }
        let same = crate::number_pattern::with_free_spaces(joined(same));
        out.extend(same.into_iter().map(|part| (part, source)));
    }
    out
}
