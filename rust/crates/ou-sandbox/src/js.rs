//! JavaScript's numbers, texts, dates and patterns, for the crates that take them from here. They
//! are `ou-js-values` and `ou-js-regexp`: new code uses those.

pub use ou_js_regexp as regexp;
pub use ou_js_values::{date, utf16};

/// Numbers, as JavaScript reads and writes them.
pub mod value {
    pub use ou_js_values::number::{number_to_js_string, string_to_number};
}

/// Numbers with a given number of digits.
pub mod builtins {
    pub use ou_js_values::fixed::{format_number_precision, format_number_to_fixed};
}
