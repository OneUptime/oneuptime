//! `Intl.NumberFormat`, and the numbers that `toLocaleString` writes.

use std::collections::BTreeMap;

use crate::data::{text_of as pattern_text, Bundles, Topic};
use crate::decimal::Decimal;
use crate::digits::Digits;
use crate::locale::{numbering, requested, resolve, Locale};
use crate::number_names::{is_unit, Named, Names};
use crate::number_pattern::{with_free_spaces, Affixes, NumberPattern, Sign, Signs};
use crate::number_range::{range_parts, tidy};
use crate::options::Options;
use crate::plural::Rules;
use crate::rounding::Rounding;
use crate::shared::shared;
use crate::value::{parts_value, range_value, text_of, Error, Part, Value};

/// Which numbers get their thousands separated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grouping {
    Never,
    /// As the language does.
    Auto,
    Always,
    /// Only those with two digits before the first separator: "10,000", but "1000".
    Min2,
}

/// How a number's size is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notation {
    Standard,
    Scientific,
    Engineering,
    Compact { is_long: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Style {
    Decimal,
    Percent,
    Currency {
        code: String,
        display: &'static str,
        is_accounting: bool,
    },
    Unit {
        unit: String,
        display: &'static str,
    },
}

/// `Intl.NumberFormat`
#[derive(Debug)]
pub(crate) struct NumberFormat {
    locale: Locale,
    numbering: String,
    style: Style,
    rounding: Rounding,
    grouping: Grouping,
    notation: Notation,
    /// The option `signDisplay`.
    signs_shown: &'static str,
    pattern: NumberPattern,
    /// The patterns of large numbers ("0K"), with the notation `compact`.
    compact: Option<CompactPatterns>,
    /// The words of a unit, or of a currency written by its name.
    names: Option<Names>,
    pub(crate) plurals: Rules,
    digits: Digits,
    signs: Signs,
    symbols: Symbols,
    /// "{0}–{1}"
    pub(crate) range: String,
}

/// What a language writes in numbers.
#[derive(Debug, Clone)]
struct Symbols {
    decimal: String,
    group: String,
    infinity: String,
    nan: String,
    exponential: String,
    /// The digits a number needs before its first separator to have one.
    least_grouped: i32,
    /// What is put between a currency's letters and the digits next to them.
    space_after_currency: String,
    space_before_currency: String,
}

/// A number ready to be written: its digits and what stands around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prepared {
    pub(crate) number: Decimal,
    /// The exponent: "E5".
    pub(crate) inner: Affixes,
    /// The sign, the currency's sign, "%", "K".
    pub(crate) middle: Affixes,
    /// The form of the unit or of the currency's name.
    pub(crate) form: &'static str,
}

