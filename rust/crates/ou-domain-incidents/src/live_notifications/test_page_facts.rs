//! What the words of a test page ([`crate::page_words::test_page`]) tell: the severity it stands
//! in for, and who sent it. A test that does not say what it stands in for is not sent.

use super::{LiveNotificationDispatcher, LoadedPageRow, PageContent};
use crate::page_words::test_page::{SentBy, TestPageWords};
use crate::paging_feed::text::STEP_ERROR;
use ou_i18n::ServerTranslator;
use ou_notifications::rules::UserOnCallPageStatus;
use ou_workers::executors::owner_notifications::load_user_language;
use sqlx::Row;

/// What the log says of a test that does not say what it stands in for: which of the person's
/// rules it would try is not known.
pub(crate) const UNREADABLE_TEST_MESSAGE: &str =
    "This test page does not say which kind of page and severity it tests, so nothing was sent.";

impl LoadedPageRow {
    /// Whether it is a test that does not say which kind of page, and which severity, it stands in
    /// for.
    pub(super) fn lacks_what_it_tests(&self) -> bool {
        let kind = self.test_page_record_kind.as_deref().unwrap_or_default();
        let is_of_a_kind = ["Incident", "Alert"]
            .iter()
            .any(|known| kind.eq_ignore_ascii_case(known));
        let says_what = is_of_a_kind && self.test_page_severity_id.is_some();
        self.is_test_page && self.trigger_type().is_none() && !says_what
    }
}

/// What all messages of a test page tell, read once for them.
#[derive(Debug, Clone)]
pub(super) struct TestPageFacts {
    /// In the language of the person it reaches.
    translator: ServerTranslator,
    is_alert: bool,
    /// As the project calls it. Empty when none is known.
    severity: String,
    sent_by: SentBy,
}

impl TestPageFacts {
    /// What the project calls the severity it stands in for.
    pub(super) fn severity(&self) -> Option<&str> {
        (!self.severity.is_empty()).then_some(self.severity.as_str())
    }

    /// The language of the person it reaches.
    pub(super) fn language(&self) -> &'static str {
        self.translator.language()
    }

    pub(super) fn words<'a>(&'a self, content: &'a PageContent) -> TestPageWords<'a> {
        self.words_in(self.translator, content)
    }

    /// A call is in English too where no voice speaks the person's language.
    pub(super) fn words_in<'a>(
        &'a self,
        translator: ServerTranslator,
        content: &'a PageContent,
    ) -> TestPageWords<'a> {
        TestPageWords {
            translator,
            is_alert: self.is_alert,
            project: &content.project_name,
            severity: &self.severity,
            sent_by: &self.sent_by,
        }
    }
}

impl LiveNotificationDispatcher {
    /// Ends `page`, a test that does not say what it stands in for, and says so in the log.
    pub(super) async fn note_unreadable_test(
        &self,
        page: &LoadedPageRow,
    ) -> Result<(), sqlx::Error> {
        let line = (STEP_ERROR, UNREADABLE_TEST_MESSAGE);
        let status = UserOnCallPageStatus::Error;
        self.note_page(page, status, UNREADABLE_TEST_MESSAGE, line)
            .await
    }

    /// None for a page that is no test. A test goes out in plainer words when something it tells
    /// cannot be read.
    pub(super) async fn read_test_page_facts(&self, page: &LoadedPageRow) -> Option<TestPageFacts> {
        if !page.is_test_page {
            return None;
        }
        let is_alert = page
            .test_page_record_kind
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("Alert"));
        let (severity, sent_by) = match self.severity_and_sender_of_test(page, is_alert).await {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(
                    user_on_call_log_id = %page.user_on_call_log_id, %error,
                    "Could not read what a test page tells, which goes out in plainer words."
                );
                Default::default()
            }
        };
        let language = load_user_language(&self.pool, page.user_id).await;
        Some(TestPageFacts {
            translator: ServerTranslator::for_reader(language.as_deref()),
            is_alert,
            severity,
            sent_by,
        })
    }

    async fn severity_and_sender_of_test(
        &self,
        page: &LoadedPageRow,
        is_alert: bool,
    ) -> Result<(String, SentBy), sqlx::Error> {
        let severities = if is_alert {
            "AlertSeverity"
        } else {
            "IncidentSeverity"
        };
        let run = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT severity."name" AS "severity", policy."name" AS "policy",
                      COALESCE(NULLIF(BTRIM(sender."name"), ''), sender."email") AS "sender",
                      COALESCE(run."createdByUserId" = $2, FALSE) AS "isThePerson"
               FROM "OnCallDutyPolicyExecutionLog" run
               LEFT JOIN "{severities}" severity
                 ON severity."_id" = run."testPageSeverityId" AND severity."deletedAt" IS NULL
               LEFT JOIN "OnCallDutyPolicy" policy
                 ON policy."_id" = run."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
               LEFT JOIN "User" sender
                 ON sender."_id" = run."createdByUserId" AND sender."deletedAt" IS NULL
               WHERE run."_id" = $1 AND run."deletedAt" IS NULL"#
        )))
        .bind(page.execution_log_id)
        .bind(page.user_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(run) = run else {
            return Ok(Default::default());
        };
        let named = |column: &str| -> Result<String, sqlx::Error> {
            Ok(run
                .try_get::<Option<String>, _>(column)?
                .unwrap_or_default())
        };
        let sent_by = SentBy {
            name: named("sender")?,
            is_the_person: run.try_get("isThePerson")?,
            policy: named("policy")?,
        };
        Ok((named("severity")?, sent_by))
    }
}
