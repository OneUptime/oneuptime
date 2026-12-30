//! Financial data: cards, bank accounts and wallets (Node's `FinancialDetectors.ts`).
//!
//! A card number is the single most regulated value a store can hold (PCI DSS puts every system
//! that touches one in scope), so the card detector asks the most of a candidate: the Luhn check,
//! a real brand's number range and that brand's length, and - when the number is written in
//! groups - the brand's grouping. A 16-digit order ID passes Luhn one time in ten; it rarely
//! passes all four.
//!
//! Every number and code of a card, a bank or a wallet is read however it is written: in every
//! script's digits, in a URL, and typed wholly in fullwidth.

use crate::data_confidence::DataConfidence;
use crate::detector::{
    alphanumeric_upper, digits_only, is_placeholder_digits, DetectorDefinition, QuickCheck,
    TestValues, Validate,
};
use crate::js::{JsStr, JsString};
use crate::validators::{
    base58_check, base58_version, bech32, iban_mod97, luhn, two_digits, weighted_digit_sum,
};

/// A brand's numbers: the inclusive ranges of their leading digits, and their lengths.
struct CardBrand {
    name: &'static str,
    ranges: &'static [(&'static str, &'static str)],
    lengths: &'static [usize],
}

/// The issuer ranges of the brands that matter, from the brands' own rules.
const CARD_BRANDS: &[CardBrand] = &[
    CardBrand {
        name: "Visa",
        ranges: &[("4", "4")],
        lengths: &[13, 16, 19],
    },
    CardBrand {
        name: "Mastercard",
        ranges: &[("51", "55"), ("2221", "2720")],
        lengths: &[16],
    },
    CardBrand {
        name: "American Express",
        ranges: &[("34", "34"), ("37", "37")],
        lengths: &[15],
    },
    CardBrand {
        name: "Discover",
        ranges: &[("6011", "6011"), ("644", "649"), ("65", "65")],
        lengths: &[16, 17, 18, 19],
    },
    CardBrand {
        name: "Diners Club",
        ranges: &[("300", "305"), ("36", "36"), ("38", "39")],
        lengths: &[14, 15, 16, 17, 18, 19],
    },
    CardBrand {
        name: "JCB",
        ranges: &[("3528", "3589")],
        lengths: &[16, 17, 18, 19],
    },
    CardBrand {
        name: "UnionPay",
        ranges: &[("62", "62")],
        lengths: &[16, 17, 18, 19],
    },
    CardBrand {
        name: "Maestro",
        ranges: &[("50", "50"), ("56", "69")],
        lengths: &[12, 13, 14, 15, 16, 17, 18, 19],
    },
    CardBrand {
        name: "RuPay",
        ranges: &[("60", "60"), ("81", "82"), ("508", "508")],
        lengths: &[16],
    },
];

