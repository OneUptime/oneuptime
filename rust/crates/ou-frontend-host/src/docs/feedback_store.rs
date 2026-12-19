//! "Was this page helpful?", kept on this server for its admins (Node's `DocsFeedbackStore` and
//! `ProductFeedbackService.isDocsFeedbackKept` / `keepDocsAnswer`, #7209).
//!
//! Off by default. While a master admin has switched it on (Admin Dashboard > Feedback,
//! `GlobalConfig.keepDocsFeedback`), each answer is kept in this server's own database as a
//! `docs_page` row of `ProductFeedback` - the page, its language, yes or no, for a no what went
//! wrong, and the version - and sent nowhere else. Admin Dashboard > Feedback reads those rows.
//! The docs reach the database only through a store the app hands them; without one nothing is
//! kept, as on a server that serves the docs alone.

use parking_lot::Mutex;
use sqlx::PgPool;
use std::fmt;
use std::time::{Duration, Instant};
use uuid::Uuid;

use super::{DocsFeedbackAnswer, DOCS_FEEDBACK_REASONS};

/// How long whether answers are kept is remembered (`DOCS_FEEDBACK_SETTING_CACHE_MS`): every
/// docs page asks, and a master admin's switch reaches them within this.
pub const DOCS_FEEDBACK_SETTING_CACHE: Duration = Duration::from_secs(30);

/// The longest topic a feedback row holds (`PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH`).
const TOPIC_MAX_LENGTH: usize = 100;

/// The longest version a feedback row holds (`PRODUCT_FEEDBACK_VERSION_MAX_LENGTH`).
const VERSION_MAX_LENGTH: usize = 40;

/// The kind of feedback a docs answer is (`ProductFeedbackKind.DocsPage`).
const DOCS_PAGE_KIND: &str = "docs_page";

/// Who keeps a docs answer: the server itself (`isRoot`).
const SYSTEM_ACTOR: &str = "System";

/// A docs answer as a `ProductFeedback` row keeps it (`toDocsFeedbackSubmission`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsFeedbackSubmission {
    /// The page under `/docs/<lang>/`: `monitor/website-monitor`.
    pub topic: String,
    /// Yes or no.
    pub is_positive: bool,
    /// What went wrong: only with a no, and only one of the page's own reasons.
    pub reason: Option<String>,
    /// The page it was read on, its language with it: `/docs/de/monitor/website-monitor`.
    pub page: String,
    /// The release this server runs, or `""`.
    pub version: String,
}

/// `answer` as a feedback row keeps it, `version` the release this server runs
/// (`toDocsFeedbackSubmission`); none for a page or language that is not one, so no address or
/// value of anyone's is ever kept.
pub fn to_docs_feedback_submission(
    answer: &DocsFeedbackAnswer,
    version: &str,
) -> Option<DocsFeedbackSubmission> {
    if answer.page.encode_utf16().count() > TOPIC_MAX_LENGTH
        || !is_docs_page(&answer.page)
        || !is_docs_language(&answer.language)
    {
        return None;
    }
    Some(DocsFeedbackSubmission {
        topic: answer.page.clone(),
        is_positive: answer.is_helpful,
        // A reason only says what went wrong: never with a yes.
        reason: answer.reason.clone().filter(|reason| {
            !answer.is_helpful && DOCS_FEEDBACK_REASONS.contains(&reason.as_str())
        }),
        page: format!("/docs/{}/{}", answer.language, answer.page),
        version: to_feedback_version(version),
    })
}

/// A docs page's address as the nav writes it (`DOCS_PAGE_PATTERN`,
/// `^[a-z0-9][a-z0-9_-]*(\/[a-z0-9][a-z0-9_-]*)*$`).
fn is_docs_page(page: &str) -> bool {
    page.split('/').all(|segment| {
        let mut chars = segment.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    })
}

/// A docs language (`DOCS_LANGUAGE_PATTERN`, `^[a-z]{2}(-[a-z]{2})?$`, in any case).
fn is_docs_language(language: &str) -> bool {
    let two_letters = |text: &str| text.len() == 2 && text.chars().all(|c| c.is_ascii_alphabetic());
    match language.split_once('-') {
        None => two_letters(language),
        Some((language, region)) => two_letters(language) && two_letters(region),
    }
}

/// The release as written (`14.0.108`), or `""` for anything else, `unknown` included
/// (`toFeedbackVersion`, and `AppVersion` "unknown" where `APP_VERSION` is unset).
fn to_feedback_version(version: &str) -> String {
    let is_version = !version.is_empty()
        && version != "unknown"
        && version.encode_utf16().count() <= VERSION_MAX_LENGTH
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'));
    if is_version {
        version.to_string()
    } else {
        String::new()
    }
}

/// This server's docs answers, on PostgreSQL.
pub struct PgDocsFeedbackStore {
    pool: PgPool,
    version: String,
    /// Whether answers are kept, and when that was read.
    kept: Mutex<Option<(Instant, bool)>>,
}

impl fmt::Debug for PgDocsFeedbackStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgDocsFeedbackStore")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

