//! Re-exports the canonical multilingual code-word vocabulary from [`ou_data_classifier::code_words`].
//!
//! Previously this module duplicated the ~1,800 lines of English/European/Japanese word lists and
//! segmentation rules already owned by `ou-data-classifier`. Keep `ou-data-classifier` as the
//! single source of truth so leak templating and classification never drift.

pub use ou_data_classifier::code_words::other_languages::{
    holds_japanese, inflections_in, is_capitalized_anywhere_in_german,
    is_name_like_in_other_language, is_word_of_language, is_word_of_other_language,
    kept_japanese_parts, read_japanese, CodeWordLanguage, JapanesePart, JapanesePartKind,
    MAX_WORD_LENGTH_OF_OTHER_LANGUAGES,
};
pub use ou_data_classifier::code_words::{
    identifier_parts, inflections_of, is_code_word, is_name_like, is_vocabulary_word,
    japanese_word_parts, WordPart, WordPlace,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_code_words_and_names_follow_node_rules() {
        let start = WordPlace {
            at_sentence_start: true,
        };
        let mid = WordPlace {
            at_sentence_start: false,
        };
        assert!(is_code_word("Payment", start));
        assert!(!is_code_word("Payment", mid));
        assert!(is_code_word("declined", mid));
        assert!(is_code_word("PostgreSQL", mid));
        assert!(is_code_word("Stripe", mid));
        assert!(is_code_word("PaymentService", mid));
        assert!(is_code_word("user_id", mid));
        assert!(!is_code_word("Ada", mid));
        assert!(!is_code_word("Lovelace", mid));
        assert!(!is_code_word("jdoe", mid));
        // Name-like words are kept in lower case or as acronyms, never capitalized.
        assert!(is_code_word("will", mid));
        assert!(!is_code_word("Will", start));
        assert!(!is_code_word("Page", start));
        assert!(is_code_word("POST", mid));
        assert!(!is_code_word("bill_price", mid));
        assert!(is_code_word("getPrice", mid));
        // NEVER_KEPT health words are excluded even via prefix/inflection.
        assert!(!is_code_word("disorder", mid));
        assert!(!is_code_word("depressed", mid));
    }

    #[test]
    fn other_languages_and_japanese_keep_code_words_and_mask_names() {
        let mid = WordPlace {
            at_sentence_start: false,
        };
        // German noun capitalized mid-sentence & compound noun
        assert!(is_code_word("Zahlung", mid));
        assert!(is_code_word("Zahlungsdienst", mid));
        assert!(is_code_word("abgelehnt", mid));
        // French inflected participle
        assert!(is_code_word("refusée", mid));
        assert!(is_code_word("l'utilisateur", mid));
        // Spanish inflected participle
        assert!(is_code_word("rechazadas", mid));
        // Japanese segmentation: 田中さんの注文が失敗しました
        let parts = japanese_word_parts("田中さんの注文が失敗しました");
        assert!(!parts.is_empty());
        assert!(!parts[0].is_kept); // 田中さん
        assert!(parts.iter().any(|p| p.text == "注文" && p.is_kept));
        assert!(parts.iter().any(|p| p.text == "失敗" && p.is_kept));
        assert!(parts.iter().any(|p| p.text == "しました" && p.is_kept));
    }
}
