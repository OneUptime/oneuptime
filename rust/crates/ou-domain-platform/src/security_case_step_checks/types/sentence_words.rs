//! English UTC timeline wording and step check sentence templates.

use super::*;
use chrono::{DateTime, Datelike, Timelike, Utc};
use std::collections::BTreeMap;

// ---------- MomentPhrases + StepCheckSentences (English UTC timeline wording) ----------

/// A moment written in a timezone (`WrittenMoment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenMoment {
    /// Day with year (e.g., `"Nov 27, 2026"`), or `None` for today-only formatting.
    pub date: Option<String>,
    /// Clock time with zone (e.g., `"14:25 UTC"`).
    pub time: String,
    /// Full form used by pre-#10622 sentences (e.g., `"Nov 27, 2026, 14:25 UTC"`).
    pub whole: String,
}

pub(super) const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Writes a UTC moment exactly as Node's `writeTimelineMoment` (`writeMomentInTimezone` in UTC).
pub fn write_timeline_moment(time: DateTime<Utc>) -> WrittenMoment {
    let month_idx = time.month().saturating_sub(1).min(11) as usize;
    let month = MONTHS_SHORT[month_idx];
    let day = time.day();
    let year = time.year();
    let date = format!("{month} {day}, {year}");
    let clock = format!("{:02}:{:02} UTC", time.hour(), time.minute());
    let whole = format!("{date}, {clock}");
    WrittenMoment {
        date: Some(date),
        time: clock,
        whole,
    }
}

/// Sentences written before `#10622` that carry their own preposition before their moment.
pub(super) const SENTENCES_BEFORE_MOMENT_PHRASES: &[&str] = &[
    "No request from {{address}} has reached your app since {{since}}. It sent {{count}} in the hour before.",
    "{{address}} still reaches your app: {{count}} requests in the last 30 minutes, the latest at {{latest}}.",
    "{{address}} got through again at {{time}}: the block is not holding.",
    "{{count}} requests from {{address}} have reached your app since {{time}}.",
    "No request from {{address}} has reached your app since {{since}}.",
    "{{address}} is blocked at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "{{address}} is challenged at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "{{range}}, which holds {{address}}, is blocked at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "{{range}}, which holds {{address}}, is challenged at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "Cloudflare has stopped {{count}} requests from {{address}} since the block at {{time}}.",
    "Cloudflare has stopped about {{count}} requests from {{address}} since the block at {{time}}.",
    "Cloudflare has challenged {{count}} requests from {{address}} since the challenge at {{time}}.",
    "Cloudflare has challenged about {{count}} requests from {{address}} since the challenge at {{time}}.",
    "Counted since {{time}}, when the case's first detection began.",
    "{{user}} is suspended in {{provider}} (since {{since}}).",
    "{{user}} is disabled in {{provider}}, and their sessions were ended at {{since}}.",
    "{{value}} is blocked on every machine with {{destination}} since {{since}}, until {{until}}.",
    "{{value}} is blocked on every machine with {{destination}} since {{since}}, until someone lifts it.",
    "The block on {{value}} ended at {{time}}, so your machines no longer block it.",
    "Since {{change}} shipped at {{time}}, all {{count}} attack requests to {{route}} were turned away.",
    "Since {{change}} shipped at {{time}}, none of the {{count}} attack requests to {{route}} reached the database.",
    "No attempts on {{route}} since {{change}} shipped at {{time}}.",
    "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped at {{time}} got past your app's checks.",
    "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped at {{time}} reached the database.",
    "An attack request to {{route}} got past your app's checks at {{time}}, after {{change}} shipped: the fix is not holding.",
    "An attack request to {{route}} reached the database at {{time}}, after {{change}} shipped: the fix is not holding.",
    "The fix {{pullRequest}} merged at {{time}}, but OneUptime has seen no deploy of it yet.",
    "Watching {{route}} until {{until}}: verified once {{count}} attack requests are turned away.",
    "Watching {{route}} until {{until}}: verified once {{count}} attack requests are kept out of the database.",
    "OneUptime watched {{route}} until {{until}}, and too few attacks came to verify the fix.",
    "{{user}}'s password was changed in {{provider}} at {{time}}, and their sessions were ended at {{ended}}.",
    "{{user}}'s password was changed in {{provider}} at {{time}}, but their sessions were not ended after the case opened.",
];

