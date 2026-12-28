//! `Intl.Locale`, and `Intl.getCanonicalLocales` and `supportedLocalesOf`.

use crate::collator::collations;
use crate::data::{Bundles, Topic};
use crate::date_time::usual_hour;
use crate::locale::{lookup, requested, Locale};
use crate::options::Options;
use crate::shared::shared;
use crate::value::{Error, Value};

const EMPTY: &str = "First argument to Intl.Locale constructor can't be empty or missing";

/// The names of the days as the key `fw` writes them, Monday first.
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// The locale a script makes with `new Intl.Locale(tag, options)`.
pub(crate) fn new(tag: &Value, options: &Value) -> Result<Locale, Error> {
    let tag = match tag {
        Value::Text(text) if text.is_empty() => return Err(Error::range(EMPTY)),
        Value::Text(text) => text.clone(),
        Value::Object(_) => tag.get("locale").to_text(),
        _ => return Err(Error::type_error(EMPTY)),
    };
    let options = Options::required("Intl.Locale", options)?;
    let wrong = || Error::range("Incorrect locale information provided");
    let mut locale = Locale::parse(&tag).ok_or_else(wrong)?;
    // The language, script, region and variants are read as a tag of their own.
    let mut parts = vec![options.text("language").unwrap_or(locale.language.clone())];
    parts.extend(options.text("script").or_else(|| locale.script.clone()));
    parts.extend(options.text("region").or_else(|| locale.region.clone()));
    match options.text("variants") {
        Some(variants) => parts.push(variants),
        None => parts.extend(locale.variants.iter().cloned()),
    }
    let lengths: [(&str, &[usize]); 3] = [
        ("language", &[2, 3, 5, 6, 7, 8]),
        ("script", &[4]),
        ("region", &[2, 3]),
    ];
    for (name, lengths) in lengths {
        if let Some(part) = options.text(name) {
            let is_valid = lengths.contains(&part.len())
                && part.bytes().all(|byte| byte.is_ascii_alphanumeric());
            if !is_valid {
                return Err(wrong());
            }
        }
    }
    let base = Locale::parse(&parts.join("-")).ok_or_else(wrong)?;
    locale.language = base.language;
    locale.script = base.script;
    locale.region = base.region;
    locale.variants = base.variants;

    let keyword = |name: &str| -> Result<Option<String>, Error> {
        options.key_type(name).map_err(|_| wrong())
    };
    if let Some(calendar) = keyword("calendar")? {
        locale.set_keyword("ca", &calendar);
    }
    if let Some(collation) = keyword("collation")? {
        locale.set_keyword("co", &collation);
    }
    if let Some(day) = options.text("firstDayOfWeek") {
        let day = match day.parse::<usize>() {
            Ok(number @ 0..=7) => DAYS[(number + 6) % 7].to_string(),
            _ => day.to_lowercase(),
        };
        if !(3..=8).contains(&day.len()) || !day.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(wrong());
        }
        locale.set_keyword("fw", &day);
    }
    let cycle = options
        .one_of("hourCycle", &["h11", "h12", "h23", "h24"])
        .map_err(|error| Error {
            message: error.message.replace("Intl.Locale", "locale"),
            ..error
        })?;
    if let Some(cycle) = cycle {
        locale.set_keyword("hc", cycle);
    }
    let case = options
        .one_of("caseFirst", &["upper", "lower", "false"])
        .map_err(|error| Error {
            message: error.message.replace("Intl.Locale", "locale"),
            ..error
        })?;
    if let Some(case) = case {
        locale.set_keyword("kf", case);
    }
    if let Some(is_numeric) = options.bool("numeric") {
        locale.set_keyword("kn", if is_numeric { "" } else { "false" });
    }
    if let Some(numbering) = keyword("numberingSystem")? {
        locale.set_keyword("nu", &numbering);
    }
    Ok(locale)
}

