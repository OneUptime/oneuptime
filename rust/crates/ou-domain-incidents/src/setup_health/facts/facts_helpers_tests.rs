use super::*;

#[test]
fn setup_health_facts_email_type_columns_and_descriptions_cover_all_providers() {
    ou_testkit::trace_everything();
    for provider in [
        "Sendgrid",
        "Amazon SES",
        "Mailgun",
        "Postmark",
        "Resend",
        "Custom SMTP",
        "",
    ] {
        let cols = email_type_columns(provider);
        assert!(!cols.is_empty(), "provider={provider}");
        let mut map = HashMap::new();
        map.insert("emailServerType", Some(provider.to_string()));
        for (k, def) in cols {
            map.insert(
                *k,
                if def.is_empty() {
                    Some("val".to_string())
                } else {
                    None
                },
            );
        }
        let desc = describe_email_settings(Some(&map));
        assert!(!desc.is_empty());
    }
    assert!(!describe_email_settings(None).is_empty());
}
