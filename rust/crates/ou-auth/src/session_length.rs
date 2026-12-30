//! How long a person's session may last, and what renewing it decides
//! (`Types/UserSession/SessionLength.ts`, `UserSessionService.decideRenewal`).
//! The server's session lengths, which its Enterprise Edition sets through a
//! [`SessionLengthSource`], end a session once it has lasted its length or
//! gone its idle timeout without activity; without them, a session ends
//! after 30 days without activity.

use crate::crypto_tokens::SSO_SIGN_IN_LIFETIME_SECONDS;
use crate::store::UserSessionRecord;
use crate::AuthError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

const MINUTES_IN_A_DAY: i64 = 24 * 60;

/// The shortest session length a server may set
/// (`MIN_SESSION_LENGTH_IN_MINUTES`).
pub const MIN_SESSION_LENGTH_IN_MINUTES: i64 = 15;

/// The longest session length: a year (`MAX_SESSION_LENGTH_IN_MINUTES`).
pub const MAX_SESSION_LENGTH_IN_MINUTES: i64 = 365 * MINUTES_IN_A_DAY;

/// The shortest idle timeout (`MIN_SESSION_IDLE_TIMEOUT_IN_MINUTES`).
pub const MIN_SESSION_IDLE_TIMEOUT_IN_MINUTES: i64 = 15;

/// The idle timeout when none is set, which is also the longest: 30 days
/// (`DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES`).
pub const DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES: i64 = 30 * MINUTES_IN_A_DAY;

/// The longest inactivity a refresh may report, in seconds: twice the
/// longest idle timeout (`MAX_REPORTED_INACTIVITY_IN_SECONDS`).
pub const MAX_REPORTED_INACTIVITY_IN_SECONDS: i64 =
    DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES * 60 * 2;

/// How long an access token lives at most, in seconds
/// (`UserSessionService.ACCESS_TOKEN_LIFETIME_IN_SECONDS`).
pub const ACCESS_TOKEN_LIFETIME_IN_SECONDS: i64 = 15 * 60;

/// Where a refresh reports how long its person has been inactive
/// (`INACTIVE_FOR_IN_SECONDS_FIELD`).
pub const INACTIVE_FOR_IN_SECONDS_FIELD: &str = "inactiveForInSeconds";

/// Where a refresh reports its person's longest inactivity since the last
/// one (`LONGEST_INACTIVITY_FIELD`).
pub const LONGEST_INACTIVITY_FIELD: &str = "longestInactivity";

/// Where a refresh says its page reports activity while it is in use
/// (`REPORTS_ACTIVITY_WHILE_IN_USE_FIELD`), kept with the session.
pub const REPORTS_ACTIVITY_WHILE_IN_USE_FIELD: &str = "reportsActivityWhileInUse";

/// Exact Node refusal message for invalid session length values (`SessionLength.ts`, `#14489` #13).
pub const SESSION_LENGTH_PROBLEM: &str = "A session length must be a whole number of minutes from 15 to 525600 (a year), or empty for no limit.";

/// Exact Node refusal message for invalid idle timeout values (`SessionLength.ts`, `#14489` #13).
pub const SESSION_IDLE_TIMEOUT_PROBLEM: &str = "An idle timeout must be a whole number of minutes from 15 to 43200 (30 days), or empty for 30 days.";

/// Exact Node refusal message for invalid `useSeparateSsoSessionLengths` values (`SessionLength.ts`, `#14489` #13).
pub const SEPARATE_SSO_SESSION_LENGTHS_PROBLEM: &str =
    "Separate lengths for SSO sign-ins must be true or false.";

/// All five `GlobalConfig` columns validated by `validate_session_length_settings`.
pub const SESSION_LENGTH_SETTING_COLUMNS: [&str; 5] = [
    "sessionLengthInMinutes",
    "sessionIdleTimeoutInMinutes",
    "useSeparateSsoSessionLengths",
    "ssoSessionLengthInMinutes",
    "ssoSessionIdleTimeoutInMinutes",
];

