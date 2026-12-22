//! What the names-and-addresses model finds in a text, and how the scanner judges it (Node's
//! `Model/RecognizedEntity.ts` and `Model/ModelTextReading.ts`).
//!
//! The model reads free text inside the scanner and says where people's names and street addresses
//! are, and how sure it is. This is all the rest of the scanner sees of it: positions in a text it
//! already holds, never a copy of a value, so the same rules that turn a pattern's candidate into
//! a finding turn a model's into one too. The model itself is not part of this crate: a scan that
//! has none hands in nothing, and finds names by a field's name and by a URL's parameter's.

use crate::data_confidence::DataConfidence;
use crate::js::{is_js_white_space, JsStr, JsString};
use crate::percent_decoded_text::PercentDecodedText;
use crate::regexp::unicode::is_letter_or_number;
use crate::regexp::Regex;
use std::sync::LazyLock;

/// The data types the model finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecognizedDataType {
    /// A person's name.
    PersonName,
    /// A street address.
    PostalAddress,
}

impl RecognizedDataType {
    /// The data type's id.
    pub fn id(self) -> &'static str {
        match self {
            Self::PersonName => "person-name",
            Self::PostalAddress => "postal-address",
        }
    }

    /// The words that, near one the model found, say what it is.
    pub(crate) fn keywords(self) -> &'static [JsString] {
        match self {
            Self::PersonName => &PERSON_NAME_KEYWORDS,
            Self::PostalAddress => &POSTAL_ADDRESS_KEYWORDS,
        }
    }

    /// Whether a value of the type is a known placeholder.
    pub fn is_test_value(self, value: JsStr<'_>) -> bool {
        match self {
            Self::PersonName => is_test_person_name(value),
            Self::PostalAddress => is_test_street_address(value),
        }
    }
}

/// A name or an address the model found in a text it read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecognizedEntity {
    /// What it found.
    pub data_type: RecognizedDataType,
    /// Where it starts in the text, in UTF-16 code units.
    pub start: usize,
    /// Where it ends.
    pub end: usize,
    /// The model's mean probability over the entity's words, from 0 to 1.
    pub score: f64,
}

/// Below this mean probability the model is unsure, and its finding is Low. Chosen on the test
/// set: of the model's findings with less, as many were wrong as right.
pub const UNSURE_SCORE: f64 = 0.6;

static PERSON_NAME_KEYWORDS: LazyLock<Vec<JsString>> = LazyLock::new(|| {
    crate::detector::js_strings(&[
        "name",
        "full name",
        "first name",
        "last name",
        "surname",
        "customer",
        "client",
        "contact",
        "patient",
        "mr",
        "mrs",
        "dear",
        "signed by",
        "nombre",
        "apellido",
        "cliente",
        "sr",
        "sra",
        "señor",
        "señora",
        "estimado",
        "estimada",
        "herr",
        "frau",
        "kunde",
        "kundin",
        "vorname",
        "nachname",
        "nom",
        "prénom",
        "monsieur",
        "madame",
        "mme",
        "nome",
        "cognome",
        "signor",
        "signora",
        "gentile",
        "senhor",
        "senhora",
        "exmo",
        "exma",
        "naam",
        "klant",
        "meneer",
        "mevrouw",
        "heer",
        "geachte",
    ])
});

static POSTAL_ADDRESS_KEYWORDS: LazyLock<Vec<JsString>> = LazyLock::new(|| {
    crate::detector::js_strings(&[
        "address",
        "street",
        "ship to",
        "bill to",
        "deliver",
        "delivery",
        "residence",
        "lives at",
        "dirección",
        "domicilio",
        "envío",
        "entrega",
        "adresse",
        "anschrift",
        "lieferadresse",
        "wohnhaft",
        "livraison",
        "domicile",
        "indirizzo",
        "consegna",
        "residenza",
        "endereço",
        "morada",
        "adres",
        "bezorgadres",
        "woonadres",
        "levering",
    ])
});

/// A value as it is compared and counted: its spaces collapsed.
pub fn normalize_recognized_value(value: JsStr<'_>) -> JsString {
    let mut normalized = JsString::with_capacity(value.len());
    let mut spaces = 0usize;
    for unit in value.units() {
        if is_js_white_space(*unit) {
            // At most 64 of them are one.
            if spaces.is_multiple_of(64) {
                normalized.push_unit(0x20);
            }
            spaces += 1;
        } else {
            spaces = 0;
            normalized.push_unit(*unit);
        }
    }
    JsString::from(normalized.as_js().trim())
}

/// Known placeholders, lower case: the names documentation, forms and test data use, in the
/// model's languages. Counted apart, never findings.
const TEST_PERSON_NAMES: &[&str] = &[
    "jane doe",
    "john doe",
    "john smith",
    "jane smith",
    "joe bloggs",
    "joe public",
    "john q. public",
    "max mustermann",
    "erika mustermann",
    "juan pérez",
    "juan perez",
    "fulano de tal",
    "jean dupont",
    "marie dupont",
    "mario rossi",
    "jan jansen",
    "jan modaal",
    "test user",
    "john appleseed",
];

