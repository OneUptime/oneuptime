use super::*;

#[test]
fn email_provider_transports_redact_api_keys_in_debug() {
    let mg = MailgunTransport {
        domain: "mg.example.com".into(),
        api_key: "key-mailgun-secret".into(),
        region: MailgunRegion::Us,
        base_url: "https://api.mailgun.net".into(),
        api: HttpMailApi::default(),
    };
    let mg_dbg = format!("{mg:?}");
    assert!(mg_dbg.contains("[REDACTED]"));
    assert!(!mg_dbg.contains("key-mailgun-secret"));

    let rs = ResendTransport {
        api_key: "re_resend_secret".into(),
        base_url: "https://api.resend.com".into(),
        api: HttpMailApi::default(),
    };
    let rs_dbg = format!("{rs:?}");
    assert!(rs_dbg.contains("[REDACTED]"));
    assert!(!rs_dbg.contains("re_resend_secret"));

    let sg = SendGridTransport {
        api_key: "SG.sendgrid_secret".into(),
        base_url: "https://api.sendgrid.com".into(),
        is_project_config: true,
        api: HttpMailApi::default(),
    };
    let sg_dbg = format!("{sg:?}");
    assert!(sg_dbg.contains("[REDACTED]"));
    assert!(!sg_dbg.contains("SG.sendgrid_secret"));
}