/// Validates a single session-length `GlobalConfig` column value, returning Node's exact
/// refusal text when invalid (`getSessionLengthSettingProblem`, `#14489` #13).
pub fn session_length_setting_problem(column: &str, value: Option<&Value>) -> Option<&'static str> {
    let val = value?;
    if val.is_null() {
        return None;
    }
    if column == "useSeparateSsoSessionLengths" {
        return (!val.is_boolean()).then_some(SEPARATE_SSO_SESSION_LENGTHS_PROBLEM);
    }
    let (min, max, problem) = match column {
        "sessionLengthInMinutes" | "ssoSessionLengthInMinutes" => (
            MIN_SESSION_LENGTH_IN_MINUTES,
            MAX_SESSION_LENGTH_IN_MINUTES,
            SESSION_LENGTH_PROBLEM,
        ),
        "sessionIdleTimeoutInMinutes" | "ssoSessionIdleTimeoutInMinutes" => (
            MIN_SESSION_IDLE_TIMEOUT_IN_MINUTES,
            DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES,
            SESSION_IDLE_TIMEOUT_PROBLEM,
        ),
        _ => return None,
    };
    // Match JS `typeof value === "number" && Number.isInteger(value)`: reject strings, booleans,
    // floats with a fractional part, and out-of-range integers.
    let n = val.as_i64().or_else(|| {
        val.as_f64()
            .filter(|f| {
                f.is_finite() && f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64
            })
            .map(|f| f as i64)
    });
    match n {
        Some(v) if (min..=max).contains(&v) => None,
        _ => Some(problem),
    }
}

/// Validates all session-length settings present in a `GlobalConfig` write payload
/// (`GlobalConfigService.assertSessionLengthsAreValid`, `#14489` #13).
pub fn validate_session_length_settings(
    row: &serde_json::Map<String, Value>,
) -> Result<(), &'static str> {
    for column in SESSION_LENGTH_SETTING_COLUMNS {
        if let Some(problem) = session_length_setting_problem(column, row.get(column)) {
            return Err(problem);
        }
    }
    Ok(())
}

/// What one kind of sign-in is held to (`SessionLengthRule`): how long a
/// session may last, and how long it may go without activity (30 days when
/// unset), in minutes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLengthRule {
    /// How long a session may last; `None`: as long as it is in use.
    pub length_in_minutes: Option<i64>,
    /// How long it may go without activity; `None`: 30 days.
    pub idle_timeout_in_minutes: Option<i64>,
}

impl SessionLengthRule {
    /// How long a session may go without activity
    /// (`getIdleTimeoutInMinutes`).
    pub fn idle_timeout(self) -> Duration {
        let minutes = self
            .idle_timeout_in_minutes
            .unwrap_or(DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES);
        Duration::minutes(minutes)
    }

    /// The rule with each value outside its range taken as unset
    /// (`readSessionLengthValue`).
    fn sanitized(self) -> Self {
        let within = |value: Option<i64>, min, max| value.filter(|v| (min..=max).contains(v));
        Self {
            length_in_minutes: within(
                self.length_in_minutes,
                MIN_SESSION_LENGTH_IN_MINUTES,
                MAX_SESSION_LENGTH_IN_MINUTES,
            ),
            idle_timeout_in_minutes: within(
                self.idle_timeout_in_minutes,
                MIN_SESSION_IDLE_TIMEOUT_IN_MINUTES,
                DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES,
            ),
        }
    }

    fn is_set(self) -> bool {
        self.length_in_minutes.is_some() || self.idle_timeout_in_minutes.is_some()
    }
}

/// The server's session lengths (`SessionLengths`): one rule for sign-ins
/// that are not through SSO, and one for those that are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLengths {
    /// Sign-ins with a password, a link or a passkey.
    pub standard: SessionLengthRule,
    /// Sign-ins through SSO.
    pub sso: SessionLengthRule,
}

impl SessionLengths {
    /// The lengths as the server takes them from its Enterprise Edition
    /// (`EnterpriseEdition.getUserSessionLengths`): each value outside its
    /// range unset (`sanitizeSessionLengths`), and none at all when nothing
    /// is left set (`hasSessionLimits`).
    pub fn limits(self) -> Option<Self> {
        let sanitized = Self {
            standard: self.standard.sanitized(),
            sso: self.sso.sanitized(),
        };
        (sanitized.standard.is_set() || sanitized.sso.is_set()).then_some(sanitized)
    }
}