/// The value of a property of `Intl.Locale`, or what one of its methods answers.
pub(crate) fn property(locale: &Locale, name: &str) -> Result<Value, Error> {
    let keyword = |key: &str| locale.keyword(key).map_or(Value::Undefined, Value::text);
    let list = |items: Vec<String>| Value::List(items.into_iter().map(Value::Text).collect());
    let optional = |part: Option<&String>| part.map_or(Value::Undefined, Value::text);
    Ok(match name {
        "toString" => Value::Text(locale.tag()),
        "maximize" => Value::Text(locale.maximized().tag()),
        "minimize" => Value::Text(locale.minimized().tag()),
        "language" => Value::text(&locale.language),
        "script" => optional(locale.script.as_ref()),
        "region" => optional(locale.region.as_ref()),
        "variants" if locale.variants.is_empty() => Value::Undefined,
        "variants" => Value::Text(locale.variants.join("-")),
        "baseName" => Value::Text(locale.base()),
        "calendar" => keyword("ca"),
        "caseFirst" => keyword("kf"),
        "collation" => keyword("co"),
        "firstDayOfWeek" => keyword("fw"),
        "hourCycle" => keyword("hc"),
        "numeric" => Value::Bool(locale.keyword("kn") == Some("")),
        "numberingSystem" => keyword("nu"),
        "getCalendars" => list(match locale.keyword("ca") {
            Some(calendar) => vec![calendar.to_string()],
            None => shared()
                .calendars
                .get(&locale.region_of_habits())
                .or_else(|| shared().calendars.get("001"))
                .into_iter()
                .flatten()
                .map(|calendar| match calendar.as_str() {
                    "gregorian" => "gregory".to_string(),
                    "ethiopic-amete-alem" => "ethioaa".to_string(),
                    _ => calendar.clone(),
                })
                .collect(),
        }),
        "getCollations" => list(match locale.keyword("co") {
            Some(collation) => vec![collation.to_string()],
            None => collations(locale).into_iter().map(str::to_string).collect(),
        }),
        "getHourCycles" => {
            let cycle = match locale.keyword("hc") {
                Some(cycle) => cycle.to_string(),
                None => usual_cycle(locale).to_string(),
            };
            list(vec![cycle])
        }
        "getNumberingSystems" => {
            let numbering = match locale.keyword("nu") {
                Some(numbering) => numbering.to_string(),
                None => Bundles::open(Topic::Numbers, &locale.data_name())?
                    .text("default")
                    .unwrap_or("latn")
                    .to_string(),
            };
            list(vec![numbering])
        }
        "getTimeZones" => match &locale.region {
            None => Value::Undefined,
            Some(region) => {
                let mut zones: Vec<String> = shared()
                    .values
                    .get("timeZone")
                    .map(|zones| {
                        zones
                            .split(' ')
                            .filter(|zone| shared().zones.regions.get(*zone) == Some(region))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                zones.sort();
                list(zones)
            }
        },
        "getTextInfo" => {
            let direction = if is_right_to_left(locale) {
                "rtl"
            } else {
                "ltr"
            };
            Value::object(vec![("direction", Value::text(direction))])
        }
        "getWeekInfo" => week_info(locale),
        _ => return Err(Error::type_error(format!("{name} is not a function"))),
    })
}

fn usual_cycle(locale: &Locale) -> &'static str {
    match usual_hour(&locale.language, &locale.region_of_habits()) {
        'K' => "h11",
        'h' => "h12",
        'k' => "h24",
        _ => "h23",
    }
}

/// Whether the script of a language runs from right to left.
fn is_right_to_left(locale: &Locale) -> bool {
    locale.maximized().script.is_some_and(|script| {
        shared()
            .right_to_left
            .split(' ')
            .any(|known| known == script)
    })
}

fn week_info(locale: &Locale) -> Value {
    let region = locale.region_of_habits();
    let weeks = &shared().weeks;
    let habits = weeks
        .get(&region)
        .or_else(|| weeks.get("001"))
        .cloned()
        .unwrap_or_default();
    // ICU counts from Sunday as 1, scripts from Monday.
    let iso = |day: u32| if day == 1 { 7 } else { day.saturating_sub(1) };
    let asked = locale
        .keyword("fw")
        .and_then(|day| DAYS.iter().position(|name| *name == day));
    let first = match asked {
        Some(day) => day as u32 + 1,
        None if locale.keyword("ca") == Some("iso8601") => 1,
        None => iso(habits.first().copied().unwrap_or(2)),
    };
    let weekend = match (habits.get(2), habits.get(4)) {
        (Some(from), Some(until)) => {
            let mut days = vec![iso(*from)];
            while let Some(last) = days.last().copied().filter(|last| *last != iso(*until)) {
                if days.len() > 7 {
                    break;
                }
                days.push(last % 7 + 1);
            }
            days.sort_unstable();
            days
        }
        _ => vec![6, 7],
    };
    Value::object(vec![
        ("firstDay", Value::Number(f64::from(first))),
        (
            "weekend",
            Value::List(
                weekend
                    .into_iter()
                    .map(|day| Value::Number(f64::from(day)))
                    .collect(),
            ),
        ),
    ])
}

/// `Intl.getCanonicalLocales(locales)`
pub(crate) fn canonical_locales(locales: &Value) -> Result<Value, Error> {
    Ok(Value::List(
        requested(locales)?
            .iter()
            .map(|locale| Value::Text(locale.tag()))
            .collect(),
    ))
}

/// `Intl.<service>.supportedLocalesOf(locales, options)`
pub(crate) fn supported_locales_of(
    service: &str,
    locales: &Value,
    options: &Value,
) -> Result<Value, Error> {
    let requested = requested(locales)?;
    let method = format!("Intl.{service}.supportedLocalesOf");
    if *options == Value::Null {
        return Err(Error::type_error(format!(
            "{method} called on null or undefined"
        )));
    }
    let matcher = options.get("localeMatcher");
    if *matcher != Value::Undefined && !matches!(matcher.to_text().as_str(), "lookup" | "best fit")
    {
        return Err(Error::range(format!(
            "Value {} out of range for {method} options property localeMatcher",
            matcher.to_text()
        )));
    }
    Ok(Value::List(
        requested
            .iter()
            .filter(|locale| lookup(service, locale).is_some())
            .map(|locale| Value::Text(locale.tag()))
            .collect(),
    ))
}