impl NumberFormat {
    pub(crate) fn new(
        service: &'static str,
        locales: &Value,
        options: &Value,
    ) -> Result<NumberFormat, Error> {
        let requested = requested(locales)?;
        let options = Options::required(service, options)?;
        options.check_matcher()?;
        let asked = options.key_type("numberingSystem")?;
        let mut locale = resolve("NumberFormat", &requested);
        let settings = std::mem::take(&mut locale.keywords);
        let data_name = locale.data_name();
        let data = Bundles::open(Topic::Numbers, &data_name)?;
        let numbering = numbering(asked, &settings, &mut locale, &data);

        let style = Style::read(service, &options)?;
        let notation = options
            .one_of(
                "notation",
                &["standard", "scientific", "engineering", "compact"],
            )?
            .unwrap_or("standard");
        let is_compact = notation == "compact";
        let usual = match &style {
            Style::Currency { code, .. } if notation == "standard" => {
                let digits = currency_digits(code);
                (digits, digits)
            }
            Style::Percent => (0, 0),
            _ => (0, 3),
        };
        let rounding = Rounding::read(&options, usual, is_compact)?;
        let compact_display = options
            .one_of("compactDisplay", &["short", "long"])?
            .unwrap_or("short");
        let notation = match notation {
            "scientific" => Notation::Scientific,
            "engineering" => Notation::Engineering,
            "compact" => Notation::Compact {
                is_long: compact_display == "long",
            },
            _ => Notation::Standard,
        };
        let grouping = read_grouping(&options, is_compact)?;
        let signs_shown = options
            .one_of(
                "signDisplay",
                &["auto", "never", "always", "exceptZero", "negative"],
            )?
            .unwrap_or("auto");

        let currency = CurrencyWriting::new(&style, &data_name)?;
        let symbol = |name: &str| number_symbol(&data, &numbering, name);
        let signs = Signs {
            minus: symbol("minusSign"),
            plus: symbol("plusSign"),
            percent: symbol("percentSign"),
            approximately: symbol("approximatelySign"),
            currency: currency.symbol,
        };
        let monetary = |given: Option<String>, of_currencies: &str, usual: &str| {
            let is_currency = matches!(style, Style::Currency { .. });
            given
                .or_else(|| {
                    is_currency
                        .then(|| find_symbol(&data, &numbering, of_currencies))
                        .flatten()
                })
                .unwrap_or_else(|| symbol(usual))
        };
        let (own_pattern, own_decimal, own_group) = match currency.format {
            Some([pattern, decimal, group]) => (Some(pattern), Some(decimal), Some(group)),
            None => (None, None, None),
        };
        let symbols = Symbols {
            decimal: monetary(own_decimal, "currencyDecimal", "decimal"),
            group: monetary(own_group, "currencyGroup", "group"),
            infinity: symbol("infinity"),
            nan: symbol("nan"),
            exponential: symbol("exponential"),
            least_grouped: data
                .text("minimumGroupingDigits")
                .and_then(|digits| digits.parse().ok())
                .unwrap_or(1),
            space_after_currency: currency.space_after,
            space_before_currency: currency.space_before,
        };
        let pattern = own_pattern.unwrap_or_else(|| {
            let name = match &style {
                Style::Percent if !is_compact => "percentFormat",
                Style::Unit { unit, display } if unit == "percent" && *display != "long" => {
                    if is_compact {
                        "decimalFormat"
                    } else {
                        "percentFormat"
                    }
                }
                Style::Currency {
                    display: "name", ..
                } => "decimalFormat",
                Style::Currency {
                    is_accounting: true,
                    ..
                } => "accountingFormat",
                Style::Currency { .. } => "currencyFormat",
                _ => "decimalFormat",
            };
            number_pattern(&data, &numbering, name)
        });
        let compact = match notation {
            Notation::Compact { is_long } => {
                let is_money =
                    matches!(style, Style::Currency { display, .. } if display != "name");
                Some(CompactPatterns::new(&data, &numbering, is_long, is_money))
            }
            _ => None,
        };
        let names = match &style {
            Style::Currency {
                code,
                display: "name",
                ..
            } => Some(Names::of_currency(&data_name, code)?),
            Style::Percent if is_compact => Some(Names::of_unit(&data_name, "percent", "short")?),
            Style::Unit { unit, display }
                if unit != "percent" || *display == "long" || is_compact =>
            {
                Some(Names::of_unit(&data_name, unit, display)?)
            }
            _ => None,
        };
        Ok(NumberFormat {
            pattern: NumberPattern::new(&pattern),
            digits: Digits::new(&numbering, &signs.minus),
            plurals: Rules::new(&data_name, false),
            range: find_text(&data, &numbering, "miscPatterns/range")
                .unwrap_or_else(|| "{0}\u{2013}{1}".to_string()),
            locale,
            numbering,
            style,
            rounding,
            grouping,
            notation,
            signs_shown,
            compact,
            names,
            signs,
            symbols,
        })
    }