/// The brand of a card number, from its leading digits and its length.
pub fn card_brand(digits: JsStr<'_>) -> Option<&'static str> {
    let number = digits.to_string();
    CARD_BRANDS
        .iter()
        .find(|brand| {
            brand.lengths.contains(&digits.len())
                && brand.ranges.iter().any(|(low, high)| {
                    number
                        .get(..low.len())
                        .is_some_and(|prefix| (*low..=*high).contains(&prefix))
                })
        })
        .map(|brand| brand.name)
}

/// Whether a run of digits is a card number: its length, a brand's range and that brand's length,
/// and Luhn.
pub fn is_valid_card_number(digits: JsStr<'_>) -> bool {
    (12..=19).contains(&digits.len())
        && !is_placeholder_digits(digits)
        && card_brand(digits).is_some()
        && luhn(digits)
}

/// Published test numbers of the large processors (Stripe, Braintree, Adyen, PayPal) and the card
/// brands. They pass every check above - that is their purpose - and a store full of them is a
/// test environment, not a breach.
const TEST_CARD_NUMBERS: &[&str] = &[
    "4242424242424242",
    "4000056655665556",
    "4000000000000002",
    "4000000000009995",
    "4000000000000069",
    "4000000000000127",
    "4000000000000119",
    "4000002500003155",
    "4000002760003184",
    "4000000000003220",
    "4000000000000077",
    "4111111111111111",
    "4012888888881881",
    "4222222222222",
    "4005519200000004",
    "4009348888881881",
    "4012000033330026",
    "4012000077777777",
    "4217651111111119",
    "4500600000000061",
    "4917610000000000",
    "5555555555554444",
    "2223003122003222",
    "5200828282828210",
    "5105105105105100",
    "5431111111111111",
    "5454545454545454",
    "2222400070000005",
    "5555341244441115",
    "378282246310005",
    "371449635398431",
    "378734493671000",
    "341111111111111",
    "370000000000002",
    "6011111111111117",
    "6011000990139424",
    "6011601160116611",
    "6445644564456445",
    "3056930009020004",
    "36227206271667",
    "30569309025904",
    "38520000023237",
    "3566002020360505",
    "3530111333300000",
    "3566111111111113",
    "6200000000000005",
    "6205500000000000004",
    "6759649826438453",
];

const CARD_KEYWORDS: &[&str] = &[
    "card",
    "credit",
    "debit",
    "visa",
    "mastercard",
    "amex",
    "american express",
    "discover",
    "payment",
    "pan",
    "cc",
    "cardholder",
];

/// A card number written in its brand's groups: 4-4-4-4, or 4-6-5 for American Express and 4-6-4
/// for Diners Club. Writing it that way is itself evidence, so this one is High on its own.
const GROUPED_CARD: DetectorDefinition = DetectorDefinition {
    quick_check: Some(QuickCheck::Digit),
    normalize: Some(digits_only),
    validate: Some(Validate::Value(is_valid_card_number)),
    keywords: CARD_KEYWORDS,
    confidence_without_context: DataConfidence::High,
    specificity: 3,
    is_test_value: Some(TestValues::Samples(TEST_CARD_NUMBERS)),
    ..DetectorDefinition::of(
        "credit-card-number",
        r"(?<![0-9])(?:[0-9]{4}([ -])[0-9]{4}\1[0-9]{4}\1[0-9]{4}|[0-9]{4}([ -])[0-9]{6}\2[0-9]{4,5})(?![0-9])",
    )
};

/// The length of an IBAN in each country that issues them (ISO 13616).
const IBAN_LENGTHS: &[(&str, usize)] = &[
    ("AD", 24),
    ("AE", 23),
    ("AL", 28),
    ("AT", 20),
    ("AZ", 28),
    ("BA", 20),
    ("BE", 16),
    ("BG", 22),
    ("BH", 22),
    ("BI", 27),
    ("BR", 29),
    ("BY", 28),
    ("CH", 21),
    ("CR", 22),
    ("CY", 28),
    ("CZ", 24),
    ("DE", 22),
    ("DJ", 27),
    ("DK", 18),
    ("DO", 28),
    ("EE", 20),
    ("EG", 29),
    ("ES", 24),
    ("FI", 18),
    ("FK", 18),
    ("FO", 18),
    ("FR", 27),
    ("GB", 22),
    ("GE", 22),
    ("GI", 23),
    ("GL", 18),
    ("GR", 27),
    ("GT", 28),
    ("HR", 21),
    ("HU", 28),
    ("IE", 22),
    ("IL", 23),
    ("IQ", 23),
    ("IS", 26),
    ("IT", 27),
    ("JO", 30),
    ("KW", 30),
    ("KZ", 20),
    ("LB", 28),
    ("LC", 32),
    ("LI", 21),
    ("LT", 20),
    ("LU", 20),
    ("LV", 21),
    ("LY", 25),
    ("MC", 27),
    ("MD", 24),
    ("ME", 22),
    ("MK", 19),
    ("MN", 20),
    ("MR", 27),
    ("MT", 31),
    ("MU", 30),
    ("NI", 28),
    ("NL", 18),
    ("NO", 15),
    ("OM", 23),
    ("PK", 24),
    ("PL", 28),
    ("PS", 29),
    ("PT", 25),
    ("QA", 29),
    ("RO", 24),
    ("RS", 22),
    ("RU", 33),
    ("SA", 24),
    ("SC", 31),
    ("SD", 18),
    ("SE", 24),
    ("SI", 19),
    ("SK", 24),
    ("SM", 27),
    ("SO", 23),
    ("ST", 25),
    ("SV", 28),
    ("TL", 23),
    ("TN", 24),
    ("TR", 26),
    ("UA", 29),
    ("VA", 22),
    ("VG", 24),
    ("XK", 20),
    ("YE", 30),
];

/// Whether an IBAN is of its country's length and its mod 97 holds.
pub fn is_valid_iban(iban: JsStr<'_>) -> bool {
    let country = iban.slice_to(2);
    IBAN_LENGTHS
        .iter()
        .any(|(code, length)| country == *code && iban.len() == *length)
        && iban_mod97(iban)
}

/// The examples banks and standards print, which pass every check.
const TEST_IBANS: &[&str] = &[
    "GB82WEST12345698765432",
    "GB33BUKB20201555555555",
    "GB29NWBK60161331926819",
    "DE89370400440532013000",
    "DE75512108001245126199",
    "FR1420041010050500013M02606",
    "NL91ABNA0417164300",
    "ES9121000418450200051332",
    "IT60X0542811101000000123456",
    "CH9300762011623852957",
    "BE68539007547034",
];

fn is_not_placeholder(digits: JsStr<'_>) -> bool {
    !is_placeholder_digits(digits)
}

/// Every ISO 3166-1 alpha-2 code a BIC's country part can hold.
const BIC_COUNTRY_CODES: &str = "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT ZA ZM ZW";

fn is_bic(normalized: JsStr<'_>) -> bool {
    let country = normalized.slice(4, 6);
    country.len() == 2 && BIC_COUNTRY_CODES.split(' ').any(|code| country == code)
}

/// The digits of every script but ASCII, as a pattern's class holds them (Node's
/// `DIGITS_BEYOND_ASCII_CLASS`): what a code of letters and digits is never cut at, written in
/// another script's digits, since such a digit is as much a part of it as an ASCII one (#11200).
/// Written with escapes as Node writes it, so the pattern's source is Node's.
macro_rules! digits_beyond_ascii {
    () => {
        concat!(
            r"\u0660-\u0669\u06F0-\u06F9\u07C0-\u07C9\u0966-\u096F\u09E6-\u09EF\u0A66-\u0A6F",
            r"\u0AE6-\u0AEF\u0B66-\u0B6F\u0BE6-\u0BEF\u0C66-\u0C6F\u0CE6-\u0CEF\u0D66-\u0D6F",
            r"\u0DE6-\u0DEF\u0E50-\u0E59\u0ED0-\u0ED9\u0F20-\u0F29\u1040-\u1049\u1090-\u1099",
            r"\u17E0-\u17E9\u1810-\u1819\u1946-\u194F\u19D0-\u19D9\u1A80-\u1A89\u1A90-\u1A99",
            r"\u1B50-\u1B59\u1BB0-\u1BB9\u1C40-\u1C49\u1C50-\u1C59\uA620-\uA629\uA8D0-\uA8D9",
            r"\uA900-\uA909\uA9D0-\uA9D9\uA9F0-\uA9F9\uAA50-\uAA59\uABF0-\uABF9\uFF10-\uFF19"
        )
    };
}

/// An ABA routing number: nine digits whose first two are a Federal Reserve district (00-12,
/// 21-32, 61-72, 80) and whose weighted sum (3, 7, 1) is a multiple of ten.
pub fn is_valid_routing_number(digits: JsStr<'_>) -> bool {
    digits.len() == 9
        && !is_placeholder_digits(digits)
        && matches!(two_digits(digits, 0), 0..=12 | 21..=32 | 61..=72 | 80)
        && weighted_digit_sum(digits, &[3, 7, 1, 3, 7, 1, 3, 7, 1]) % 10 == 0
}

fn is_not_zeros(digits: JsStr<'_>) -> bool {
    digits != "000000"
}

/// A legacy Bitcoin address: Base58Check with version 0 (pay to public key hash, starting 1) or 5
/// (pay to script hash, starting 3).
fn is_legacy_bitcoin_address(normalized: JsStr<'_>) -> bool {
    matches!(base58_version(normalized), Some(0 | 5)) && base58_check(normalized)
}

fn in_lower_case(value: JsStr<'_>) -> JsString {
    value.to_lower_case()
}

fn is_ethereum_address(normalized: JsStr<'_>) -> bool {
    !is_placeholder_digits(digits_only(normalized.slice_from(2)).as_js())
}

const WALLET_KEYWORDS: &[&str] = &["btc", "bitcoin", "wallet", "address"];

/// Every financial detector, in the order the scanner runs them.
pub(super) const FINANCIAL_DETECTORS: &[DetectorDefinition] = &[
    GROUPED_CARD,
    // 19 digits as 4-4-4-4-3, on a pattern of its own: as an optional tail of the one above, "4539
    // 1488 0343 6467 123" - a card and its code, or an amount - matched as 19 digits, failed the
    // Luhn check, and the 16-digit card in it was never tried.
    DetectorDefinition {
        pattern: r"(?<![0-9])[0-9]{4}([ -])[0-9]{4}\1[0-9]{4}\1[0-9]{4}\1[0-9]{3}(?![0-9])",
        ..GROUPED_CARD
    },
    // A card number as one run of digits: Medium alone, High near card words. A match is all
    // digits; a card column's value can carry separators.
    DetectorDefinition {
        pattern: "(?<![0-9])[0-9]{12,19}(?![0-9])",
        negative_keywords: &[
            "order",
            "tracking",
            "invoice",
            "transaction id",
            "request id",
            "trace",
            "span",
            "timestamp",
        ],
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[0-9][0-9 -]{10,22}[0-9]$", "")),
        ..GROUPED_CARD
    },
    // A card security code, only where it is labelled: three or four digits right after "cvv",
    // "cvc" or "security code" - the word itself, not the end of another. PCI DSS forbids keeping
    // it after authorisation at all, so finding one is always an issue.
    DetectorDefinition {
        quick_check: Some(
            QuickCheck::any_of(&["cvv", "cvc", "cid", "csc", "security code", "verification"])
                .in_lower_case(),
        ),
        flags: "gi",
        keywords: &["cvv", "cvc", "security code", "verification"],
        confidence_without_context: DataConfidence::High,
        specificity: 2,
        field_value_pattern: Some(("^[0-9]{3,4}$", "")),
        ..DetectorDefinition::of(
            "card-verification-code",
            r#"(?<=(?<![A-Za-z0-9])(?:cvv2?|cvc2?|cid|csc|card security code|security code|card verification(?: value| code)?)["']?[ ]{0,3}[:=]?[ ]{0,3}["']?)[0-9]{3,4}(?![0-9])"#,
        )
    },
    // A card expiry, only where it is labelled: "exp 04/27", "expiry: 04/2027".
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["exp", "valid thru", "good thru"]).in_lower_case()),
        flags: "gi",
        keywords: &["card", "exp", "expiry", "expiration"],
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^(?:0[1-9]|1[0-2])[ ]?[/-][ ]?(?:20)?[0-9]{2}$", "")),
        ..DetectorDefinition::of(
            "card-expiration-date",
            r#"(?<=(?<![A-Za-z0-9])(?:exp|expiry|expiration|expires|exp date|expiry date|expiration date|valid thru|good thru)["']?[ ]{0,3}[:=]?[ ]{0,3}["']?)(?:0[1-9]|1[0-2])[ ]?[/-][ ]?(?:20)?[0-9]{2}(?![0-9])"#,
        )
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(alphanumeric_upper),
        validate: Some(Validate::Value(is_valid_iban)),
        keywords: &["iban", "bank", "account", "sepa", "transfer"],
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        is_test_value: Some(TestValues::Samples(TEST_IBANS)),
        ..DetectorDefinition::of(
            "iban",
            "(?<![A-Za-z0-9])[A-Z]{2}[0-9]{2}(?:[ ]?[A-Z0-9]{4}){2,7}(?:[ ]?[A-Z0-9]{1,4})?(?![A-Za-z0-9])",
        )
    },
    // An account number, only right after words that say it is one.
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        validate: Some(Validate::Value(is_not_placeholder)),
        keywords: &[
            "account number",
            "account no",
            "acct",
            "a/c",
            "bank account",
            "account #",
            "kontonummer",
            "numero de compte",
            "numero de cuenta",
            "conto",
        ],
        requires_context: true,
        context_before: 28,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[0-9]{6,17}$", "")),
        ..DetectorDefinition::of(
            "bank-account-number",
            "(?<![0-9-])[0-9]{6,17}(?![0-9-])",
        )
    },
    // A BIC, never cut at a digit of another script: one read in every script's digits whose
    // branch is in Arabic-Indic ones is the whole code, never its first eight letters alone.
    DetectorDefinition {
        validate: Some(Validate::Value(is_bic)),
        keywords: &["swift", "bic", "swift code", "bank identifier"],
        requires_context: true,
        context_before: 24,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[A-Z]{6}[A-Z0-9]{2}(?:[A-Z0-9]{3})?$", "")),
        ..DetectorDefinition::of(
            "swift-bic",
            concat!(
                "(?<![A-Za-z0-9",
                digits_beyond_ascii!(),
                "])[A-Z]{4}[A-Z]{2}[A-Z0-9]{2}(?:[A-Z0-9]{3})?(?![A-Za-z0-9",
                digits_beyond_ascii!(),
                "])"
            ),
        )
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        validate: Some(Validate::Value(is_valid_routing_number)),
        keywords: &["routing", "aba", "rtn", "transit number", "routing number"],
        requires_context: true,
        context_before: 28,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        specificity: 2,
        field_value_pattern: Some(("^[0-9]{9}$", "")),
        ..DetectorDefinition::of(
            "us-bank-routing-number",
            "(?<![0-9-])[0-9]{9}(?![0-9-])",
        )
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["-"])),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_not_zeros)),
        keywords: &["sort code", "sortcode", "sort-code"],
        requires_context: true,
        context_before: 24,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[0-9]{2}-?[0-9]{2}-?[0-9]{2}$", "")),
        ..DetectorDefinition::of(
            "uk-sort-code",
            "(?<![0-9-])[0-9]{2}-[0-9]{2}-[0-9]{2}(?![0-9-])",
        )
    },
    // Four letters for the bank, a zero, then six characters for the branch.
    DetectorDefinition {
        keywords: &["ifsc", "branch", "neft", "rtgs", "imps"],
        specificity: 2,
        ..DetectorDefinition::of(
            "in-ifsc",
            "(?<![A-Za-z0-9])[A-Z]{4}0[A-Z0-9]{6}(?![A-Za-z0-9])",
        )
    },
    DetectorDefinition {
        quick_check: Some(QuickCheck::Digit),
        normalize: Some(digits_only),
        validate: Some(Validate::Value(is_not_zeros)),
        keywords: &["bsb"],
        requires_context: true,
        context_before: 16,
        context_after: 4,
        confidence_without_context: DataConfidence::Medium,
        field_value_pattern: Some(("^[0-9]{3}-?[0-9]{3}$", "")),
        ..DetectorDefinition::of("au-bsb", "(?<![0-9-])[0-9]{3}-?[0-9]{3}(?![0-9-])")
    },
    DetectorDefinition {
        validate: Some(Validate::Value(is_legacy_bitcoin_address)),
        keywords: WALLET_KEYWORDS,
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of(
            "bitcoin-address",
            "(?<![A-Za-z0-9])[13][1-9A-HJ-NP-Za-km-z]{25,34}(?![A-Za-z0-9])",
        )
    },
    // A SegWit or Taproot address: bc1 and a Bech32 or Bech32m checksum.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["bc1"])),
        validate: Some(Validate::Value(bech32)),
        keywords: WALLET_KEYWORDS,
        confidence_without_context: DataConfidence::High,
        specificity: 3,
        ..DetectorDefinition::of(
            "bitcoin-address",
            "(?<![A-Za-z0-9])bc1[02-9ac-hj-np-z]{11,71}(?![A-Za-z0-9])",
        )
    },
    // 0x and 40 hex digits: an Ethereum address, or any other 160-bit value.
    DetectorDefinition {
        quick_check: Some(QuickCheck::any_of(&["0x"])),
        normalize: Some(in_lower_case),
        validate: Some(Validate::Value(is_ethereum_address)),
        keywords: &["eth", "ethereum", "wallet", "address", "metamask"],
        ..DetectorDefinition::of(
            "ethereum-address",
            "(?<![A-Za-z0-9])0x[0-9a-fA-F]{40}(?![0-9a-fA-F])",
        )
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn brand(digits: &str) -> Option<&'static str> {
        card_brand(JsString::from(digits).as_js())
    }

    #[test]
    fn a_card_is_of_its_brands_range_and_length() {
        assert_eq!(brand("4111111111111111"), Some("Visa"));
        assert_eq!(brand("41111111111111"), None);
        assert_eq!(brand("2720990000000000"), Some("Mastercard"));
        assert_eq!(brand("2721000000000000"), None);
        assert_eq!(brand("378282246310005"), Some("American Express"));
        assert_eq!(brand("6011000990139424"), Some("Discover"));
        assert_eq!(brand("508500000000"), Some("Maestro"));
        assert_eq!(brand("8100000000000000"), Some("RuPay"));
        assert_eq!(brand(""), None);
    }

    #[test]
    fn every_test_number_passes_the_checks_of_a_real_one() {
        for number in TEST_CARD_NUMBERS {
            assert!(
                is_valid_card_number(JsString::from(*number).as_js()),
                "{number}"
            );
        }
        for iban in TEST_IBANS {
            assert!(is_valid_iban(JsString::from(*iban).as_js()), "{iban}");
        }
    }
}
