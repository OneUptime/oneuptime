//! The rules of plurals: which of a language's forms ("1 day", "2 days") goes with a number.

use std::collections::HashMap;

use crate::decimal::{Decimal, Operands};
use crate::shared::shared;

/// The names of the forms, as ICU orders them.
pub(crate) const FORMS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

/// A language's rules for amounts ("2 days") or for places in an order ("2nd").
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules {
    /// The condition of each form.
    conditions: Option<&'static HashMap<String, String>>,
    /// The form of "1–2" by those of 1 and 2.
    ranges: &'static [Vec<String>],
}

impl Rules {
    /// The rules of the language named "pt_PT".
    pub(crate) fn new(locale: &str, is_ordinal: bool) -> Rules {
        let plurals = &shared().plurals;
        let sets = if is_ordinal {
            &plurals.ordinals
        } else {
            &plurals.cardinals
        };
        let find = |names: &'static HashMap<String, String>| {
            let mut name = locale;
            loop {
                if let Some(set) = names.get(name) {
                    return Some(set.as_str());
                }
                name = name.rsplit_once('_')?.0;
            }
        };
        Rules {
            conditions: find(sets).and_then(|set| plurals.rules.get(set)),
            ranges: find(&plurals.ranges)
                .and_then(|set| plurals.range_rules.get(set))
                .map_or(&[], Vec::as_slice),
        }
    }

    /// The form that goes with `number`.
    pub(crate) fn form(&self, number: &Decimal) -> &'static str {
        if number.is_nan() || number.is_infinite() {
            return "other";
        }
        let operands = number.operands();
        FORMS
            .into_iter()
            .find(|form| {
                self.conditions
                    .and_then(|conditions| conditions.get(*form))
                    .is_some_and(|condition| holds(condition, &operands))
            })
            .unwrap_or("other")
    }

    /// The form that goes with a range, by those of its ends; "other" where the language has no
    /// rule for them.
    pub(crate) fn form_of_range(&self, first: &str, second: &str) -> &'static str {
        self.ranges
            .iter()
            .find_map(|rule| match rule.as_slice() {
                [start, end, form] if start == first && end == second => {
                    FORMS.into_iter().find(|name| name == form)
                }
                _ => None,
            })
            .unwrap_or("other")
    }

    /// The forms the language has.
    pub(crate) fn forms(&self) -> Vec<&'static str> {
        FORMS
            .into_iter()
            .filter(|form| {
                *form == "other"
                    || self
                        .conditions
                        .is_some_and(|known| known.contains_key(*form))
            })
            .collect()
    }
}

/// Whether "i = 1 and v = 0 or n % 10 = 2..4" holds.
fn holds(condition: &str, operands: &Operands) -> bool {
    condition.split(" or ").any(|either| {
        either
            .split(" and ")
            .all(|relation| relation_holds(relation, operands).unwrap_or(false))
    })
}

/// Whether "n % 10 = 2..4,9" holds; none where it is not such a relation.
fn relation_holds(relation: &str, operands: &Operands) -> Option<bool> {
    let (left, right) = relation.split_once('=')?;
    let (left, is_not) = match left.strip_suffix('!') {
        Some(left) => (left, true),
        None => (left, false),
    };
    let (operand, modulus) = match left.split_once('%') {
        Some((operand, modulus)) => (operand.trim(), modulus.trim().parse().ok()?),
        None => (left.trim(), 0),
    };
    let value = match operand {
        // With digits after the point it is none of the whole numbers the rules name.
        "n" if operands.t != 0 => return Some(is_not),
        "n" | "i" => operands.i,
        "f" => operands.f,
        "t" => operands.t,
        "v" => operands.v.into(),
        "e" | "c" => operands.e,
        _ => return None,
    };
    let value = value.checked_rem(modulus).unwrap_or(value);
    let is_in = right.trim().split(',').any(|range| {
        let (first, last) = range.split_once("..").unwrap_or((range, range));
        match (first.trim().parse::<u64>(), last.trim().parse::<u64>()) {
            (Ok(first), Ok(last)) => (first..=last).contains(&value),
            _ => false,
        }
    });
    Some(is_in != is_not)
}
