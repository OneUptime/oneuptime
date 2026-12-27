//! The logos that go inside emails, from where they are saved to the email that carries them (#17154).

use crate::email_branding_license_pg::{
    data_url, mail_service, pg_store, save_branding, send, Outbox,
};
use crate::email_support::{TestResult, TINY_PNG_B64};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_notifications::email::EmailMessage;
use ou_notifications::email_logos::LogoPainter;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::set_own_branding_gate;
use serde_json::json;
use sqlx::PgPool;
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0h9v9z\"/></svg>";

/// A shell in place of the server's own binary: it draws a picture of one pixel for everything,
/// and leaves the file it got in `folder`, called after the sides it was asked for.
fn painter(folder: &Path) -> std::io::Result<LogoPainter> {
    let made = STANDARD
        .decode(TINY_PNG_B64)
        .map_err(std::io::Error::other)?;
    std::fs::write(folder.join("made"), made)?;
    let folder = folder.display();
    let script = format!("cat > {folder}/$0x$1; cat {folder}/made");
    Ok(LogoPainter::new("/bin/sh", &["-c", &script]))
}

/// A status page with `logo`, which was uploaded in `files_project`.
async fn page_with_logo(
    pool: &PgPool,
    project: Uuid,
    files_project: Uuid,
    logo: &[u8],
) -> Result<Uuid, sqlx::Error> {
    let (page, file) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug")
           VALUES ($1, 1, $2, $3, 'logo.svg', 'image/svg+xml', $4)"#,
    )
    .bind(file)
    .bind(files_project)
    .bind(logo)
    .bind(file.to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "logoFileId")
           VALUES ($1, 1, $2, 'Acme', $3, $4)"#,
    )
    .bind(page)
    .bind(project)
    .bind(page.to_string())
    .bind(file)
    .execute(pool)
    .await?;
    Ok(page)
}

/// An email that shows the logo of `page`, as it went out.
async fn email_of(
    service: &MailService,
    outbox: &Outbox,
    page: Uuid,
) -> Result<EmailMessage, Box<dyn std::error::Error>> {
    let vars = json!({
        "logoUrl": format!("https://oneuptime.test/status-page-api/logo/{page}"),
        "statusPageName": "Acme",
    });
    let email = OutgoingEmail {
        to_email: "person@example.test".to_owned(),
        envelope: EmailEnvelope {
            subject: "You have been subscribed to Acme".to_owned(),
            template_type: Some("SubscribedToStatusPage.hbs".to_owned()),
            vars: vars.as_object().cloned().unwrap_or_default(),
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    };
    service.send(&email, &EmailSendOptions::default()).await?;
    Ok(outbox.last()?)
}

fn carries_what_was_drawn(email: &EmailMessage) -> bool {
    let carried = |name: &str| {
        email
            .inline_images
            .iter()
            .any(|image| image.file_name == name)
    };
    let drawn = email
        .inline_images
        .iter()
        .any(|image| image.base64 == TINY_PNG_B64);
    drawn && (carried("status-page-logo.png") || carried("logo.png"))
}

#[tokio::test]
async fn a_status_pages_logo_of_any_kind_goes_inside_its_emails() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let folder = tempfile::tempdir()?;
    let outbox = Arc::new(Outbox::default());
    let service = mail_service(
        Arc::new(pg_store(&pool)),
        &outbox,
        EmailRenderSettings::default(),
    )
    .with_logo_painter(painter(folder.path())?);
    let (project, other) = (Uuid::new_v4(), Uuid::new_v4());
    for id in [project, other] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(id)
        .bind(id.to_string())
        .execute(&pool)
        .await?;
    }

    let mut large = STANDARD.decode(TINY_PNG_B64)?;
    large.resize(600 * 1024, 0);
    let asked = folder.path().join("600x144");
    for logo in [SVG, &large] {
        let page = page_with_logo(&pool, project, project, logo).await?;
        let email = email_of(&service, &outbox, page).await?;
        assert!(carries_what_was_drawn(&email), "{:?}", email.inline_images);
        assert!(!email.html.contains("/logo/"), "{}", email.html);
        assert!(
            std::fs::read(&asked)? == logo,
            "the file as it was uploaded"
        );

        // The next subscriber's email carries it too, and it is not drawn again.
        std::fs::remove_file(&asked)?;
        let email = email_of(&service, &outbox, page).await?;
        assert!(carries_what_was_drawn(&email), "{:?}", email.inline_images);
        assert!(!asked.exists());
    }

    // What the page itself does not show goes into no email either.
    let archived = page_with_logo(&pool, project, project, SVG).await?;
    sqlx::query(r#"UPDATE "StatusPage" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(archived)
        .execute(&pool)
        .await?;
    let of_another = page_with_logo(&pool, project, other, SVG).await?;
    for page in [archived, of_another] {
        let email = email_of(&service, &outbox, page).await?;
        assert!(!carries_what_was_drawn(&email), "{page}");
    }
    assert!(!asked.exists());
    Ok(())
}

#[tokio::test]
async fn the_installations_own_logo_is_made_for_its_header() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    set_own_branding_gate(Arc::new(|| true));
    let mut large = STANDARD.decode(TINY_PNG_B64)?;
    large.resize(300 * 1024, 0);
    let logo = data_url("image/png", &large);
    save_branding(&pool, "Acme Status", "https://acme.example", &logo).await?;
    let folder = tempfile::tempdir()?;
    let outbox = Arc::new(Outbox::default());
    let service = mail_service(
        Arc::new(pg_store(&pool)),
        &outbox,
        EmailRenderSettings::default(),
    )
    .with_logo_painter(painter(folder.path())?);

    let email = send(&service, &outbox).await?;
    assert!(carries_what_was_drawn(&email), "{:?}", email.inline_images);
    assert_eq!(email.inline_images.len(), 1);
    assert!(!email.html.contains("data:image"), "{}", email.html);
    assert!(std::fs::read(folder.path().join("600x96"))? == large);
    Ok(())
}