/// The rule a sign-in is held to (`getSessionLengthRule`).
fn rule_of(lengths: Option<&SessionLengths>, is_sso_sign_in: bool) -> SessionLengthRule {
    let lengths = lengths.copied().unwrap_or_default();
    if is_sso_sign_in {
        lengths.sso
    } else {
        lengths.standard
    }
}

/// Why the server's session lengths ended a session (`SessionEndReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEndReason {
    /// It lasted its length (`length-reached`).
    LengthReached,
    /// It went its idle timeout without activity (`inactive`).
    Inactive,
}

impl SessionEndReason {
    /// What a refresh of the ended session is told
    /// (`SESSION_ENDED_MESSAGES`).
    pub fn message(self) -> &'static str {
        match self {
            Self::LengthReached => {
                "Your sign-in has lasted as long as this server allows. Please sign in again."
            }
            Self::Inactive => {
                "You were signed out after a period without activity. Please sign in again."
            }
        }
    }

    /// What the ended session's `revokedReason` says
    /// (`SESSION_END_REVOKED_REASONS`, the words of its end cause).
    pub fn revoked_reason(self) -> &'static str {
        match self {
            Self::LengthReached => "Session length reached",
            Self::Inactive => "Idle timeout reached",
        }
    }

    /// The reason a session's `revokedReason` names, when the session
    /// lengths ended it (`getSessionLengthEndReason`).
    pub fn from_revoked_reason(revoked_reason: &str) -> Option<Self> {
        [Self::LengthReached, Self::Inactive]
            .into_iter()
            .find(|reason| reason.revoked_reason() == revoked_reason)
    }
}

/// What a session's end is reckoned from (`SessionFacts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionFacts {
    /// When it signed in.
    pub signed_in_at: DateTime<Utc>,
    /// When its person was last active.
    pub last_active_at: DateTime<Utc>,
    /// Whether it signed in through SSO.
    pub is_sso_sign_in: bool,
}

impl SessionFacts {
    /// What `session` keeps of them (`UserSessionService.getSessionFacts`):
    /// it signed in when it was made, and through SSO when it is not a
    /// global sign-in.
    pub fn of(session: &UserSessionRecord) -> Self {
        Self {
            signed_in_at: session.created_at,
            last_active_at: session.last_active_at,
            is_sso_sign_in: !session.is_global_login,
        }
    }
}

/// `at` moved on by `by`, or the latest time there is past it.
fn later(at: DateTime<Utc>, by: Duration) -> DateTime<Utc> {
    at.checked_add_signed(by)
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// When a session ends, and why (`getSessionEnd`): its idle timeout from
/// its last activity, or its length from its sign-in when that comes first.
pub fn session_end(
    facts: &SessionFacts,
    lengths: Option<&SessionLengths>,
) -> (DateTime<Utc>, SessionEndReason) {
    let rule = rule_of(lengths, facts.is_sso_sign_in);
    let idle_ends_at = later(facts.last_active_at, rule.idle_timeout());
    let length_ends_at = rule
        .length_in_minutes
        .map(|minutes| later(facts.signed_in_at, Duration::minutes(minutes)));
    match length_ends_at {
        Some(ends_at) if ends_at <= idle_ends_at => (ends_at, SessionEndReason::LengthReached),
        _ => (idle_ends_at, SessionEndReason::Inactive),
    }
}

/// How long a session's access token lives, in seconds
/// (`UserSessionService.getAccessTokenExpiresInSeconds`): 15 minutes, or
/// until the session ends when that is sooner, and at least a second.
pub fn access_token_lifetime_in_seconds(
    facts: &SessionFacts,
    lengths: Option<&SessionLengths>,
    now: DateTime<Utc>,
) -> i64 {
    let (ends_at, _) = session_end(facts, lengths);
    let until_end = (ends_at - now).num_milliseconds().div_euclid(1000);
    until_end.clamp(1, ACCESS_TOKEN_LIFETIME_IN_SECONDS)
}

/// How long an SSO sign-in's token lives, in seconds
/// (`UserSessionService.getSsoSignInExpiresInSeconds`): 30 days, or the
/// length of a session signed in through SSO when that is shorter.
pub fn sso_sign_in_lifetime_in_seconds(lengths: Option<&SessionLengths>) -> i64 {
    let length = rule_of(lengths, true).length_in_minutes;
    length.map_or(SSO_SIGN_IN_LIFETIME_SECONDS, |minutes| {
        SSO_SIGN_IN_LIFETIME_SECONDS.min(minutes * 60)
    })
}

/// A refresh's report of its person's longest inactivity since the last
/// one (`ReportedInactivity`), in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportedInactivity {
    /// How long it lasted.
    pub for_seconds: i64,
    /// How long ago it ended.
    pub ended_seconds_ago: i64,
}

