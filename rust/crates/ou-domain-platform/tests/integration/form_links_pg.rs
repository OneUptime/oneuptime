//! The link in the emails about a request that was sent through a form, on PostgreSQL (#18598): it
//! names a domain of the form that is live, or the form's link on OneUptime. And the forms that a
//! status page lists.

use crate::common::mailbox::Mailbox;
use crate::common::{router, send, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_domain_platform::status_page_subscribers::LiveSubscriberNotifier;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// Sends a request through the form, and answers the address that the email about it links to,
/// without the part that names the request.
async fn linked_address(form: &TestForm, router: &Router, mailbox: &Mailbox) -> TestResult<String> {
    let answers = json!({ "title": "Checkout is down", "name": "Ann", "email": "ann@acme.test" });
    let sent = form.submit(router, WayIn::Link, &answers).await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text()?);
    let emails = mailbox.take();
    assert_eq!(emails.len(), 1);
    let mut links = emails[0].html.split("href=\"");
    let (address, _) = links
        .find_map(|link| link.split_once("?followUp"))
        .ok_or("the email has no link to the request")?;
    Ok(address.to_string())
}

/// A page lists its forms in the order they were made, whichever was put on it first.
#[tokio::test]
async fn a_status_page_lists_its_forms_in_the_order_they_were_made() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    let names = ["Ask us", "Members", "Seen by all", "Report a fault", "Beta"];
    let mut forms = Vec::new();
    for name in names {
        forms.push(
            project
                .add_form(name, Target::Incident, &[], json!({}))
                .await?,
        );
    }
    let page = forms[0].status_page_id;
    for form in forms[1..].iter().rev() {
        sqlx::query(r#"INSERT INTO "StatusPageForm" ("statusPageId", "formId") VALUES ($1, $2)"#)
            .bind(page)
            .bind(form.id)
            .execute(&project.pool)
            .await?;
    }
    let address = format!("/api/status-page/forms/{page}");
    let answer = send(&router, Method::GET, &address, &[], None).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let answer = answer.json()?;
    let listed = answer["forms"].as_array().ok_or("no list of forms")?;
    let listed: Vec<_> = listed.iter().map(|form| &form["name"]).collect();
    assert_eq!(listed, names);
    Ok(())
}

#[tokio::test]
async fn an_email_about_a_request_links_to_a_domain_of_the_form_that_is_live() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let mailbox = Arc::new(Mailbox::default());
    let mail = mailbox.mail_service(project.service()?);
    let mut platform = project
        .platform()?
        .with_live_subscriber_notifier(Arc::new(LiveSubscriberNotifier::with_mail_service(mail)));
    platform.config.issues_free_custom_domain_certificates = true;
    let router = router(Arc::new(platform));
    let form = project
        .add_form("Report a problem", Target::Incident, &[], json!({}))
        .await?;
    let on_oneuptime = format!("https://oneuptime.com/accounts/form/{}", form.share_key);
    let on_its_domain = format!("https://{}", form.domain);

    for (is_found, has_certificate, address) in [
        (false, false, &on_oneuptime),
        (true, false, &on_oneuptime),
        (true, true, &on_its_domain),
    ] {
        sqlx::query(
            r#"UPDATE "FormDomain" SET "isCnameVerified" = $2, "isSslProvisioned" = $3
               WHERE "formId" = $1"#,
        )
        .bind(form.id)
        .bind(is_found)
        .bind(has_certificate)
        .execute(&project.pool)
        .await?;
        let linked = linked_address(&form, &router, &mailbox).await?;
        assert_eq!(&linked, address, "{is_found} {has_certificate}");
    }

    // A second domain, only just added, takes no link from the one that is live.
    let new = format!("new-{}", form.domain);
    let domain = json!({ "domain": new, "domainVerificationText": new, "isVerified": true });
    let form_domain = json!({
        "domainId": project.add("Domain", domain).await?,
        "formId": form.id,
        "subdomain": "",
        "fullDomain": new,
        "cnameVerificationToken": Uuid::new_v4(),
    });
    project.add("FormDomain", form_domain).await?;
    let linked = linked_address(&form, &router, &mailbox).await?;
    assert_eq!(linked, on_its_domain);
    Ok(())
}
