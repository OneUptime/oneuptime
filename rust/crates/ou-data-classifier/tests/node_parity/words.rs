//! Which words are the code's: words of every language the vocabulary reads, people's names,
//! their inflections, casings and identifiers made of them, and Japanese parted into its words.

use crate::{expect_none_differ, fixture, list, text, texts};
use ou_data_classifier::code_words::other_languages::{
    inflections_in, is_capitalized_anywhere_in_german, is_name_like_in_other_language,
    is_word_of_language, is_word_of_other_language, CodeWordLanguage,
};
use ou_data_classifier::code_words::{
    identifier_parts, inflections_of, is_code_word, is_name_like, is_vocabulary_word,
    japanese_word_parts, WordPlace,
};
use serde_json::{json, Value};

fn words() -> Value {
    fixture("words.json")
}

/// The words of one of the fixture's lists, one a line.
fn lines(value: &Value) -> Vec<&str> {
    let all = text(value);
    if all.is_empty() {
        Vec::new()
    } else {
        all.split('\n').collect()
    }
}

fn bit(value: bool) -> char {
    if value {
        '1'
    } else {
        '0'
    }
}

#[test]
fn a_word_is_the_codes_where_node_says_it_is() {
    let fixture = words();
    let mut cases = 0;
    let mut different = Vec::new();
    // By where Node keeps it: at a sentence's start (1), in the middle of one (2), both, neither.
    for (group, words) in list(&fixture["words"]).iter().enumerate() {
        for word in lines(words) {
            cases += 1;
            let at_start = is_code_word(
                word,
                WordPlace {
                    at_sentence_start: true,
                },
            );
            let inside = is_code_word(word, WordPlace::default());
            let found = usize::from(at_start) + 2 * usize::from(inside);
            if found != group {
                different.push(format!("{word:?}: found {found}, node {group}"));
            }
        }
    }
    expect_none_differ("code words", cases, &different);
}

#[test]
fn japanese_is_parted_as_node_parts_it() {
    let fixture = words();
    let mut different = Vec::new();
    for row in list(&fixture["japanese"]) {
        let word = text(&row[0]);
        let parts: Vec<String> = japanese_word_parts(word)
            .into_iter()
            .map(|part| format!("{}{}", bit(part.is_kept), part.text))
            .collect();
        let kept = is_code_word(
            word,
            WordPlace {
                at_sentence_start: true,
            },
        );
        let found = json!([word, parts, usize::from(kept)]);
        if found != *row {
            different.push(format!("found {found}\nnode  {row}"));
        }
    }
    expect_none_differ("japanese", list(&fixture["japanese"]).len(), &different);
}

#[test]
fn a_word_is_read_with_nodes_inflections_and_parts() {
    let fixture = words();
    let mut cases = 0;
    let mut different = Vec::new();
    for row in list(&fixture["bases"]) {
        cases += 1;
        let found = inflections_of(text(&row[0]));
        if found != texts(&row[1]) {
            different.push(format!("{row}: found {found:?}"));
        }
    }
    for row in list(&fixture["inflected"]) {
        cases += 1;
        let found: Vec<Vec<String>> = CodeWordLanguage::ALL
            .into_iter()
            .map(|language| inflections_in(language, text(&row[0])))
            .collect();
        let node: Vec<Vec<String>> = list(&row[1]).iter().map(texts).collect();
        if found != node {
            different.push(format!("{row}: found {found:?}"));
        }
    }
    for row in list(&fixture["parts"]) {
        cases += 1;
        let found = identifier_parts(text(&row[0]));
        if found != texts(&row[1]) {
            different.push(format!("{row}: found {found:?}"));
        }
    }
    expect_none_differ("inflections and parts", cases, &different);
}

#[test]
fn a_lower_case_word_is_in_the_lists_node_has_it_in() {
    let fixture = words();
    let mut cases = 0;
    let mut different = Vec::new();
    for line in lines(&fixture["asked"]) {
        cases += 1;
        let Some((word, node)) = line.rsplit_once(' ') else {
            different.push(format!("{line:?} is a word and its answers"));
            continue;
        };
        let mut found: String = [
            is_vocabulary_word(word),
            is_name_like(word),
            is_word_of_other_language(word),
            is_name_like_in_other_language(word),
            is_capitalized_anywhere_in_german(word),
        ]
        .into_iter()
        .map(bit)
        .collect();
        found.extend(
            CodeWordLanguage::ALL
                .into_iter()
                .map(|language| bit(is_word_of_language(language, word))),
        );
        if found != node {
            different.push(format!("{word:?}: found {found}, node {node}"));
        }
    }
    expect_none_differ("word lists", cases, &different);
}