/// What a refresh reports of its person's activity (`RenewalReport`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenewalReport {
    /// How long its person has been inactive, in seconds.
    pub inactive_for_in_seconds: Option<i64>,
    /// Its person's longest inactivity since the last refresh.
    pub longest_inactivity: Option<ReportedInactivity>,
}

impl RenewalReport {
    /// What a refresh's body reports (`readReportedInactivityInSeconds`,
    /// `readReportedLongestInactivity`): each a number of seconds from 0 to
    /// [`MAX_REPORTED_INACTIVITY_IN_SECONDS`], rounded down, or nothing.
    pub fn read(body: &Value) -> Self {
        let longest = &body[LONGEST_INACTIVITY_FIELD];
        let longest_inactivity = longest
            .is_object()
            .then(|| {
                let for_seconds = reported_seconds(&longest["forSeconds"])?;
                let ended_seconds_ago = reported_seconds(&longest["endedSecondsAgo"])?;
                Some(ReportedInactivity {
                    for_seconds,
                    ended_seconds_ago,
                })
            })
            .flatten();
        Self {
            inactive_for_in_seconds: reported_seconds(&body[INACTIVE_FOR_IN_SECONDS_FIELD]),
            longest_inactivity,
        }
    }
}

/// A reported number of seconds (`readReportedInactivityInSeconds`).
fn reported_seconds(value: &Value) -> Option<i64> {
    let seconds = value.as_f64()?;
    let max = MAX_REPORTED_INACTIVITY_IN_SECONDS as f64;
    // Within 0 to the maximum, so the floor is a whole number that fits.
    (0.0..=max)
        .contains(&seconds)
        .then(|| seconds.floor() as i64)
}

/// What renewing a session decides (`SessionRenewalOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renewal {
    /// The session has ended, for `reason`; its person was last active at
    /// `last_active_at`, which its end is kept with.
    Ended {
        /// Why it ended.
        reason: SessionEndReason,
        /// When its person was last active before it did.
        last_active_at: DateTime<Utc>,
    },
    /// The session goes on, its person last active at `last_active_at`.
    Renewed {
        /// When its person was last active.
        last_active_at: DateTime<Utc>,
    },
}

/// What renewing a session at `now` decides under the server's session
/// lengths (`decideSessionRenewal`). A refresh's report counts only under
/// an idle timeout the server set: its inactivity moves the last activity
/// back no earlier than the session's own, and a reported inactivity as
/// long as the idle timeout ends the session from where it began.
pub fn decide_renewal(
    facts: &SessionFacts,
    lengths: Option<&SessionLengths>,
    report: &RenewalReport,
    now: DateTime<Utc>,
) -> Renewal {
    let rule = rule_of(lengths, facts.is_sso_sign_in);
    let report = if rule.idle_timeout_in_minutes.is_some() {
        *report
    } else {
        RenewalReport::default()
    };
    // `getActivityAtRenewal`: never before the session's own last
    // activity, and never after now.
    let last_active_at = match report.inactive_for_in_seconds {
        None => now,
        Some(seconds) => (now - Duration::seconds(seconds))
            .max(facts.last_active_at)
            .min(now),
    };
    let mut idle_from = match report.inactive_for_in_seconds {
        None => facts.last_active_at,
        Some(_) => last_active_at,
    };
    // `getUnknownInactivity`: an inactivity the session's own last
    // activity does not account for.
    if let Some(longest) = report.longest_inactivity {
        let to = now - Duration::seconds(longest.ended_seconds_ago);
        let from = (to - Duration::seconds(longest.for_seconds)).max(facts.last_active_at);
        if to > from && to - from >= rule.idle_timeout() && from < idle_from {
            idle_from = from;
        }
    }
    let idle_facts = SessionFacts {
        last_active_at: idle_from,
        ..*facts
    };
    let (ends_at, reason) = session_end(&idle_facts, lengths);
    if ends_at > now {
        return Renewal::Renewed { last_active_at };
    }
    let last_active_at = if idle_from <= ends_at {
        idle_from
    } else {
        facts.last_active_at
    };
    Renewal::Ended {
        reason,
        last_active_at,
    }
}

