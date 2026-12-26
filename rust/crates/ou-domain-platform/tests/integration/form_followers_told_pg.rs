//! Whoever follows a form's request is told of its new state also when the database does not
//! answer at the moment it changes (#18860).

use crate::common::TestResult;
use crate::previous_encryption_key_pg::{a_followed_incident, config, mailing, Mailbox};
use ou_domain_platform::status_pages_forms::tell_form_followers_of_state_change;
use ou_notifications::owed_emails::send_queued_emails;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn followers_are_told_of_a_new_state_once_the_database_answers_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Mailbox::default();
    let state = Arc::new(mailing(&pool, config("a server's key", None), &mailbox));
    let mail = state.mail_service.clone().ok_or("a mail service")?;
    let news = a_followed_incident(&pool, &state, "ann@acme.test").await?;

    sqlx::query(r#"ALTER TABLE "IncidentState" RENAME TO "AwayForAMoment""#)
        .execute(&pool)
        .await?;
    tell_form_followers_of_state_change(&state, news).await;
    assert_eq!(send_queued_emails(&pool, &mail).await?, 0);
    sqlx::query(r#"ALTER TABLE "AwayForAMoment" RENAME TO "IncidentState""#)
        .execute(&pool)
        .await?;

    let mut queued = 0;
    for _ in 0..300 {
        queued += send_queued_emails(&pool, &mail).await?;
        if queued > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(queued, 1);
    let sent = std::mem::take(&mut *mailbox.0.lock());
    let [email] = sent.as_slice() else {
        return Err(format!("one email, not {}", sent.len()).into());
    };
    assert_eq!(email.to, "ann@acme.test");
    let told = "Your request is now Resolved: ";
    assert!(email.subject.starts_with(told), "{}", email.subject);
    Ok(())
}