    /// `resolvedOptions()`
    pub(crate) fn resolved(&self) -> Value {
        let mut entries: Vec<(&str, Value)> = vec![
            ("locale", Value::text(self.locale.tag())),
            ("numberingSystem", Value::text(&self.numbering)),
        ];
        match &self.style {
            Style::Decimal => entries.push(("style", Value::text("decimal"))),
            Style::Percent => entries.push(("style", Value::text("percent"))),
            Style::Currency {
                code,
                display,
                is_accounting,
            } => {
                let sign = if *is_accounting {
                    "accounting"
                } else {
                    "standard"
                };
                entries.extend([
                    ("style", Value::text("currency")),
                    ("currency", Value::text(code)),
                    ("currencyDisplay", Value::text(*display)),
                    ("currencySign", Value::text(sign)),
                ]);
            }
            Style::Unit { unit, display } => entries.extend([
                ("style", Value::text("unit")),
                ("unit", Value::text(unit)),
                ("unitDisplay", Value::text(*display)),
            ]),
        }
        entries.extend(self.rounding.resolved_digits());
        let grouping = match self.grouping {
            Grouping::Never => Value::Bool(false),
            Grouping::Auto => Value::text("auto"),
            Grouping::Always => Value::text("always"),
            Grouping::Min2 => Value::text("min2"),
        };
        entries.push(("useGrouping", grouping));
        let (notation, compact) = match self.notation {
            Notation::Standard => ("standard", None),
            Notation::Scientific => ("scientific", None),
            Notation::Engineering => ("engineering", None),
            Notation::Compact { is_long: true } => ("compact", Some("long")),
            Notation::Compact { is_long: false } => ("compact", Some("short")),
        };
        entries.push(("notation", Value::text(notation)));
        if let Some(compact) = compact {
            entries.push(("compactDisplay", Value::text(compact)));
        }
        entries.push(("signDisplay", Value::text(self.signs_shown)));
        entries.extend(self.rounding.resolved_mode());
        Value::object(entries)
    }

    /// Numbers as they are written in the middle of a text.
    pub(crate) fn plain(locale: &Locale, numbering: &str) -> Result<NumberFormat, Error> {
        let mut locale = locale.clone();
        locale.set_keyword("nu", numbering);
        NumberFormat::new(
            "Intl.NumberFormat",
            &Value::Text(locale.tag()),
            &Value::Undefined,
        )
    }

    /// The parts of a number, and the form of the words that go with it.
    pub(crate) fn parts_and_form(&self, number: f64) -> (Vec<Part>, &'static str) {
        let number = Decimal::of_number(number);
        let prepared = self.prepare(number.clone(), false);
        (self.parts(number), self.plurals.form(&prepared.number))
    }

    pub(crate) fn format(&self, value: &Value) -> String {
        text_of(&self.parts(Decimal::of_value(value)))
    }

    pub(crate) fn format_to_parts(&self, value: &Value) -> Value {
        parts_value(&self.tidy_parts(value))
    }

    /// The parts as scripts get them.
    pub(crate) fn tidy_parts(&self, value: &Value) -> Vec<Part> {
        with_free_spaces(self.parts(Decimal::of_value(value)))
    }

    pub(crate) fn format_range(&self, start: &Value, end: &Value) -> Result<String, Error> {
        self.check_range(start, end)?;
        let parts = range_parts(self, start, end);
        Ok(parts.into_iter().map(|(part, _)| part.value).collect())
    }

    pub(crate) fn format_range_to_parts(&self, start: &Value, end: &Value) -> Result<Value, Error> {
        self.check_range(start, end)?;
        Ok(range_value(tidy(range_parts(self, start, end))))
    }

    fn check_range(&self, start: &Value, end: &Value) -> Result<(), Error> {
        let ends = [("start", start), ("end", end)];
        for (name, value) in ends {
            if *value == Value::Undefined {
                return Err(Error::type_error(format!("Invalid {name} : undefined")));
            }
        }
        for (name, value) in ends {
            if value.to_number().is_nan() {
                return Err(Error::range(format!(
                    "Invalid {name} : {}",
                    value.to_text()
                )));
            }
        }
        Ok(())
    }

    /// The parts a number is written with.
    pub(crate) fn parts(&self, number: Decimal) -> Vec<Part> {
        let prepared = self.prepare(number, false);
        let parts = self.with_inner(&prepared, self.write_digits(&prepared.number));
        let parts = self.with_middle(&prepared.middle, parts);
        self.with_names(prepared.form, parts)
    }

