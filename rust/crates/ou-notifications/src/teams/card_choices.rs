//! The lists of a Microsoft Teams card (Node's `MicrosoftTeamsCardChoices`). Teams refuses a
//! card over a size, so the longest lists are cut until it fits, and the card says what they
//! leave out.

use ou_markdown::MicrosoftTeamsMessageSize;
use serde_json::{json, Value};

use crate::chat_create::ChoiceList;

/// The card that `build` makes of lists as long as it is given, within `budget` bytes: while it
/// is too large, the longest list loses a quarter. Without a budget all of them are left out.
pub(crate) fn fit_lists(
    mut lengths: Vec<usize>,
    budget: usize,
    build: impl Fn(&[usize]) -> Value,
) -> Value {
    if budget == 0 {
        lengths.fill(0);
    }
    loop {
        let card = build(&lengths);
        if MicrosoftTeamsMessageSize::get_json_size_in_bytes(&card) <= budget {
            return card;
        }
        // Of two as long, the first.
        match lengths.iter_mut().rev().max_by_key(|length| **length) {
            Some(longest) if *longest > 0 => *longest = (*longest - 1).min(*longest * 3 / 4),
            _ => return card,
        }
    }
}

/// The field that picks from the first `shown` choices of a list; none when it shows none.
pub(crate) fn choice_set(id: &str, label: &str, list: &ChoiceList, shown: usize) -> Option<Value> {
    let choices: Vec<Value> = list
        .choices
        .iter()
        .take(shown)
        .map(|choice| json!({ "title": choice.label, "value": choice.id }))
        .collect();
    (!choices.is_empty()).then(|| {
        json!({
            "type": "Input.ChoiceSet",
            "id": id,
            "label": label,
            "style": "compact",
            "choices": choices,
        })
    })
}

/// How many of a list the card leaves out; none when it shows them all. `what` they are:
/// "monitors".
pub(crate) fn not_shown(list: &ChoiceList, shown: usize, what: &str) -> Option<String> {
    let shown = shown.min(list.choices.len());
    let total = list.total;
    match shown {
        _ if shown >= total => None,
        0 => Some(format!(
            "This project has {total} {what}, too many to list in Microsoft Teams."
        )),
        _ => Some(format!(
            "Showing the first {shown} of {total} {what}, by name."
        )),
    }
}

/// A small line under a field of a card.
pub(crate) fn note(text: &str) -> Value {
    json!({
        "type": "TextBlock",
        "text": text,
        "wrap": true,
        "isSubtle": true,
        "size": "Small",
        "spacing": "Small",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(lengths: &[usize]) -> Value {
        json!(lengths
            .iter()
            .map(|length| vec!["choice"; *length])
            .collect::<Vec<_>>())
    }

    fn lengths_within(budget: usize) -> Vec<usize> {
        fit_lists(vec![100, 40, 3], budget, card)
            .as_array()
            .into_iter()
            .flatten()
            .map(|list| list.as_array().map_or(0, Vec::len))
            .collect()
    }

    #[test]
    fn the_longest_list_is_cut_until_the_card_fits() {
        assert_eq!(lengths_within(1_000_000), [100, 40, 3]);
        // Each choice is ten characters, of two bytes each.
        assert_eq!(lengths_within(2_000), [56, 40, 3]);
        assert_eq!(lengths_within(1_000), [23, 22, 3]);
        assert_eq!(lengths_within(20), [0, 0, 0]);
        assert_eq!(lengths_within(0), [0, 0, 0]);
    }
}