/// Where the server's session lengths come from: its Enterprise Edition
/// (`EnterpriseEdition.getUserSessionLengths`). The Community Edition sets
/// none ([`NoSessionLengths`]).
#[async_trait]
pub trait SessionLengthSource: Send + Sync + std::fmt::Debug {
    /// The session lengths set, or `None` when none are.
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError>;

    /// The lengths just changed, on this server or another
    /// (`EnterpriseEdition.forgetUserSessionLengths`): what the source keeps of them is
    /// forgotten, so the next ask is answered from a read made after the change. A source that
    /// keeps nothing has nothing to forget.
    fn forget_user_session_lengths(&self) {}
}

/// The Community Edition's session lengths: none.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSessionLengths;

#[async_trait]
impl SessionLengthSource for NoSessionLengths {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// When the probe of Node's `decideSessionRenewal` decided.
    const NOW: &str = "2026-12-13T12:00:00Z";

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn rule(length: Option<i64>, idle: Option<i64>) -> SessionLengthRule {
        SessionLengthRule {
            length_in_minutes: length,
            idle_timeout_in_minutes: idle,
        }
    }

    fn lengths(standard: SessionLengthRule, sso: SessionLengthRule) -> Option<SessionLengths> {
        Some(SessionLengths { standard, sso })
    }

    /// One of the probe's sessions: signed in and last active so many
    /// minutes before [`NOW`], what its refresh reported, and what Node
    /// decided of it and how long Node let its access token live.
    struct Case {
        name: &'static str,
        signed_in: i64,
        last_active: i64,
        is_sso: bool,
        lengths: Option<SessionLengths>,
        report: RenewalReport,
        ended: Option<SessionEndReason>,
        last_active_at: &'static str,
        token_life: i64,
    }

    fn report(seconds: Option<i64>, longest: Option<(i64, i64)>) -> RenewalReport {
        RenewalReport {
            inactive_for_in_seconds: seconds,
            longest_inactivity: longest.map(|(for_seconds, ended_seconds_ago)| {
                ReportedInactivity {
                    for_seconds,
                    ended_seconds_ago,
                }
            }),
        }
    }