    pub(crate) fn with_inner(&self, prepared: &Prepared, parts: Vec<Part>) -> Vec<Part> {
        prepared.inner.put_around(parts)
    }

    /// The parts with signs around them.
    pub(crate) fn with_middle(&self, middle: &Affixes, parts: Vec<Part>) -> Vec<Part> {
        let (mut out, after) = self.middle_around(middle, parts.first(), parts.last());
        out.extend(parts);
        out.extend(after);
        out
    }

    /// The signs before and after what begins and ends with these parts, with a space where a
    /// currency's letters meet a digit.
    pub(crate) fn middle_around(
        &self,
        middle: &Affixes,
        begin: Option<&Part>,
        end: Option<&Part>,
    ) -> (Vec<Part>, Vec<Part>) {
        let is_digit = |letter: Option<char>| letter.is_some_and(|letter| self.digits.has(letter));
        let needs_space = |part: Option<&Part>, letter: Option<char>| {
            part.is_some_and(|part| part.kind == "currency")
                && letter.is_some_and(|letter| !is_symbol(letter) && !letter.is_whitespace())
        };
        let mut before = middle.before.clone();
        let last = middle.before.last();
        if needs_space(last, last.and_then(|part| part.value.chars().next_back()))
            && is_digit(begin.and_then(|part| part.value.chars().next()))
        {
            before.push(Part::literal(&self.symbols.space_after_currency));
        }
        let mut after = middle.after.clone();
        let first = middle.after.first();
        if needs_space(first, first.and_then(|part| part.value.chars().next()))
            && is_digit(end.and_then(|part| part.value.chars().next_back()))
        {
            after.insert(0, Part::literal(&self.symbols.space_before_currency));
        }
        (before, after)
    }

    /// The parts with the words of the unit.
    pub(crate) fn with_names(&self, form: &str, parts: Vec<Part>) -> Vec<Part> {
        match self.names.as_ref().and_then(|names| names.form(form)) {
            Some(Named::Around(affixes)) => affixes.put_around(parts),
            Some(Named::Instead(part)) => vec![part.clone()],
            None => parts,
        }
    }

    /// Rounds a number and finds what stands around it.
    pub(crate) fn prepare(&self, mut number: Decimal, is_approximate: bool) -> Prepared {
        let is_percent = self.style == Style::Percent;
        if is_percent {
            number.shift(2);
        }
        let mut inner = Affixes::default();
        let interval = match self.notation {
            Notation::Scientific => Some(1),
            Notation::Engineering => Some(3),
            Notation::Standard | Notation::Compact { .. } => None,
        };
        let mut exponent = 0;
        if let Some(interval) = interval.filter(|_| !number.is_nan() && !number.is_infinite()) {
            exponent = if number.is_zero() {
                self.rounding.apply(&mut number);
                0
            } else {
                -self.rounding.apply_shifted(&mut number, |magnitude| {
                    magnitude.rem_euclid(interval) - magnitude
                })
            };
            inner.after = self.exponent(exponent);
        }
        let form = if self.names.is_some() {
            let mut rounded = number.clone();
            if interval.is_none() {
                self.rounding.apply(&mut rounded);
            }
            rounded.exponent = exponent;
            self.plurals.form(&rounded)
        } else {
            "other"
        };
        let mut compact_pattern = None;
        if let Some(compact) = &self.compact {
            let shift = if number.has_no_digits() {
                self.rounding.apply(&mut number);
                0
            } else {
                self.rounding
                    .apply_shifted(&mut number, |magnitude| compact.shift(magnitude))
            };
            let magnitude = if number.has_no_digits() {
                0
            } else {
                number.magnitude()
            };
            compact_pattern = compact.pattern(magnitude - shift, &number, &self.plurals);
            number.exponent = -shift;
        } else if interval.is_none() {
            self.rounding.apply(&mut number);
        }
        let sign = self.sign_of(&number);
        let mut middle = match compact_pattern {
            Some(pattern) => pattern.affixes(sign, is_approximate, &self.signs, "compact"),
            None => self
                .pattern
                .affixes(sign, is_approximate, &self.signs, "literal"),
        };
        if matches!(self.style, Style::Unit { .. }) {
            // The unit "percent" is written like a percentage, and is a unit all the same.
            for part in middle.before.iter_mut().chain(&mut middle.after) {
                if part.kind == "percentSign" {
                    part.kind = "unit";
                }
            }
        }
        Prepared {
            number,
            inner,
            middle,
            form,
        }
    }