/// Formats an integer or finite float with English US grouping commas (`Intl.NumberFormat("en")`).
pub fn format_english_number(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        let int_val = n as i64;
        let negative = int_val < 0;
        let digits = int_val.unsigned_abs().to_string();
        let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
        if negative {
            out.push('-');
        }
        let len = digits.len();
        for (idx, ch) in digits.chars().enumerate() {
            if idx > 0 && (len - idx).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        out
    } else {
        format!("{n}")
    }
}

/// Replaces `{{key}}` placeholders in `template` using `values` (matching `Translator.translateTemplate`).
pub fn render_english_template(template: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find("}}") {
            let key = after_open[..close].trim();
            if let Some(val) = values.get(key) {
                out.push_str(val);
            } else {
                out.push_str("{{");
                out.push_str(&after_open[..close]);
                out.push_str("}}");
            }
            rest = &after_open[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Words a [`SecurityCaseStepCheckSentence`] in English UTC (`wordStepCheckSentence`).
pub fn word_step_check_sentence_english_utc(sentence: &SecurityCaseStepCheckSentence) -> String {
    let mut values = sentence.values.clone();
    let is_before_phrases = SENTENCES_BEFORE_MOMENT_PHRASES.contains(&sentence.template.key());

    if let Some(numbers) = &sentence.numbers {
        for (k, &n) in numbers {
            values.insert(k.clone(), format_english_number(n));
        }
    }

    if let Some(times) = &sentence.times {
        for (k, raw) in times {
            let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
                continue;
            };
            let written = write_timeline_moment(parsed.with_timezone(&Utc));
            let rendered = if is_before_phrases {
                written.whole
            } else {
                let role_prefix = match k.as_str() {
                    "since" => ("since", "since"),
                    "until" => ("until", "until"),
                    _ => ("at", "on"),
                };
                match written.date {
                    Some(day) => format!("{} {day} at {}", role_prefix.1, written.time),
                    None => format!("{} {}", role_prefix.0, written.time),
                }
            };
            values.insert(k.clone(), rendered);
        }
    }

    match &sentence.template {
        SentenceTemplate::Single(t) => render_english_template(t, &values),
        SentenceTemplate::Plural { one, other } => {
            let count = sentence.count.unwrap_or(0);
            values
                .entry("count".to_string())
                .or_insert_with(|| format_english_number(count as f64));
            let chosen = if count == 1 { one } else { other };
            render_english_template(chosen, &values)
        }
    }
}

/// All English template keys of step-check evidence (`StepCheckWords.ts`).
pub mod words {
    use super::PluralTemplate;

    // ---------- Block an address (contain:block-ip) ----------
    pub const CHECK_BLOCK_QUIET: PluralTemplate = PluralTemplate {
        one: "No request from {{address}} has reached your app {{since}}. It sent {{count}} in the hour before.",
        other: "No request from {{address}} has reached your app {{since}}. It sent {{count}} in the hour before.",
    };
    pub const CHECK_BLOCK_STILL_REACHING: PluralTemplate = PluralTemplate {
        one: "{{address}} still reaches your app: {{count}} request in the last 30 minutes, the latest {{latest}}.",
        other: "{{address}} still reaches your app: {{count}} requests in the last 30 minutes, the latest {{latest}}.",
    };
    pub const CHECK_BLOCK_REGRESSED: &str =
        "{{address}} got through again {{time}}: the block is not holding.";
    pub const CHECK_BLOCK_SINCE_AGAIN: PluralTemplate = PluralTemplate {
        one: "{{count}} request from {{address}} has reached your app {{since}}.",
        other: "{{count}} requests from {{address}} have reached your app {{since}}.",
    };
    pub const CHECK_BLOCK_QUIET_SINCE: &str =
        "No request from {{address}} has reached your app {{since}}.";
    pub const CHECK_BLOCK_NOT_PROOF: &str =
        "An address that goes quiet may have been blocked, or may simply have stopped: OneUptime cannot tell which.";
    pub const CHECK_BLOCK_AWS_WAF_SAMPLED: &str =
        "AWS WAF blocked requests from {{address}} at {{webAcl}} (sampled).";
    pub const CHECK_CHALLENGE_AWS_WAF_SAMPLED: &str =
        "AWS WAF challenged requests from {{address}} at {{webAcl}} (sampled).";
    pub const CHECK_BLOCK_ENFORCED_AT: &str =
        "{{address}} is blocked at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_CHALLENGED_AT: &str =
        "{{address}} is challenged at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_RANGE_ENFORCED_AT: &str =
        "{{range}}, which holds {{address}}, is blocked at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_RANGE_CHALLENGED_AT: &str =
        "{{range}}, which holds {{address}}, is challenged at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_CLOUDFLARE_STOPPED: PluralTemplate = PluralTemplate {
        one: "Cloudflare has stopped {{count}} request from {{address}} since the block {{time}}.",
        other:
            "Cloudflare has stopped {{count}} requests from {{address}} since the block {{time}}.",
    };
    pub const CHECK_BLOCK_CLOUDFLARE_STOPPED_ABOUT: PluralTemplate = PluralTemplate {
        one: "Cloudflare has stopped about {{count}} request from {{address}} since the block {{time}}.",
        other: "Cloudflare has stopped about {{count}} requests from {{address}} since the block {{time}}.",
    };
    pub const CHECK_BLOCK_CLOUDFLARE_CHALLENGED: PluralTemplate = PluralTemplate {
        one: "Cloudflare has challenged {{count}} request from {{address}} since the challenge {{time}}.",
        other: "Cloudflare has challenged {{count}} requests from {{address}} since the challenge {{time}}.",
    };
    pub const CHECK_BLOCK_CLOUDFLARE_CHALLENGED_ABOUT: PluralTemplate = PluralTemplate {
        one: "Cloudflare has challenged about {{count}} request from {{address}} since the challenge {{time}}.",
        other: "Cloudflare has challenged about {{count}} requests from {{address}} since the challenge {{time}}.",
    };
    pub const CHECK_BLOCK_NOT_ENFORCED: &str =
        "{{value}} is on your Blocklist, but no destination enforces it yet, so it is not blocked anywhere.";

    // ---------- Check nothing else got through (confirm:requests) ----------
    pub const CHECK_REQUESTS_ALL_TURNED_AWAY: PluralTemplate = PluralTemplate {
        one: "The request from {{address}} was turned away by your app.",
        other: "All {{count}} requests from {{address}} were turned away by your app.",
    };
    pub const CHECK_REQUESTS_GOT_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{through}} of {{count}} request from {{address}} got past your app's checks.",
        other: "{{through}} of {{count}} requests from {{address}} got past your app's checks.",
    };
    pub const CHECK_REQUESTS_SOME_UNREAD: PluralTemplate = PluralTemplate {
        one: "{{rejected}} of the {{count}} request from {{address}} was turned away. OneUptime could not read your app's answer to the rest.",
        other: "{{rejected}} of the {{count}} requests from {{address}} were turned away. OneUptime could not read your app's answer to the rest.",
    };
    pub const CHECK_REQUESTS_SINCE: &str =
        "Counted {{since}}, when the case's first detection began.";

    // ---------- Rule out a false positive (confirm:false-positive) ----------
    pub const CHECK_FALSE_POSITIVE_JUDGEMENT: &str = "Only you can rule this out.";
    pub const CHECK_FACT_OWN_ADDRESS: &str = "It is one of your addresses: {{name}} has it.";
    pub const CHECK_FACT_NOT_OWN_ADDRESS: &str =
        "None of your records in OneUptime has this address.";
    pub const CHECK_FACT_THREAT_INTEL: PluralTemplate = PluralTemplate {
        one: "Listed by {{count}} threat intel feed.",
        other: "Listed by {{count}} threat intel feeds.",
    };
    pub const CHECK_FACT_NO_THREAT_INTEL: &str = "No threat intel feed lists it.";
    pub const CHECK_FACT_SIGNED_IN_USERS: PluralTemplate = PluralTemplate {
        one: "{{count}} signed-in user has used it: {{user}}.",
        other: "{{count}} signed-in users have used it, {{user}} among them.",
    };
    pub const CHECK_FACT_NO_SIGNED_IN_USERS: &str =
        "No signed-in user has used it in the last 30 days.";

    // ---------- Suspend a user, contain a host ----------
    pub const CHECK_USER_SUSPENDED_SINCE: &str =
        "{{user}} is suspended in {{provider}} ({{since}}).";
    pub const CHECK_USER_SUSPENDED: &str = "{{user}} is suspended in {{provider}}.";
    pub const CHECK_USER_DISABLED_SIGNED_OUT: &str =
        "{{user}} is disabled in {{provider}}, and their sessions were ended {{time}}.";
    pub const CHECK_USER_DISABLED_NOT_SIGNED_OUT: &str =
        "{{user}} is disabled in {{provider}}, but their sessions were not ended after the case opened.";
    pub const CHECK_USER_ACTIVE: &str = "{{user}} is active in {{provider}}.";
    pub const CHECK_USER_ACTIVE_AGAIN: &str =
        "{{user}} is active again in {{provider}}: the suspension is not holding.";
    pub const CHECK_USER_NOT_FOUND: &str =
        "OneUptime found {{user}} in none of the products it is connected to.";
    pub const CHECK_FACT_NO_ACCOUNT: &str = "{{provider}} has no account {{value}}.";
    pub const CHECK_USER_NO_CONNECTION: &str =
        "OneUptime has no connection to Okta, Microsoft Entra ID or Google Workspace to read {{user}} in.";
    pub const CHECK_HOST_CONTAINED: &str = "{{host}} is network-contained in {{provider}}.";
    pub const CHECK_HOST_ISOLATED: &str = "{{host}} is isolated in {{provider}}.";
    pub const CHECK_HOST_PENDING: &str = "{{host}} is waiting to be contained in {{provider}}.";
    pub const CHECK_HOST_NOT_CONTAINED: &str = "{{host}} is not contained in {{provider}}.";
    pub const CHECK_HOST_RELEASED_AGAIN: &str =
        "{{host}} is no longer contained in {{provider}}: the containment is not holding.";
    pub const CHECK_HOST_NOT_FOUND: &str =
        "OneUptime found {{host}} in none of the products it is connected to.";
    pub const CHECK_FACT_NO_DEVICE: &str = "{{provider}} has no device {{value}}.";
    pub const CHECK_HOST_NO_CONNECTION: &str =
        "OneUptime has no connection to CrowdStrike Falcon or Microsoft Defender to read {{host}} in.";
    pub const CHECK_PRODUCT_READ_FAILED: &str =
        "OneUptime could not read {{value}} in {{provider}} just now. It tries again in a few minutes.";
    pub const CHECK_PRODUCT_SAID: &str = "{{provider}} said: {{error}}";
    pub const CHECK_COULD_NOT_CHECK: &str =
        "OneUptime could not check this step just now. It tries again in a few minutes.";

    // ---------- Block on every machine ----------
    pub const CHECK_BLOCKED_EVERYWHERE: &str =
        "{{value}} is blocked on every machine with {{destination}} {{since}}, {{until}}.";
    pub const CHECK_BLOCKED_EVERYWHERE_UNTIL_LIFTED: &str =
        "{{value}} is blocked on every machine with {{destination}} {{since}}, until someone lifts it.";
    pub const CHECK_BLOCK_NOT_HELD: &str =
        "{{value}} is on the blocklist, but nothing blocks it on your machines yet.";
    pub const CHECK_BLOCK_NOT_HELD_AT: &str = "Not blocked by {{destination}}: {{reason}}";
    pub const CHECK_BLOCK_NONE: &str = "{{value}} is not blocked on your machines.";
    pub const CHECK_BLOCK_ENDED: &str =
        "The block on {{value}} ended {{time}}, so your machines no longer block it.";

    // ---------- Declare an incident ----------
    pub const CHECK_INCIDENT_NOT_NEEDED: &str =
        "Not needed so far: no request got past your app's checks, and its monitors stayed up.";
    pub const CHECK_INCIDENT_NOT_NEEDED_NO_MONITORS: &str =
        "Not needed so far: no request got past your app's checks.";
    pub const CHECK_INCIDENT_REQUESTS_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{count}} request got past your app's checks while the case was open.",
        other: "{{count}} requests got past your app's checks while the case was open.",
    };
    pub const CHECK_INCIDENT_MONITOR_DOWN: &str = "{{monitor}} went down while the case was open.";
    pub const CHECK_INCIDENT_NOT_FOLLOWED: &str =
        "None of this case's requests could be followed into a trace, so OneUptime cannot tell whether any got past your app's checks.";

    // ---------- Why OneUptime cannot see an address's requests ----------
    pub const CHECK_CANNOT_NO_TELEMETRY: &str =
        "OneUptime receives no traces or logs from your app, so it cannot see the requests from {{address}}.";
    pub const CHECK_CANNOT_NO_CLIENT_ADDRESS: &str =
        "Your app's traces do not say which address each request came from: set the client address on its server spans.";
    pub const CHECK_CANNOT_PROXY_ADDRESSES: &str =
        "Your app's traces carry Cloudflare's addresses, not your visitors': set the client address from CF-Connecting-IP.";
    pub const CHECK_CANNOT_LOAD_BALANCER_ADDRESSES: &str =
        "Your app's traces carry your load balancer's addresses, not your visitors': set the client address from X-Forwarded-For.";
    pub const CHECK_CANNOT_ADDRESS_IS_PROXY: &str =
        "{{address}} is one of Cloudflare's addresses: it is how your visitors reach your app, not who sent the requests.";
    pub const CHECK_CANNOT_NO_TRAFFIC: &str =
        "OneUptime has seen no request from {{address}} reach your app, so it cannot tell whether a block holds.";
    pub const CHECK_CANNOT_NO_TRAFFIC_REQUESTS: &str =
        "OneUptime has seen no request from {{address}} reach your app, so it cannot tell how far its requests got.";
    pub const CHECK_CANNOT_READ_FAILED: &str =
        "OneUptime could not read your app's requests just now. It tries again in a few minutes.";
    pub const CHECK_FACT_SEEN_ADDRESSES: PluralTemplate = PluralTemplate {
        one: "In the last hour your app's traces carried {{count}} address as the client's, {{address}}.",
        other: "In the last hour your app's traces carried {{count}} addresses as the client's, {{address}} the most.",
    };

    // ---------- Fix the route (fix:public-app) ----------
    pub const CHECK_FIX_ROUTE_TURNED_AWAY: PluralTemplate = PluralTemplate {
        one: "Since {{change}} shipped {{time}}, the {{count}} attack request to {{route}} was turned away.",
        other: "Since {{change}} shipped {{time}}, all {{count}} attack requests to {{route}} were turned away.",
    };
    pub const CHECK_FIX_ROUTE_KEPT_OUT: PluralTemplate = PluralTemplate {
        one: "Since {{change}} shipped {{time}}, the {{count}} attack request to {{route}} did not reach the database.",
        other: "Since {{change}} shipped {{time}}, none of the {{count}} attack requests to {{route}} reached the database.",
    };
    pub const CHECK_FIX_ROUTE_NO_ATTEMPTS: &str =
        "No attempts on {{route}} since {{change}} shipped {{time}}.";
    pub const CHECK_FIX_ROUTE_STILL_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{through}} of the {{count}} attack request to {{route}} since {{change}} shipped {{time}} got past your app's checks.",
        other: "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped {{time}} got past your app's checks.",
    };
    pub const CHECK_FIX_ROUTE_STILL_DATABASE: PluralTemplate = PluralTemplate {
        one: "{{through}} of the {{count}} attack request to {{route}} since {{change}} shipped {{time}} reached the database.",
        other: "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped {{time}} reached the database.",
    };
    pub const CHECK_FIX_ROUTE_REGRESSED: &str =
        "An attack request to {{route}} got past your app's checks {{time}}, after {{change}} shipped: the fix is not holding.";
    pub const CHECK_FIX_ROUTE_REGRESSED_DATABASE: &str =
        "An attack request to {{route}} reached the database {{time}}, after {{change}} shipped: the fix is not holding.";
    pub const CHECK_FIX_NOTHING_SHIPPED: &str =
        "No new version of {{service}} has shipped since the case opened.";
    pub const CHECK_FIX_PULL_REQUEST_OPEN: &str =
        "OneUptime AI's fix {{pullRequest}} is waiting for review.";
    pub const CHECK_FIX_LINKED_PULL_REQUEST_OPEN: &str =
        "The fix {{pullRequest}} linked to this case has not merged yet.";
    pub const CHECK_FIX_PULL_REQUEST_NOT_SHIPPED: &str =
        "The fix {{pullRequest}} merged {{time}}, but OneUptime has seen no deploy of it yet.";
    pub const CHECK_FIX_CANNOT_NO_DEPLOYS: &str =
        "OneUptime records no deploys of {{service}}, so it cannot tell when a fix ships.";
    pub const CHECK_FIX_CANNOT_NO_SERVICE: &str =
        "OneUptime cannot tell which service answers {{route}}, so it cannot tell when a fix ships.";
    pub const CHECK_FIX_CANNOT_NOT_FOLLOWED: PluralTemplate = PluralTemplate {
        one: "OneUptime cannot tell how far the {{count}} attack request to {{route}} since {{change}} shipped got: it could not be followed into your app's traces or logs.",
        other: "OneUptime cannot tell how far the {{count}} attack requests to {{route}} since {{change}} shipped got: none could be followed into your app's traces or logs.",
    };
    pub const CHECK_FIX_FACT_BEFORE_THROUGH: PluralTemplate = PluralTemplate {
        one: "Before it, {{through}} of {{count}} attack request got past your app's checks.",
        other: "Before it, {{through}} of {{count}} attack requests got past your app's checks.",
    };
    pub const CHECK_FIX_FACT_BEFORE_DATABASE: PluralTemplate = PluralTemplate {
        one: "Before it, {{through}} of {{count}} attack request reached the database.",
        other: "Before it, {{through}} of {{count}} attack requests reached the database.",
    };
    pub const CHECK_FIX_FACT_WATCHING: PluralTemplate = PluralTemplate {
        one: "Watching {{route}} {{until}}: verified once {{count}} attack request is turned away.",
        other:
            "Watching {{route}} {{until}}: verified once {{count}} attack requests are turned away.",
    };
    pub const CHECK_FIX_FACT_WATCHING_DATABASE: PluralTemplate = PluralTemplate {
        one: "Watching {{route}} {{until}}: verified once {{count}} attack request is kept out of the database.",
        other: "Watching {{route}} {{until}}: verified once {{count}} attack requests are kept out of the database.",
    };
    pub const CHECK_FIX_FACT_WATCH_ENDED: &str =
        "OneUptime watched {{route}} {{until}}, and too few attacks came to verify the fix.";
    pub const CHECK_FIX_FACT_NONE_BEFORE: &str =
        "Before it, no attack request to {{route}} got past your app's checks either, so the attacks cannot show the fix worked.";
    pub const CHECK_FIX_FACT_TOO_FEW_BEFORE: &str =
        "Before it, so few attack requests to {{route}} got through that the attacks since cannot show the fix worked.";
    pub const CHECK_FIX_FACT_EDGE_STOPPED: PluralTemplate = PluralTemplate {
        one: "Since then, {{count}} attack request to {{route}} was stopped at the edge and never reached your app, so it says nothing of the fix.",
        other: "Since then, {{count}} attack requests to {{route}} were stopped at the edge and never reached your app, so they say nothing of the fix.",
    };
    pub const CHECK_FIX_FACT_UNFOLLOWED: PluralTemplate = PluralTemplate {
        one: "{{count}} more attack request since could not be followed into your app's traces or logs.",
        other: "{{count}} more attack requests since could not be followed into your app's traces or logs.",
    };

    // ---------- Reset the password (fix:credentials) ----------
    pub const CHECK_FIX_PASSWORD_RESET: &str =
        "{{user}}'s password was changed in {{provider}} {{time}}, and their sessions were ended {{ended}}.";
    pub const CHECK_FIX_PASSWORD_SESSIONS_OPEN: &str =
        "{{user}}'s password was changed in {{provider}} {{time}}, but their sessions were not ended after the case opened.";
    pub const CHECK_FIX_PASSWORD_NOT_RESET: &str =
        "{{user}}'s password has not changed in {{provider}} since the case opened.";
    pub const CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL: &str =
        "Google Workspace does not say when {{user}}'s password last changed, so OneUptime cannot tell whether it was reset.";

    // ---------- MFA on the accounts it went after (fix:brute-force) ----------
    pub const CHECK_FIX_MFA_ALL: PluralTemplate = PluralTemplate {
        one: "The {{count}} account the attack went after has MFA set up.",
        other: "All {{count}} accounts the attack went after have MFA set up.",
    };
    pub const CHECK_FIX_MFA_MISSING: PluralTemplate = PluralTemplate {
        one: "{{user}}, {{count}} of the {{total}} accounts the attack went after, has no MFA set up.",
        other: "{{count}} of the {{total}} accounts the attack went after have no MFA set up, {{user}} among them.",
    };
    pub const CHECK_FIX_FACT_MFA_ON: &str = "{{user}} has MFA set up in {{provider}}.";
    pub const CHECK_FIX_FACT_MFA_OFF: &str = "{{user}} has no MFA set up in {{provider}}.";

    // ---------- Undo what changed on the account (fix:account-changes) ----------
    pub const CHECK_ACCOUNT_CHANGES_STILL_THERE: PluralTemplate = PluralTemplate {
        one: "{{count}} change the attack made to an account is still there.",
        other: "{{count}} changes the attack made to accounts are still there.",
    };
    pub const CHECK_ACCOUNT_CHANGES_BACK: PluralTemplate = PluralTemplate {
        one: "{{count}} change the attack made to an account is back: the undo is not holding.",
        other: "{{count}} changes the attack made to accounts are back: the undo is not holding.",
    };
    pub const CHECK_ACCOUNT_CHANGES_ALL_UNDONE: PluralTemplate = PluralTemplate {
        one: "The change the attack made to an account is undone.",
        other: "All {{count}} changes the attack made to accounts are undone.",
    };
    pub const CHECK_ACCOUNT_CHANGES_CONFIRM_REST: PluralTemplate = PluralTemplate {
        one: "What OneUptime could read back is undone. Confirm the other change yourself: OneUptime cannot read it back.",
        other: "What OneUptime could read back is undone. Confirm the other {{count}} changes yourself: OneUptime cannot read them back.",
    };
    pub const CHECK_ACCOUNT_CHANGES_CANNOT_READ: PluralTemplate = PluralTemplate {
        one: "OneUptime cannot read back the change the attack made to an account, so confirm it yourself.",
        other: "OneUptime cannot read back the {{count}} changes the attack made to accounts, so confirm each yourself.",
    };
    pub const CHECK_ACCOUNT_CHANGES_NONE_FOUND: &str =
        "OneUptime found no change to an account in this case's events, so it cannot tell what to undo.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_STILL: &str =
        "{{account}} still holds the admin role {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_POLICY_STILL: &str =
        "{{account}} still has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_PASSWORD_STILL: &str =
        "The password the attack set for {{account}} still works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_GROUP_STILL: &str =
        "{{account}} is still in the group {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_APP_STILL: &str =
        "{{account}} still has access to {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_MFA_STILL: &str =
        "The MFA device the attack added to {{account}} is still set up in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_KEY_STILL: &str =
        "The key {{object}} the attack made for {{account}} still works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_STILL: &str =
        "The account {{account}} the attack made is still active in {{provider}}.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_UNDONE: &str =
        "{{account}} no longer holds the admin role {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_POLICY_UNDONE: &str =
        "{{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_PASSWORD_UNDONE: &str =
        "The password the attack set for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_GROUP_UNDONE: &str =
        "{{account}} is no longer in the group {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_APP_UNDONE: &str =
        "{{account}} no longer has access to {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_MFA_UNDONE: &str =
        "The MFA device the attack added to {{account}} is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_KEY_UNDONE: &str =
        "The key {{object}} the attack made for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_UNDONE: &str =
        "The account {{account}} the attack made is gone or disabled in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_GONE: &str =
        "{{account}} no longer exists in {{provider}}, so nothing the attack gave it is left.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_CONFIRM: &str =
        "Confirm {{account}} no longer holds the admin role {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_POLICY_CONFIRM: &str =
        "Confirm {{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_PASSWORD_CONFIRM: &str =
        "Confirm the password the attack set for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_GROUP_CONFIRM: &str =
        "Confirm {{account}} is no longer in the group {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_APP_CONFIRM: &str =
        "Confirm {{account}} no longer has access to {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_MFA_CONFIRM: &str =
        "Confirm the MFA device the attack added to {{account}} is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_KEY_CONFIRM: &str =
        "Confirm the key {{object}} the attack made for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_CONFIRM: &str =
        "Confirm the account {{account}} the attack made is gone or disabled in {{provider}}.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_MADE_STILL: &str =
        "The role {{account}} the attack made is still in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_MADE_UNDONE: &str =
        "The role {{account}} the attack made is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_MADE_CONFIRM: &str =
        "Confirm the role {{account}} the attack made is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_TRUST_STILL: &str =
        "The role {{account}} still has the trust policy the attack set in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_TRUST_UNDONE: &str =
        "The role {{account}} in {{provider}} no longer trusts the outside accounts the attack's trust policy let in.";
    pub const CHECK_ACCOUNT_CHANGE_TRUST_CONFIRM: &str =
        "Confirm the role {{account}} in {{provider}} trusts only whom you expect: the attack changed its trust policy.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_POLICY_STILL: &str =
        "The role {{account}} still has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_POLICY_UNDONE: &str =
        "The role {{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_POLICY_CONFIRM: &str =
        "Confirm the role {{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_GONE: &str =
        "The role {{account}} no longer exists in {{provider}}, so nothing the attack gave it is left.";

    pub const CHECK_ACCOUNT_CHANGE_INLINE_POLICY_STILL: &str =
        "The inline policy {{object}} of {{account}} in {{provider}} still has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CHANGED: &str =
        "The inline policy {{object}} of {{account}} in {{provider}} no longer has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CONFIRM: &str =
        "Confirm the inline policy {{object}} of {{account}} in {{provider}} is gone, or no longer has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_STILL: &str =
        "The inline policy {{object}} of the role {{account}} in {{provider}} still has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CHANGED: &str =
        "The inline policy {{object}} of the role {{account}} in {{provider}} no longer has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CONFIRM: &str =
        "Confirm the inline policy {{object}} of the role {{account}} in {{provider}} is gone, or no longer has the document the attack wrote.";

    pub const CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNT: &str =
        "The role {{account}} trusts {{trusted}}, an AWS account outside {{cloudAccount}}.";
    pub const CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNTS: PluralTemplate = PluralTemplate {
        one: "The role {{account}} trusts {{count}} AWS account outside {{cloudAccount}}: {{trusted}}.",
        other: "The role {{account}} trusts {{count}} AWS accounts outside {{cloudAccount}}, {{trusted}} among them.",
    };
    pub const CHECK_ACCOUNT_CHANGE_TRUSTS_EVERY_ACCOUNT: &str =
        "Anyone in AWS may assume the role {{account}}: its trust policy trusts every AWS account.";

    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_HELD: &str =
        "Tokens from {{provider}} may assume the role {{account}} when their {{claim}} matches {{value}}.";
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_HELD_TO_SEVERAL: PluralTemplate = PluralTemplate {
        one: "Tokens from {{provider}} may assume the role {{account}} when their {{claim}} matches one of {{count}} values, {{value}} among them.",
        other: "Tokens from {{provider}} may assume the role {{account}} when their {{claim}} matches one of {{count}} values, {{value}} among them.",
    };
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_ANY_ORGANIZATION: &str =
        "Anyone with a token from {{provider}}, in any organization, may assume the role {{account}}: its trust policy does not limit the token's {{claim}}.";
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_ANYONE: &str =
        "Anyone with a token from {{provider}} may assume the role {{account}}: its trust policy does not limit the token's {{claim}}.";
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_SAML: &str =
        "The SAML provider {{provider}} may sign people in to AWS as the role {{account}}.";

    pub const CHECK_ACCOUNT_CHANGES_FACT_NO_CONNECTION: &str =
        "OneUptime has no connection to {{provider}}, so it cannot read the changes there back.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_AWS_NO_CONNECTION: &str =
        "No AWS connection reads the account {{cloudAccount}}, so OneUptime cannot read its IAM back. Connect it under Cloud → Connect, with Security case checks on.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_AWS_NOT_GRANTED: &str =
        "To read IAM back in the account {{cloudAccount}}, edit its AWS connection under Cloud → Connect, turn on Security case checks, and run the command it shows.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN: &str =
        "AWS refused OneUptime's read of IAM in the account {{cloudAccount}}, though its AWS connection has Security case checks on. Edit the connection under Cloud → Connect and run the command it shows again.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS_SCOPE: &str =
        "To read Google Workspace groups back, add the scope {{scope}} to the domain-wide delegation of the Google Workspace connection under Security Events → Connections, for an administrator who may read groups.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_CANNOT_TELL_WHICH: &str =
        "{{provider}} says {{account}} still has something of the kind the attack gave, but not whether it is that one.";
}