    fn cases() -> Vec<Case> {
        let none = rule(None, None);
        let idle_30 = lengths(rule(None, Some(30)), none);
        let unreported = report(None, None);
        let case = |name, signed_in, last_active, lengths, report| Case {
            name,
            signed_in,
            last_active,
            is_sso: false,
            lengths,
            report,
            ended: None,
            last_active_at: NOW,
            token_life: ACCESS_TOKEN_LIFETIME_IN_SECONDS,
        };
        let ended = |case: Case, reason, last_active_at| Case {
            ended: Some(reason),
            last_active_at,
            token_life: 1,
            ..case
        };
        let renewed_at = |case: Case, last_active_at| Case {
            last_active_at,
            ..case
        };
        let length_60 = lengths(rule(Some(60), None), none);
        vec![
            case("none, fresh", 60, 10, None, unreported),
            ended(
                case("none, idle 31 days", 50000, 31 * 1440, None, unreported),
                SessionEndReason::Inactive,
                "2026-11-12T12:00:00Z",
            ),
            case(
                "none, report ignored",
                60,
                10,
                None,
                report(Some(300), None),
            ),
            ended(
                case("length reached", 120, 1, length_60, unreported),
                SessionEndReason::LengthReached,
                "2026-12-13T11:59:00Z",
            ),
            case("length not reached", 30, 1, length_60, unreported),
            renewed_at(
                case(
                    "idle reported",
                    120,
                    1,
                    idle_30,
                    report(Some(45 * 60), None),
                ),
                "2026-12-13T11:59:00Z",
            ),
            renewed_at(
                case(
                    "idle reported short",
                    120,
                    1,
                    idle_30,
                    report(Some(600), None),
                ),
                "2026-12-13T11:59:00Z",
            ),
            ended(
                case("idle stored", 120, 40, idle_30, unreported),
                SessionEndReason::Inactive,
                "2026-12-13T11:20:00Z",
            ),
            ended(
                Case {
                    is_sso: true,
                    ..case(
                        "sso rule",
                        120,
                        1,
                        lengths(none, rule(Some(60), None)),
                        unreported,
                    )
                },
                SessionEndReason::LengthReached,
                "2026-12-13T11:59:00Z",
            ),
            Case {
                is_sso: true,
                ..case("sso rule standard ignored", 120, 1, length_60, unreported)
            },
            ended(
                case(
                    "longest inactivity",
                    300,
                    100,
                    idle_30,
                    report(Some(60), Some((40 * 60, 600))),
                ),
                SessionEndReason::Inactive,
                "2026-12-13T11:10:00Z",
            ),
            Case {
                token_life: 1,
                ..renewed_at(
                    case(
                        "longest inactivity short",
                        300,
                        100,
                        idle_30,
                        report(Some(60), Some((20 * 60, 600))),
                    ),
                    "2026-12-13T11:59:00Z",
                )
            },
            ended(
                case(
                    "length before idle",
                    100,
                    50,
                    lengths(rule(Some(90), Some(30)), none),
                    unreported,
                ),
                SessionEndReason::Inactive,
                "2026-12-13T11:10:00Z",
            ),
            case(
                "report in future clamps",
                100,
                5,
                idle_30,
                report(Some(0), None),
            ),
        ]
    }

    #[test]
    fn renewals_decide_as_nodes_do() -> Result<(), chrono::ParseError> {
        let now = at(NOW)?;
        for case in cases() {
            let facts = SessionFacts {
                signed_in_at: now - Duration::minutes(case.signed_in),
                last_active_at: now - Duration::minutes(case.last_active),
                is_sso_sign_in: case.is_sso,
            };
            let lengths = case.lengths.as_ref();
            let last_active_at = at(case.last_active_at)?;
            let expected = match case.ended {
                Some(reason) => Renewal::Ended {
                    reason,
                    last_active_at,
                },
                None => Renewal::Renewed { last_active_at },
            };
            let decided = decide_renewal(&facts, lengths, &case.report, now);
            assert_eq!(decided, expected, "{}", case.name);
            let token_life = access_token_lifetime_in_seconds(&facts, lengths, now);
            assert_eq!(token_life, case.token_life, "{}", case.name);
        }
        Ok(())
    }

    #[test]
    fn an_activity_stored_in_the_future_is_kept_to_now() -> Result<(), chrono::ParseError> {
        let now = at(NOW)?;
        let facts = SessionFacts {
            signed_in_at: now - Duration::minutes(60),
            last_active_at: now + Duration::minutes(5),
            is_sso_sign_in: false,
        };
        let idle_30 = lengths(rule(None, Some(30)), rule(None, None));
        let reported = report(Some(60), None);
        let decided = decide_renewal(&facts, idle_30.as_ref(), &reported, now);
        assert_eq!(
            decided,
            Renewal::Renewed {
                last_active_at: now
            }
        );
        Ok(())
    }

    #[test]
    fn a_session_signed_in_at_the_end_of_time_ends_there() {
        let facts = SessionFacts {
            signed_in_at: DateTime::<Utc>::MAX_UTC,
            last_active_at: DateTime::<Utc>::MAX_UTC,
            is_sso_sign_in: false,
        };
        let end = session_end(
            &facts,
            lengths(rule(Some(60), None), rule(None, None)).as_ref(),
        );
        assert_eq!(
            end,
            (DateTime::<Utc>::MAX_UTC, SessionEndReason::LengthReached)
        );
    }