    /// `resolveSignDisplay`
    fn sign_of(&self, number: &Decimal) -> Sign {
        let is_zero = number.is_zero() || number.is_nan();
        match self.signs_shown {
            "never" => Sign::None,
            "negative" | "exceptZero" if is_zero => Sign::None,
            _ if number.is_negative => Sign::Minus,
            "always" | "exceptZero" => Sign::Plus,
            _ => Sign::None,
        }
    }

    /// "E-5"
    fn exponent(&self, exponent: i32) -> Vec<Part> {
        let mut parts = vec![Part::new("exponentSeparator", &self.symbols.exponential)];
        if exponent < 0 {
            parts.push(Part::new("exponentMinusSign", &self.signs.minus));
        }
        let digits = self.digits.of_text(&exponent.unsigned_abs().to_string());
        parts.push(Part::new("exponentInteger", digits));
        parts
    }

    /// The digits of a rounded number, with separators.
    pub(crate) fn write_digits(&self, number: &Decimal) -> Vec<Part> {
        if number.is_nan() {
            return vec![Part::new("nan", &self.symbols.nan)];
        }
        if number.is_infinite() {
            return vec![Part::new("infinity", &self.symbols.infinity)];
        }
        let mut parts = Vec::new();
        let count = number.integer_digits();
        let mut group = String::new();
        for power in (0..count).rev() {
            group.push(self.digits.digit(number.digit(power)));
            if self.is_separated(power, count) {
                parts.push(Part::new("integer", std::mem::take(&mut group)));
                parts.push(Part::new("group", &self.symbols.group));
            }
        }
        parts.push(Part::new("integer", group));
        let fraction = number.fraction_digits();
        if fraction > 0 {
            parts.push(Part::new("decimal", &self.symbols.decimal));
            let digits: String = (1..=fraction)
                .map(|place| self.digits.digit(number.digit(-place)))
                .collect();
            parts.push(Part::new("fraction", digits));
        }
        parts
    }

    /// Whether a separator follows the digit at this power of ten.
    fn is_separated(&self, power: i32, count: i32) -> bool {
        let (groups, least) = match self.grouping {
            Grouping::Never => return false,
            Grouping::Auto if self.compact.is_none() => {
                (self.pattern.groups, self.symbols.least_grouped)
            }
            Grouping::Auto | Grouping::Min2 => {
                (self.pattern.groups, self.symbols.least_grouped.max(2))
            }
            Grouping::Always => (self.pattern.groups.or(Some((3, 3))), 1),
        };
        let Some((last, other)) = groups.filter(|(last, other)| *last > 0 && *other > 0) else {
            return false;
        };
        power >= last && (power - last) % other == 0 && count - last >= least
    }
}

impl Style {
    /// `SetNumberFormatUnitOptions`
    fn read(service: &str, options: &Options<'_>) -> Result<Style, Error> {
        let style = options
            .one_of("style", &["decimal", "percent", "currency", "unit"])?
            .unwrap_or("decimal");
        let currency = options.text("currency");
        if let Some(currency) = &currency {
            if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                return Err(Error::range(format!("Invalid currency code : {currency}")));
            }
        } else if style == "currency" {
            return Err(Error::type_error(
                "Currency code is required with currency style.",
            ));
        }
        let currency_display = options
            .one_of(
                "currencyDisplay",
                &["code", "symbol", "narrowSymbol", "name"],
            )?
            .unwrap_or("symbol");
        let is_accounting =
            options.one_of("currencySign", &["standard", "accounting"])? == Some("accounting");
        let unit = options.text("unit");
        if let Some(unit) = &unit {
            if !is_unit(unit) {
                return Err(Error::range(format!(
                    "Invalid unit argument for {service}() '{unit}'"
                )));
            }
        } else if style == "unit" {
            return Err(Error::type_error(format!(
                "Invalid unit argument for {service}() ''"
            )));
        }
        let unit_display = options
            .one_of("unitDisplay", &["short", "narrow", "long"])?
            .unwrap_or("short");
        Ok(match (style, currency, unit) {
            ("percent", _, _) => Style::Percent,
            ("currency", Some(code), _) => Style::Currency {
                code: code.to_uppercase(),
                display: currency_display,
                is_accounting,
            },
            ("unit", _, Some(unit)) => Style::Unit {
                unit,
                display: unit_display,
            },
            _ => Style::Decimal,
        })
    }
}