impl PgDocsFeedbackStore {
    /// The answers on `pool`, kept with the release `version` this server runs.
    pub fn new(pool: PgPool, version: impl Into<String>) -> Self {
        Self {
            pool,
            version: version.into(),
            kept: Mutex::new(None),
        }
    }

    /// Whether this server keeps the answers (`isDocsFeedbackKept`): only while a master admin
    /// has switched it on, read at most every [`DOCS_FEEDBACK_SETTING_CACHE`]. A read that fails
    /// is no; it is remembered as long, where Node asked again on the next page, so a server
    /// whose database does not answer holds no page up for it more than that often.
    pub async fn is_kept(&self) -> bool {
        if let Some((read_at, kept)) = *self.kept.lock() {
            if read_at.elapsed() < DOCS_FEEDBACK_SETTING_CACHE {
                return kept;
            }
        }
        let read: Result<Option<Option<bool>>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "keepDocsFeedback" FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await;
        match read {
            Ok(value) => {
                let kept = value.flatten() == Some(true);
                *self.kept.lock() = Some((Instant::now(), kept));
                kept
            }
            Err(error) => {
                tracing::debug!(%error, "Whether docs feedback is kept could not be read");
                *self.kept.lock() = Some((Instant::now(), false));
                false
            }
        }
    }

    /// Keeps `answer` while the server keeps them (`DocsFeedbackStore.keep`,
    /// `keepDocsAnswer`): the page, its language, yes or no, a no's reason and the version -
    /// nothing else. Whether it was kept; never an error, as an answer is never worth one.
    pub async fn keep(&self, answer: &DocsFeedbackAnswer) -> bool {
        let Some(submission) = to_docs_feedback_submission(answer, &self.version) else {
            return false;
        };
        if !self.is_kept().await {
            return false;
        }
        let kept = sqlx::query(
            r#"INSERT INTO "ProductFeedback"
                   ("_id", "kind", "topic", "isPositive", "reason", "page", "productVersion",
                    "createdByActorType", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(DOCS_PAGE_KIND)
        .bind(&submission.topic)
        .bind(submission.is_positive)
        .bind(submission.reason.as_deref())
        .bind(&submission.page)
        .bind(&submission.version)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await;
        match kept {
            Ok(_) => true,
            Err(error) => {
                tracing::error!(%error, "Docs feedback could not be kept");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(
        page: &str,
        is_helpful: bool,
        reason: Option<&str>,
        language: &str,
    ) -> DocsFeedbackAnswer {
        DocsFeedbackAnswer {
            page: page.to_string(),
            is_helpful,
            reason: reason.map(ToString::to_string),
            language: language.to_string(),
        }
    }

    #[test]
    fn an_answer_is_kept_as_its_page_its_language_yes_or_no_and_a_nos_reason() {
        assert_eq!(
            to_docs_feedback_submission(
                &answer("monitor/website-monitor", false, Some("missing"), "de"),
                "14.0.108"
            ),
            Some(DocsFeedbackSubmission {
                topic: "monitor/website-monitor".to_string(),
                is_positive: false,
                reason: Some("missing".to_string()),
                page: "/docs/de/monitor/website-monitor".to_string(),
                version: "14.0.108".to_string(),
            })
        );
        // A yes says nothing went wrong, and a reason that is not the page's is none.
        let yes = to_docs_feedback_submission(&answer("a/b", true, Some("missing"), "pt-BR"), "1");
        assert_eq!(yes.as_ref().and_then(|s| s.reason.clone()), None);
        assert_eq!(yes.map(|s| s.page), Some("/docs/pt-BR/a/b".to_string()));
        let odd = to_docs_feedback_submission(&answer("a", false, Some("boring"), "en"), "1");
        assert_eq!(odd.and_then(|s| s.reason), None);
    }

    #[test]
    fn a_page_or_language_that_is_not_one_is_never_kept() {
        for page in [
            "",
            "Monitor/website",
            "monitor//website",
            "monitor/",
            "/monitor",
            "-monitor",
            "monitor/web site",
            "https://example.com",
        ] {
            assert_eq!(
                to_docs_feedback_submission(&answer(page, true, None, "en"), "1"),
                None,
                "{page:?}"
            );
        }
        assert!(
            to_docs_feedback_submission(&answer(&"a".repeat(100), true, None, "en"), "1").is_some()
        );
        assert!(
            to_docs_feedback_submission(&answer(&"a".repeat(101), true, None, "en"), "1").is_none()
        );
        for language in ["e", "eng", "en-", "en-usa", "e1", ""] {
            assert_eq!(
                to_docs_feedback_submission(&answer("a", true, None, language), "1"),
                None,
                "{language:?}"
            );
        }
    }

    #[test]
    fn a_version_is_kept_only_as_written() {
        assert_eq!(to_feedback_version("14.0.108"), "14.0.108");
        assert_eq!(to_feedback_version("1.2.3-rc.1+build"), "1.2.3-rc.1+build");
        for not_one in ["", "unknown", "1.0 beta", "v1/2", &"1".repeat(41)] {
            assert_eq!(to_feedback_version(not_one), "", "{not_one:?}");
        }
        assert_eq!(to_feedback_version(&"1".repeat(40)), "1".repeat(40));
    }
}
