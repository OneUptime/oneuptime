//! Sending an email again without its inline images when a provider refused them
//! (Node's `MailService.sendEvenWithoutImages`), and the refusal matchers it trusts.

mod email_support;

use email_support::TINY_PNG_B64;
use email_support::{html_with_image, message, TestResult};
use ou_markdown::{EmailLogo, EMAIL_TRUNCATED_TEXT_NOTE_HTML, MAX_EMAIL_BYTES};
use ou_notifications::email::{
    send_even_without_images, send_even_without_images_linking, EmailError, EmailMessage,
    InlineImageRefusal, MailTransport,
};
use parking_lot::Mutex;
use std::collections::VecDeque;

/// A transport that records what it was given and answers from a script
/// (then `Ok(Some("sent"))` once the script runs out).
#[derive(Debug, Default)]
struct ScriptedTransport {
    answers: Mutex<VecDeque<EmailError>>,
    sent: Mutex<Vec<EmailMessage>>,
}

impl ScriptedTransport {
    fn failing_with(errors: Vec<EmailError>) -> Self {
        Self {
            answers: Mutex::new(errors.into()),
            sent: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl MailTransport for ScriptedTransport {
    fn provider_name(&self) -> &'static str {
        "Scripted"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(message.clone());
        match self.answers.lock().pop_front() {
            Some(err) => Err(err),
            None => Ok(Some("sent".to_owned())),
        }
    }
}

fn image_refusal() -> EmailError {
    EmailError::Provider {
        provider: "Scripted".to_owned(),
        status_code: Some(413),
        message: "Request entity too large".to_owned(),
        is_retryable: false,
        retry_after_secs: None,
        refused_inline_images: true,
    }
}

#[tokio::test]
async fn an_email_with_its_own_text_is_sent_with_that_text() -> TestResult {
    let transport = ScriptedTransport::default();
    let result = send_even_without_images(&transport, &message("<p>Hello</p>"), &[]).await?;
    assert_eq!(result.message_id.as_deref(), Some("sent"));
    assert!(!result.sent_without_images);
    let sent = transport.sent.lock();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].text.as_deref(), Some("Hi"));
    Ok(())
}