/// `GetStringOrBooleanOption` for `useGrouping`
fn read_grouping(options: &Options<'_>, is_compact: bool) -> Result<Grouping, Error> {
    let usual = if is_compact {
        Grouping::Min2
    } else {
        Grouping::Auto
    };
    match options.bool("useGrouping") {
        None => return Ok(usual),
        Some(false) => return Ok(Grouping::Never),
        Some(true) if options.is_true("useGrouping") => return Ok(Grouping::Always),
        Some(true) => {}
    }
    if matches!(
        options.text("useGrouping").as_deref(),
        Some("true" | "false")
    ) {
        return Ok(usual);
    }
    Ok(
        match options.one_of("useGrouping", &["min2", "auto", "always"])? {
            Some("min2") => Grouping::Min2,
            Some("always") => Grouping::Always,
            _ => Grouping::Auto,
        },
    )
}

/// How a currency is written in a language.
#[derive(Debug, Default)]
struct CurrencyWriting {
    symbol: String,
    /// The pattern, the point and the separator of its own, which few have.
    format: Option<[String; 3]>,
    space_after: String,
    space_before: String,
}

impl CurrencyWriting {
    fn new(style: &Style, data_name: &str) -> Result<CurrencyWriting, Error> {
        let Style::Currency { code, display, .. } = style else {
            return Ok(CurrencyWriting::default());
        };
        let data = Bundles::open(Topic::Symbols, data_name)?;
        let entry = data.get(&format!("symbols/{code}"));
        let format = entry
            .and_then(|entry| entry.get(1)?.as_array())
            .and_then(|format| {
                let mut texts = format.iter().map(|text| text.as_str().map(str::to_string));
                Some([texts.next()??, texts.next()??, texts.next()??])
            });
        let symbol = entry.map_or_else(|| code.clone(), pattern_text);
        let symbol = match *display {
            "code" => code.clone(),
            "narrowSymbol" => data
                .text(&format!("narrow/{code}"))
                .map_or(symbol, str::to_string),
            _ => symbol,
        };
        let space = |side: &str| {
            data.text(&format!("currencySpacing/{side}/insertBetween"))
                .unwrap_or("\u{a0}")
                .to_string()
        };
        Ok(CurrencyWriting {
            symbol,
            format,
            space_after: space("beforeCurrency"),
            space_before: space("afterCurrency"),
        })
    }
}

/// The digits after the point a currency has.
fn currency_digits(code: &str) -> usize {
    shared().currency_digits.get(code).copied().unwrap_or(2)
}

/// How numbers of one size are written: how far the point moves, and the pattern of each form;
/// none where the number is written as it is.
type CompactSize = (i32, Vec<(String, Option<NumberPattern>)>);

/// The patterns of large numbers, by size and form.
#[derive(Debug)]
struct CompactPatterns {
    /// By the power of ten.
    sizes: BTreeMap<i32, CompactSize>,
}

