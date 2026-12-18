//! What a provider account's read brings in (Node's `LlmUsageRecord`, `LlmCostAllocation` and
//! `LlmUsageDays`): one record per UTC day and series, the bill shared among the keys and
//! people that used each model.

use chrono::{DateTime, Duration, NaiveTime, Utc};
use serde_json::Value;

/// One day of one series of a provider account's usage (`LlmUsageRecord`). Text is `""` where
/// the provider says nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    /// Its UTC day.
    pub day: DateTime<Utc>,
    /// The model, or what a cost line bought.
    pub model: String,
    /// Who used it.
    pub person: String,
    /// The project or workspace.
    pub project: String,
    /// The key used.
    pub api_key: String,
    /// Every input token, cached or not.
    pub input_tokens: f64,
    /// Output tokens.
    pub output_tokens: f64,
    /// Input tokens read from the cache.
    pub cache_read_tokens: f64,
    /// Input tokens written to the cache.
    pub cache_write_tokens: f64,
    /// Requests; `None` for a provider that counts none.
    pub requests: Option<f64>,
    /// What it cost, in US dollars; `None` when the bill does not say.
    pub cost_usd: Option<f64>,
}

/// Which tokens a cost line charges for (`LlmProviderTokenType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    /// Input that was not cached.
    Input,
    /// Output.
    Output,
    /// Input read from the cache.
    CacheRead,
    /// Input written to the cache.
    CacheWrite,
}

/// One line of a provider's bill (`LlmCostLine`).
#[derive(Debug, Clone, PartialEq)]
pub struct CostLine {
    /// Its UTC day.
    pub day: DateTime<Utc>,
    /// The project or workspace; `""` when the line is tied to none.
    pub project: String,
    /// The model it charges for; `""` when it is not a model's tokens.
    pub model: String,
    /// Which tokens it charges for.
    pub token_type: Option<TokenType>,
    /// What it cost, in US dollars.
    pub cost_usd: f64,
    /// What a line that matched no usage, and names no model, is shown as.
    pub description: String,
}

/// Which tokens a cost line's words charge for (`tokenTypeOfCostLine`): output on its own;
/// input that was not cached before anything cached; cache writes before cache reads; plain
/// input last.
pub fn token_type_of_cost_line(text: &str) -> Option<TokenType> {
    let lower = text.to_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("output") {
        return Some(TokenType::Output);
    }
    if lower.contains("uncached") || lower.contains("non-cached") {
        return Some(TokenType::Input);
    }
    if [
        "cache_creation",
        "cache creation",
        "cache write",
        "cache_write",
    ]
    .iter()
    .any(|words| lower.contains(words))
    {
        return Some(TokenType::CacheWrite);
    }
    if ["cache_read", "cache read", "cached"]
        .iter()
        .any(|words| lower.contains(words))
    {
        return Some(TokenType::CacheRead);
    }
    lower.contains("input").then_some(TokenType::Input)
}

/// The tokens of `record` a line of `token_type` is shared by (`weightOf`).
fn weight_of(record: &UsageRecord, token_type: Option<TokenType>) -> f64 {
    let uncached_input =
        (record.input_tokens - record.cache_read_tokens - record.cache_write_tokens).max(0.0);
    match token_type {
        Some(TokenType::Output) => record.output_tokens,
        Some(TokenType::CacheRead) => record.cache_read_tokens,
        Some(TokenType::CacheWrite) => record.cache_write_tokens,
        Some(TokenType::Input) => {
            if uncached_input > 0.0 {
                uncached_input
            } else {
                record.input_tokens
            }
        }
        None => record.input_tokens + record.output_tokens,
    }
}

/// The usage records with each cost line shared among the day's usage of the same model in the
/// same project, by the tokens of the kind it charges for, plus a record of its own for every
/// line no usage matched (`LlmCostAllocation.allocate`). The shares add up to each line exactly.
pub fn allocate(usage: &[UsageRecord], cost_lines: &[CostLine]) -> Vec<UsageRecord> {
    let mut records: Vec<UsageRecord> = usage
        .iter()
        .map(|record| UsageRecord {
            cost_usd: None,
            ..record.clone()
        })
        .collect();
    let mut extra = Vec::new();
    for line in cost_lines {
        if !line.cost_usd.is_finite() || line.cost_usd == 0.0 {
            continue;
        }
        let model = line.model.trim().to_lowercase();
        let candidates: Vec<usize> = if model.is_empty() {
            Vec::new()
        } else {
            records
                .iter()
                .enumerate()
                .filter(|(_, record)| {
                    record.day == line.day
                        && record.model.trim().to_lowercase() == model
                        && (line.project.is_empty() || record.project == line.project)
                })
                .map(|(index, _)| index)
                .collect()
        };
        let mut weights: Vec<f64> = candidates
            .iter()
            .map(|index| weight_of(&records[*index], line.token_type))
            .collect();
        let mut total: f64 = weights.iter().sum();
        // The kind of tokens the line charges for was not reported: share it by all tokens.
        if total <= 0.0 && !candidates.is_empty() {
            weights = candidates
                .iter()
                .map(|index| weight_of(&records[*index], None))
                .collect();
            total = weights.iter().sum();
        }
        if total <= 0.0 {
            extra.push(UsageRecord {
                day: line.day,
                model: if line.model.is_empty() {
                    line.description.clone()
                } else {
                    line.model.clone()
                },
                person: String::new(),
                project: line.project.clone(),
                api_key: String::new(),
                input_tokens: 0.0,
                output_tokens: 0.0,
                cache_read_tokens: 0.0,
                cache_write_tokens: 0.0,
                requests: None,
                cost_usd: Some(line.cost_usd),
            });
            continue;
        }
        // Every share but the last is proportional; the last takes what is left.
        let last = weights.iter().rposition(|weight| *weight > 0.0);
        let mut allocated = 0.0;
        for (position, index) in candidates.iter().enumerate() {
            let weight = weights[position];
            if weight <= 0.0 {
                continue;
            }
            let share = if Some(position) == last {
                line.cost_usd - allocated
            } else {
                line.cost_usd * weight / total
            };
            allocated += share;
            let record = &mut records[*index];
            record.cost_usd = Some(record.cost_usd.unwrap_or(0.0) + share);
        }
    }
    records.extend(extra);
    records
}

