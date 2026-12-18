//! What one source (a stapled OCSP response, an OCSP responder, a CRL) said about one
//! certificate (`RevocationAnswer.ts`): a signed, current answer from its issuer, or why
//! there is none, which is never read as "revoked".

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};

/// A source's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RevocationAnswer {
    /// The issuer says it has not revoked the certificate.
    NotRevoked {
        /// When the issuer will publish newer information, if it said.
        next_update: Option<DateTime<Utc>>,
    },
    /// The issuer says it has.
    Revoked {
        revoked_at: DateTime<Utc>,
        /// In words: "Key Compromise", "Superseded".
        reason: Option<String>,
        next_update: Option<DateTime<Utc>>,
    },
    /// No answer, and why: worded to follow the source's name.
    NoAnswer(String),
}

impl RevocationAnswer {
    pub(super) fn none(problem: impl Into<String>) -> Self {
        Self::NoAnswer(problem.into())
    }

    /// When the issuer publishes newer information, if this is its answer and it said.
    pub(super) fn next_update(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::NotRevoked { next_update } | Self::Revoked { next_update, .. } => *next_update,
            Self::NoAnswer(_) => None,
        }
    }

    /// Whether the issuer answered.
    pub(super) fn is_answer(&self) -> bool {
        !matches!(self, Self::NoAnswer(_))
    }
}

/// How far the probe's clock and the issuer's may be apart, either way, when judging whether
/// an answer is current (`ALLOWED_CLOCK_SKEW_IN_MS`): a probe whose clock is a few minutes
/// off should not lose every answer.
const ALLOWED_CLOCK_SKEW: TimeDelta = TimeDelta::minutes(5);

/// How old an answer that names no next update may be
/// (`MAX_AGE_WITHOUT_NEXT_UPDATE_IN_MS`). RFC 5019 lets an OCSP responder leave it out; a
/// week is the longest validity public certificate authorities give their responses.
const MAX_AGE_WITHOUT_NEXT_UPDATE: TimeDelta = TimeDelta::days(7);

/// The CRLReason that takes a certificate off a delta CRL.
pub(super) const REASON_REMOVE_FROM_CRL: u32 = 8;

/// A CRLReason (RFC 5280 section 5.3.1) in words.
pub(super) fn reason_name(code: u32) -> String {
    match code {
        0 => "Unspecified",
        1 => "Key Compromise",
        2 => "CA Compromise",
        3 => "Affiliation Changed",
        4 => "Superseded",
        5 => "Cessation Of Operation",
        6 => "Certificate Hold",
        REASON_REMOVE_FROM_CRL => "Remove From CRL",
        9 => "Privilege Withdrawn",
        10 => "AA Compromise",
        other => return format!("Reason {other}"),
    }
    .to_string()
}

/// Why an answer issued at `this_update` and valid until `next_update` cannot be relied on
/// now, if it cannot (`RevocationAnswerUtil.checkCurrent`).
pub(super) fn why_not_current(
    this_update: DateTime<Utc>,
    next_update: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<String> {
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    if this_update - now > ALLOWED_CLOCK_SKEW {
        return Some("is dated in the future".to_string());
    }
    match next_update {
        Some(next) if now - next > ALLOWED_CLOCK_SKEW => Some(format!(
            "is out of date (its next update was due {})",
            iso(next)
        )),
        Some(_) => None,
        None if now - this_update > MAX_AGE_WITHOUT_NEXT_UPDATE => {
            Some(format!("is out of date (issued {})", iso(this_update)))
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_current_from_its_update_to_the_next_give_or_take_five_minutes() {
        let now = DateTime::UNIX_EPOCH + TimeDelta::days(20_000);
        let minutes = |count: i64| now + TimeDelta::minutes(count);
        let week = 7 * 24 * 60;
        for (this_update, next_update, why) in [
            (-60, Some(60), None),
            // A clock a few minutes off, either way.
            (5, Some(60), None),
            (6, Some(60), Some("is dated in the future")),
            (-60, Some(-5), None),
            (
                -60,
                Some(-6),
                Some("is out of date (its next update was due 2024-10-03T23:54:00.000Z)"),
            ),
            // One that names no next update is good for a week.
            (-week, None, None),
            (
                -week - 1,
                None,
                Some("is out of date (issued 2024-09-26T23:59:00.000Z)"),
            ),
        ] {
            assert_eq!(
                why_not_current(minutes(this_update), next_update.map(minutes), now).as_deref(),
                why,
                "{this_update} {next_update:?}"
            );
        }
    }

    #[test]
    fn reasons_are_named_in_words() {
        assert_eq!(reason_name(1), "Key Compromise");
        assert_eq!(reason_name(5), "Cessation Of Operation");
        // 7 is not used (RFC 5280), and neither is anything past 10.
        assert_eq!(reason_name(7), "Reason 7");
        assert_eq!(reason_name(99), "Reason 99");
    }
}
