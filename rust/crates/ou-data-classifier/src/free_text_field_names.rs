//! Fields named for free text, however short their values (Node's `FreeTextFieldNames.ts`,
//! #10927).
//!
//! The names-and-addresses model reads a field whose values average more than 80 characters. A
//! column of short notes averages less, and reading every field of short values instead let in
//! product names and book titles, which the model reads as people. So a short field is read when
//! its name says a person wrote free text in it: a note, a comment, a remark, a message,
//! instructions, feedback, an observation - in the seven languages the model is measured in. A word
//! of the field's own name counts when it is one of these, or, for words of six letters or more,
//! when it ends with one, as German and Dutch join theirs (Lieferhinweis) - unless the name ends
//! with what says it is about the note, not the note: message_id, comment_count.

use crate::js::{JsStr, JsString};
use unicode_normalization::UnicodeNormalization;

/// The words that name free text.
pub const FREE_TEXT_FIELD_WORDS: &[&str] = &[
    // English
    "note",
    "notes",
    "comment",
    "comments",
    "remark",
    "remarks",
    "memo",
    "memos",
    "message",
    "messages",
    "instruction",
    "instructions",
    "feedback",
    "observation",
    "observations",
    "annotation",
    "annotations",
    // Spanish, Portuguese
    "nota",
    "notas",
    "comentario",
    "comentarios",
    "observacion",
    "observaciones",
    "mensaje",
    "mensajes",
    "instrucciones",
    "observacao",
    "observacoes",
    "mensagem",
    "mensagens",
    // German
    "notiz",
    "notizen",
    "hinweis",
    "hinweise",
    "bemerkung",
    "bemerkungen",
    "kommentar",
    "kommentare",
    "nachricht",
    "nachrichten",
    "anmerkung",
    "anmerkungen",
    // French
    "remarque",
    "remarques",
    "commentaire",
    "commentaires",
    "consigne",
    "consignes",
    // Italian
    "commento",
    "commenti",
    "osservazione",
    "osservazioni",
    "messaggio",
    "messaggi",
    // Dutch
    "notitie",
    "notities",
    "opmerking",
    "opmerkingen",
    "commentaar",
    "bericht",
    "berichten",
    "toelichting",
];

/// A name that ends with one of these is about the note, not the note itself.
const NOT_THE_TEXT_ENDINGS: &[&str] = &[
    "id",
    "ids",
    "uuid",
    "key",
    "hash",
    "count",
    "number",
    "num",
    "type",
    "kind",
    "status",
    "flag",
    "enabled",
    "length",
    "size",
    "at",
    "date",
    "time",
    "timestamp",
    "url",
];

/// The shortest word found at the end of a joined one.
const MIN_JOINED_ENDING: usize = 6;

/// The longest field name read: a field's name is a few words.
const MAX_FIELD_NAME_LENGTH: usize = 256;

/// The words of a field's own name: its last part, its accents gone.
fn own_name_words(field_path: JsStr<'_>) -> Vec<String> {
    let own = field_path
        .slice_to(MAX_FIELD_NAME_LENGTH)
        .units()
        // "." and "›"
        .split(|unit| matches!(unit, 0x2e | 0x203a))
        .map(|part| JsStr::from(part).trim())
        .rfind(|part| !part.is_empty() && *part != "[]")
        .unwrap_or_default();
    let own = if own.ends_with("[]") {
        own.without_last(2)
    } else {
        own
    };
    let mut spaced = String::new();
    let mut previous = ' ';
    for character in own.to_string().nfd() {
        // The accents a letter was written with.
        if ('\u{300}'..='\u{36f}').contains(&character) {
            continue;
        }
        if character.is_ascii_uppercase()
            && (previous.is_ascii_lowercase() || previous.is_ascii_digit())
        {
            spaced.push(' ');
        }
        spaced.push(character);
        previous = character;
    }
    spaced
        .to_lowercase()
        .split(|character: char| !character.is_ascii_lowercase() && !character.is_ascii_digit())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether a field's name says a person wrote free text in it.
pub fn is_free_text_field_name(field_path: &str) -> bool {
    let words = own_name_words(JsString::from(field_path).as_js());
    if words
        .last()
        .is_some_and(|last| NOT_THE_TEXT_ENDINGS.contains(&last.as_str()))
    {
        return false;
    }
    words.iter().any(|word| {
        FREE_TEXT_FIELD_WORDS.contains(&word.as_str())
            || (word.len() > MIN_JOINED_ENDING
                && FREE_TEXT_FIELD_WORDS
                    .iter()
                    .any(|ending| ending.len() >= MIN_JOINED_ENDING && word.ends_with(ending)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_for_free_text_is_told_in_every_language() {
        for name in [
            "orders.delivery_note",
            "customerComments",
            "Lieferhinweis",
            "bezorgopmerking",
            "observación",
            "attributes › comment",
            "notes[]",
            "ticket.messages.[]",
        ] {
            assert!(is_free_text_field_name(name), "{name}");
        }
        for name in [
            "",
            "message_id",
            "comment_count",
            "description",
            "denote",
            "note_type",
            "comment.author",
        ] {
            assert!(!is_free_text_field_name(name), "{name}");
        }
    }
}