/// The start of `at`'s UTC day (`startOfUtcDay`).
pub fn start_of_utc_day(at: DateTime<Utc>) -> DateTime<Utc> {
    at.date_naive().and_time(NaiveTime::MIN).and_utc()
}

/// `day` moved by `days` (`addDays`).
pub fn add_days(day: DateTime<Utc>, days: i64) -> DateTime<Utc> {
    day + Duration::days(days)
}

/// The day a provider's Unix seconds fall on (`fromUnixSeconds`); `None` for anything else.
pub fn day_from_unix_seconds(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let seconds = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    DateTime::from_timestamp_millis((seconds * 1000.0) as i64).map(start_of_utc_day)
}

/// The day an RFC 3339 time falls on (`fromIsoTime`); `None` for anything else.
pub fn day_from_iso_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str().filter(|text| !text.is_empty())?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| start_of_utc_day(at.with_timezone(&Utc)))
}

/// A finite, positive number read off a provider's JSON; 0 otherwise (`readCount`).
pub fn read_count(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            text.trim().parse::<f64>().unwrap_or(f64::NAN)
        }
        _ => f64::NAN,
    };
    if number.is_finite() && number > 0.0 {
        number
    } else {
        0.0
    }
}

/// A string read off a provider's JSON, trimmed; `""` for anything else (`readText`).
pub fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn day(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    fn usage(person: &str, input: f64, output: f64) -> UsageRecord {
        UsageRecord {
            day: day("2026-12-10T00:00:00Z"),
            model: "gpt-4o".to_string(),
            person: person.to_string(),
            project: "Shop".to_string(),
            api_key: String::new(),
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            requests: Some(1.0),
            cost_usd: None,
        }
    }

    #[test]
    fn a_cost_line_names_the_tokens_it_charges_for() {
        assert_eq!(token_type_of_cost_line("input"), Some(TokenType::Input));
        assert_eq!(
            token_type_of_cost_line("Output Tokens"),
            Some(TokenType::Output)
        );
        assert_eq!(
            token_type_of_cost_line("uncached_input_tokens"),
            Some(TokenType::Input)
        );
        assert_eq!(
            token_type_of_cost_line("cached input"),
            Some(TokenType::CacheRead)
        );
        assert_eq!(
            token_type_of_cost_line("cache write"),
            Some(TokenType::CacheWrite)
        );
        assert_eq!(token_type_of_cost_line("web search"), None);
        assert_eq!(token_type_of_cost_line(""), None);
    }

    #[test]
    fn a_line_is_shared_by_the_tokens_it_charges_for_to_the_cent() {
        let records = allocate(
            &[usage("ada", 100.0, 300.0), usage("grace", 50.0, 100.0)],
            &[
                CostLine {
                    day: day("2026-12-10T00:00:00Z"),
                    project: "Shop".to_string(),
                    model: "GPT-4o".to_string(),
                    token_type: Some(TokenType::Output),
                    cost_usd: 1.0,
                    description: "gpt-4o, output".to_string(),
                },
                CostLine {
                    day: day("2026-12-10T00:00:00Z"),
                    project: "Shop".to_string(),
                    model: String::new(),
                    token_type: None,
                    cost_usd: 0.25,
                    description: "web search".to_string(),
                },
            ],
        );
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].cost_usd, Some(0.75));
        assert_eq!(records[1].cost_usd, Some(0.25));
        assert_eq!(records[2].model, "web search");
        assert_eq!(records[2].cost_usd, Some(0.25));
        let total: f64 = records.iter().filter_map(|record| record.cost_usd).sum();
        assert!((total - 1.25).abs() < 1e-9);
    }

    #[test]
    fn days_are_read_from_seconds_and_times() {
        assert_eq!(
            day_from_unix_seconds(Some(&json!(1_765_400_000))),
            Some(day("2025-12-10T00:00:00Z"))
        );
        assert_eq!(day_from_unix_seconds(Some(&json!(0))), None);
        assert_eq!(
            day_from_iso_time(Some(&json!("2026-12-10T13:00:00Z"))),
            Some(day("2026-12-10T00:00:00Z"))
        );
        assert_eq!(day_from_iso_time(Some(&json!("soon"))), None);
        assert_eq!(read_count(Some(&json!("12"))), 12.0);
        assert_eq!(read_count(Some(&json!(-3))), 0.0);
        assert_eq!(read_text(Some(&json!(" gpt-4o "))), "gpt-4o");
    }
}