impl CompactPatterns {
    /// `CompactData::populate`
    fn new(data: &Bundles, numbering: &str, is_long: bool, is_money: bool) -> CompactPatterns {
        let kind = if is_money {
            "currencyFormat"
        } else {
            "decimalFormat"
        };
        let mut lengths = vec!["patternsShort"];
        if is_long {
            lengths.insert(0, "patternsLong");
        }
        let tables = lengths
            .into_iter()
            .flat_map(|length| {
                [numbering, "latn"].map(|system| format!("{system}/{length}/{kind}"))
            })
            .map(|path| data.tables(&path))
            .find(|tables| !tables.is_empty())
            .unwrap_or_default();
        let mut sizes: BTreeMap<i32, CompactSize> = BTreeMap::new();
        for table in tables {
            for (size, forms) in table {
                let magnitude = size.len() as i32 - 1;
                let (shift, known) = sizes.entry(magnitude).or_default();
                for (form, pattern) in forms.as_object().into_iter().flatten() {
                    if known.iter().any(|(name, _)| name == form) {
                        continue;
                    }
                    let pattern = pattern_text(pattern);
                    let is_plain = pattern == "0";
                    // Of "000M;-000M" the first ones count.
                    let zeros = pattern.chars().skip_while(|letter| *letter != '0');
                    let zeros = zeros.take_while(|letter| *letter == '0').count() as i32;
                    if *shift == 0 && zeros > 0 && !is_plain {
                        *shift = zeros - magnitude - 1;
                    }
                    let pattern = (!is_plain).then(|| NumberPattern::new(&pattern));
                    known.push((form.clone(), pattern));
                }
            }
        }
        CompactPatterns { sizes }
    }

    fn size(&self, magnitude: i32) -> Option<&CompactSize> {
        let largest = *self.sizes.keys().next_back()?;
        self.sizes.get(&magnitude.min(largest))
    }

    /// How far the point moves for a number of this size.
    fn shift(&self, magnitude: i32) -> i32 {
        self.size(magnitude).map_or(0, |(shift, _)| *shift)
    }

    fn pattern(&self, magnitude: i32, number: &Decimal, plurals: &Rules) -> Option<&NumberPattern> {
        let (_, forms) = self.size(magnitude)?;
        let find = |wanted: &str| {
            forms
                .iter()
                .find(|(form, _)| form == wanted)
                .map(|(_, pattern)| pattern)
        };
        let operands = number.operands();
        // Some languages have a word for exactly one thousand.
        let exact = match operands.i {
            0 | 1 if operands.t == 0 => find(&operands.i.to_string()),
            _ => None,
        };
        exact
            .or_else(|| find(plurals.form(number)))
            .or_else(|| find("other"))?
            .as_ref()
    }
}

/// An entry of a numbering system, or of the usual one where that has none.
fn find_text(data: &Bundles, numbering: &str, path: &str) -> Option<String> {
    [numbering, "latn"]
        .into_iter()
        .find_map(|system| data.get(&format!("{system}/{path}")))
        .map(pattern_text)
}

fn find_symbol(data: &Bundles, numbering: &str, name: &str) -> Option<String> {
    find_text(data, numbering, &format!("symbols/{name}"))
}

pub(crate) fn number_symbol(data: &Bundles, numbering: &str, name: &str) -> String {
    find_symbol(data, numbering, name).unwrap_or_default()
}

fn number_pattern(data: &Bundles, numbering: &str, name: &str) -> String {
    find_text(data, numbering, &format!("patterns/{name}"))
        .unwrap_or_else(|| "#,##0.###".to_string())
}

/// Whether a letter at the edge of a currency's sign is a sign itself (Unicode's class S): "$",
/// "€". Those that are none are set apart from the digits: "USD 5".
fn is_symbol(letter: char) -> bool {
    matches!(
        letter,
        '$' | '+' | '<'..='>' | '^' | '`' | '|' | '~'
            | '\u{a2}'..='\u{a5}'
            | '\u{58f}' | '\u{60b}' | '\u{7fe}' | '\u{7ff}'
            | '\u{9f2}' | '\u{9f3}' | '\u{9fb}' | '\u{af1}' | '\u{bf9}'
            | '\u{e3f}' | '\u{17db}'
            | '\u{20a0}'..='\u{20cf}'
            | '\u{a838}' | '\u{fdfc}' | '\u{fe69}' | '\u{ff04}'
            | '\u{ffe0}' | '\u{ffe1}' | '\u{ffe5}' | '\u{ffe6}'
    )
}