const TEST_STREET_ADDRESSES: &[&str] = &[
    "123 main street",
    "123 main st",
    "742 evergreen terrace",
    "1234 main street",
    "musterstraße 1",
    "musterstrasse 1",
    "musterweg 1",
    "calle falsa 123",
    "calle ejemplo 1",
    "1 rue de l'exemple",
    "via roma 1",
    "rua exemplo 123",
    "voorbeeldstraat 1",
];

fn lower_words(value: JsStr<'_>) -> JsString {
    normalize_recognized_value(value).as_js().to_lower_case()
}

/// Whether a name is a known placeholder: Jane Doe, Max Mustermann.
pub fn is_test_person_name(value: JsStr<'_>) -> bool {
    let lower = lower_words(value);
    TEST_PERSON_NAMES.iter().any(|name| lower == *name)
}

/// Whether an address starts with a placeholder street: "123 Main Street, Springfield" is as much
/// a test value as "123 Main Street".
pub fn is_test_street_address(value: JsStr<'_>) -> bool {
    let lower = lower_words(value);
    let lower = lower.as_js();
    TEST_STREET_ADDRESSES.iter().any(|street| {
        lower.starts_with(street)
            && lower
                .at(street.encode_utf16().count())
                .is_none_or(|next| !is_letter_or_number(u32::from(next)))
    })
}

/// How sure a finding the model made is, before its context is read.
pub(crate) fn confidence_of_score(score: f64) -> DataConfidence {
    if score < UNSURE_SCORE {
        DataConfidence::Low
    } else {
        DataConfidence::Medium
    }
}

/// A "+" between two letters: the space a query string writes it for (Jane+Doe).
static PLUS_BETWEEN_LETTERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in(r"(?<=[\p{L}\p{M}])\+(?=\p{L})", "gu"));

/// A text as the names-and-addresses model reads it, together with a mapping back to UTF-16
/// offsets in the original written text (`ModelReading` in Node's `ModelTextReading.ts`).
#[derive(Debug, Clone)]
pub struct ModelReading {
    /// The decoded text handed to the model.
    pub text: String,
    decoded: Option<PercentDecodedText>,
}

impl ModelReading {
    /// Maps a UTF-16 code unit position in `self.text` back to its UTF-16 position in the
    /// original written text.
    pub fn to_written(&self, position: usize) -> usize {
        self.decoded
            .as_ref()
            .map_or(position, |decoded| decoded.to_written(position))
    }
}

/// Decodes percent-escapes and query-string `+` between letters for model input, preserving an
/// exact UTF-16 offset mapping back to the written text (`readingForModel`).
pub fn reading_for_model(text: &str) -> ModelReading {
    let decoded = if text.contains('%') {
        let js = JsString::from(text);
        PercentDecodedText::read(js.as_js())
    } else {
        None
    };
    let readable = match &decoded {
        Some(decoded) => JsString::from(decoded.readable()),
        None => {
            if !text.contains('+') {
                return ModelReading {
                    text: text.to_string(),
                    decoded: None,
                };
            }
            JsString::from(text)
        }
    };
    let readable_str = if readable.as_js().includes("+") {
        PLUS_BETWEEN_LETTERS
            .replace_all(readable.as_js(), |_| JsString::from(" "))
            .to_string()
    } else {
        readable.to_string()
    };
    ModelReading {
        text: readable_str,
        decoded,
    }
}

/// A text as the names-and-addresses model reads it (#11034): as a URL is read, its percent-escapes
/// read and a "+" between two letters as the space a query string means by it. A name the model
/// finds there is judged as it reads: allowed, or a placeholder.
pub fn readable_for_model(text: JsStr<'_>) -> JsString {
    let readable = PercentDecodedText::readable_of(text);
    if !readable.as_js().includes("+") {
        return readable;
    }
    PLUS_BETWEEN_LETTERS.replace_all(readable.as_js(), |_| JsString::from(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn js(text: &str) -> JsString {
        JsString::from(text)
    }

    #[test]
    fn a_placeholder_is_told_whatever_its_case_and_spaces() {
        assert!(is_test_person_name(js(" Jane\u{a0} DOE ").as_js()));
        assert!(!is_test_person_name(js("Jane Doer").as_js()));
        for address in [
            "123 Main Street",
            "123 main st, Springfield",
            "Musterstraße 1 a",
        ] {
            assert!(is_test_street_address(js(address).as_js()), "{address}");
        }
        for address in ["123 Main Streets", "1123 Main Street", "Musterstraße 12"] {
            assert!(!is_test_street_address(js(address).as_js()), "{address}");
        }
    }

    #[test]
    fn a_run_of_spaces_is_one() {
        assert_eq!(
            normalize_recognized_value(js("\n a \t b\u{3000}").as_js()),
            "a b"
        );
        assert_eq!(
            normalize_recognized_value(js(&format!("a{}b", " ".repeat(65))).as_js()),
            "a  b"
        );
    }

    #[test]
    fn the_model_reads_a_text_as_a_url_is_read() {
        assert_eq!(
            readable_for_model(js("Jos%C3%A9+Garc%C3%ADa").as_js()),
            "José García"
        );
        assert_eq!(readable_for_model(js("1+2 C++").as_js()), "1+2 C++");
    }
}