#[tokio::test]
async fn a_transport_failure_is_returned_without_sending_again() -> TestResult {
    let transport =
        ScriptedTransport::failing_with(vec![EmailError::Transport("connection reset".to_owned())]);
    let err = send_even_without_images(&transport, &message(&html_with_image()), &[]).await;
    assert!(matches!(err, Err(EmailError::Transport(ref m)) if m == "connection reset"));
    assert_eq!(transport.sent.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_refusal_of_an_email_without_images_is_not_sent_again() -> TestResult {
    // Leaving out images an email never had cannot change the answer, so Node
    // reports the refusal instead of sending the same email twice.
    let transport = ScriptedTransport::failing_with(vec![image_refusal()]);
    let err = send_even_without_images(&transport, &message("<p>No images</p>"), &[]).await;
    assert!(
        matches!(err, Err(ref e) if e.refused_inline_images()),
        "{err:?}"
    );
    assert_eq!(transport.sent.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_refusal_of_an_email_with_images_sends_it_once_without_them() -> TestResult {
    let transport = ScriptedTransport::failing_with(vec![image_refusal()]);
    let result = send_even_without_images(&transport, &message(&html_with_image()), &[]).await?;
    assert!(result.sent_without_images);
    let warning = result
        .warning
        .ok_or("a warning says why the images are missing")?;
    assert!(warning.starts_with("Sent without inline images because Scripted refused them:"));
    let sent = transport.sent.lock();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].inline_images.len(), 1);
    assert!(sent[1].inline_images.is_empty());
    assert!(!sent[1].html.contains("data:image"));
    assert!(!sent[1].html.contains("cid:"));
    Ok(())
}

/// HTML of more than `MAX_EMAIL_BYTES` of text under OneUptime's logo, which
/// goes with the email however long it is, and with a screenshot.
fn too_long_html_with_image() -> String {
    format!(
        "<header><img src=\"{}\" alt=\"OneUptime\"></header><p>{}</p><img src=\"data:image/png;base64,{TINY_PNG_B64}\" alt=\"Latency\">",
        EmailLogo::data_url(),
        "word ".repeat(MAX_EMAIL_BYTES / 4)
    )
}

const RECORD_LINK: &str = "https://oneuptime.test/dashboard/incidents/42";

// Node's `renderWithoutImages`: the email without its images is held to
// MAX_EMAIL_BYTES as any email is, its note linking to the record.
#[tokio::test]
async fn the_email_without_images_is_cut_to_fit_with_a_linked_note() -> TestResult {
    let transport = ScriptedTransport::failing_with(vec![image_refusal()]);
    let email = message(&too_long_html_with_image());
    let result =
        send_even_without_images_linking(&transport, &email, &[], Some(RECORD_LINK)).await?;
    assert!(result.sent_without_images);
    let sent = transport.sent.lock();
    assert_eq!(sent.len(), 2);
    // The logo went with the email the provider refused.
    assert_eq!(sent[0].inline_images.len(), 1);
    let words = "see OneUptime for the full text";
    let link = format!("<a href=\"{RECORD_LINK}\" style=\"color:#64748b;\">{words}</a>");
    for sent in sent.iter() {
        assert!(!sent.html.contains(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
        assert!(sent.html.contains(&link));
        // Cut to fit before the note's words became a link, as Node cuts it.
        let cut = sent.html.replace(&link, words);
        assert!(cut.len() <= MAX_EMAIL_BYTES, "{}", cut.len());
    }
    assert!(!sent[1].html.contains("data:image"));
    assert!(sent[1].inline_images.is_empty());
    // The text goes with the HTML it was sent with.
    assert_ne!(sent[1].text, sent[0].text);
    Ok(())
}

#[tokio::test]
async fn a_cut_email_without_a_record_link_keeps_its_plain_note() -> TestResult {
    let transport = ScriptedTransport::failing_with(vec![image_refusal()]);
    let email = message(&too_long_html_with_image());
    let result = send_even_without_images(&transport, &email, &[]).await?;
    assert!(result.sent_without_images);
    let sent = transport.sent.lock();
    assert!(sent[1].html.len() <= MAX_EMAIL_BYTES);
    assert!(sent[1].html.contains(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
    Ok(())
}

#[tokio::test]
async fn a_failure_of_the_email_without_images_is_returned() -> TestResult {
    let transport = ScriptedTransport::failing_with(vec![
        image_refusal(),
        EmailError::Transport("still down".to_owned()),
    ]);
    let err = send_even_without_images(&transport, &message(&html_with_image()), &[]).await;
    assert!(matches!(err, Err(EmailError::Transport(ref m)) if m == "still down"));
    assert_eq!(transport.sent.lock().len(), 2);
    Ok(())
}

#[test]
fn amazon_ses_refusals_name_the_size_or_the_attachment() {
    assert!(InlineImageRefusal::is_amazon_ses_refusal(413, "", ""));
    assert!(InlineImageRefusal::is_amazon_ses_refusal(
        400,
        "RequestEntityTooLargeException",
        ""
    ));
    assert!(InlineImageRefusal::is_amazon_ses_refusal(
        400,
        "MessageRejected",
        "Message length exceeds 10MB"
    ));
    assert!(!InlineImageRefusal::is_amazon_ses_refusal(
        400,
        "MessageRejected",
        "Email address is not verified"
    ));
    assert!(!InlineImageRefusal::is_amazon_ses_refusal(
        403,
        "AccessDeniedException",
        "attachment"
    ));
}

#[test]
fn smtp_refusals_follow_the_enhanced_status_code() {
    // 5.2.3 (message too big), 5.3.4 (too big for the system), 5.6.x (media).
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(552),
        "552 5.2.3 Message too big"
    ));
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(554),
        "554 5.3.4 Too big"
    ));
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(554),
        "554 5.6.0 Bad content"
    ));
    // A full mailbox is no refusal of images, even with code 552.
    assert!(!InlineImageRefusal::is_smtp_refusal(
        Some(552),
        "552 5.2.2 Mailbox full"
    ));
    assert!(!InlineImageRefusal::is_smtp_refusal(
        Some(452),
        "452 4.2.3 Try later"
    ));
}

#[test]
fn an_smtp_reply_without_a_well_formed_enhanced_status_is_judged_by_its_code() {
    // Too short to carry an enhanced status.
    assert!(InlineImageRefusal::is_smtp_refusal(Some(552), "552"));
    // Four parts, an over-long class, or a class other than 2, 4 or 5 is no
    // enhanced status, so the reply code alone decides.
    for reply in [
        "552 5.2.3.4 Too big",
        "552 55.2.3 Too big",
        "552 3.2.3 Too big",
        "552 x.2.3 Too big",
    ] {
        assert!(
            InlineImageRefusal::is_smtp_refusal(Some(552), reply),
            "{reply}"
        );
        assert!(
            !InlineImageRefusal::is_smtp_refusal(Some(550), reply),
            "{reply}"
        );
    }
}