    #[test]
    fn reports_are_read_as_nodes_are() {
        // `readReportedInactivityInSeconds` of 5.9, -1, 5184000, 5184001,
        // "5" and null.
        let read = |value: Value| {
            let body = json!({ INACTIVE_FOR_IN_SECONDS_FIELD: value });
            RenewalReport::read(&body).inactive_for_in_seconds
        };
        let values = [json!(5.9), json!(-1), json!(5_184_000), json!(5_184_001)];
        let read_values: Vec<Option<i64>> = values.into_iter().map(read).collect();
        assert_eq!(read_values, [Some(5), None, Some(5_184_000), None]);
        assert_eq!((read(json!("5")), read(Value::Null)), (None, None));
        assert_eq!(RenewalReport::read(&Value::Null), RenewalReport::default());

        // `readReportedLongestInactivity`.
        let longest = |value: Value| {
            let body = json!({ LONGEST_INACTIVITY_FIELD: value });
            RenewalReport::read(&body).longest_inactivity
        };
        assert_eq!(
            longest(json!({ "forSeconds": 100, "endedSecondsAgo": 5.5 })),
            Some(ReportedInactivity {
                for_seconds: 100,
                ended_seconds_ago: 5
            })
        );
        let refused = [
            json!({ "forSeconds": 100 }),
            json!([1, 2]),
            Value::Null,
            json!({ "forSeconds": -1, "endedSecondsAgo": 1 }),
        ];
        assert!(refused.into_iter().all(|value| longest(value).is_none()));
    }

    #[test]
    fn lengths_out_of_range_are_unset_as_nodes_are() {
        let none = rule(None, None);
        let out_of_range = SessionLengths {
            standard: rule(Some(14), Some(43_201)),
            sso: rule(Some(MAX_SESSION_LENGTH_IN_MINUTES + 1), Some(14)),
        };
        assert_eq!(out_of_range.limits(), None);
        assert_eq!(SessionLengths::default().limits(), None);
        let edges = SessionLengths {
            standard: rule(Some(15), Some(DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES)),
            sso: rule(Some(MAX_SESSION_LENGTH_IN_MINUTES), Some(15)),
        };
        assert_eq!(edges.limits(), Some(edges));
        let sso_only = SessionLengths {
            standard: rule(Some(10), None),
            sso: rule(None, Some(60)),
        };
        let kept = SessionLengths {
            standard: none,
            sso: rule(None, Some(60)),
        };
        assert_eq!(sso_only.limits(), Some(kept));
    }

    #[test]
    fn reasons_read_and_say_nodes_words() {
        let reasons = [SessionEndReason::LengthReached, SessionEndReason::Inactive];
        for reason in reasons {
            let read = SessionEndReason::from_revoked_reason(reason.revoked_reason());
            assert_eq!(read, Some(reason));
        }
        assert_eq!(SessionEndReason::from_revoked_reason("User logout"), None);
        assert_eq!(
            SessionEndReason::Inactive.message(),
            "You were signed out after a period without activity. Please sign in again."
        );
    }

    #[test]
    fn an_sso_sign_in_lives_no_longer_than_its_length() {
        let thirty_days = SSO_SIGN_IN_LIFETIME_SECONDS;
        assert_eq!(sso_sign_in_lifetime_in_seconds(None), thirty_days);
        let sso_hour = lengths(rule(None, None), rule(Some(60), None));
        assert_eq!(sso_sign_in_lifetime_in_seconds(sso_hour.as_ref()), 3600);
        let standard_hour = lengths(rule(Some(60), None), rule(None, None));
        let lifetime = sso_sign_in_lifetime_in_seconds(standard_hour.as_ref());
        assert_eq!(lifetime, thirty_days);
        let year = lengths(
            rule(None, None),
            rule(Some(MAX_SESSION_LENGTH_IN_MINUTES), None),
        );
        assert_eq!(sso_sign_in_lifetime_in_seconds(year.as_ref()), thirty_days);
    }

    #[tokio::test]
    async fn the_community_edition_sets_no_lengths() -> Result<(), AuthError> {
        assert_eq!(NoSessionLengths.user_session_lengths().await?, None);
        // It keeps none, so when the lengths change it has nothing to forget.
        NoSessionLengths.forget_user_session_lengths();
        assert_eq!(NoSessionLengths.user_session_lengths().await?, None);
        Ok(())
    }
}
