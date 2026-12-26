use super::email_server::*;
use super::*;
use ou_auth::set_up_problems::set_up_problem_words;
use ou_config::EnvSource;
use ou_db_pg::PgRow;
use serde_json::json;

fn base_row() -> PgRow {
    let mut r = PgRow::new();
    r.insert("_id".to_owned(), json!("smtp-1"));
    r.insert("fromEmail".to_owned(), json!("noreply@example.com"));
    r.insert("fromName".to_owned(), json!("Acme"));
    r
}

#[test]
fn project_smtp_config_to_email_server_validates_every_missing_and_invalid_field() {
    // Missing id, fromEmail, fromName
    assert!(project_smtp_config_to_email_server(&PgRow::new())
        .is_err_and(|e| e.0.contains("id is not set")));
    let mut no_from = PgRow::new();
    no_from.insert("id".to_owned(), json!("smtp-alt-id"));
    assert!(
        project_smtp_config_to_email_server(&no_from).is_err_and(|e| e.0.contains("from email"))
    );
    no_from.insert("fromEmail".to_owned(), json!("a@example.com"));
    assert!(project_smtp_config_to_email_server(&no_from).is_err_and(|e| e.0.contains("from name")));

    // Amazon SES missing region & invalid region
    let mut ses = base_row();
    ses.insert(
        "transportType".to_owned(),
        json!(MailTransportType::AmazonSes.as_str()),
    );
    ses.insert("amazonSesAccessKeyId".to_owned(), json!("AKIA123"));
    ses.insert("amazonSesSecretAccessKey".to_owned(), json!("SEC123"));
    assert!(project_smtp_config_to_email_server(&ses)
        .is_err_and(|e| e.0.contains("Amazon SES Region is not set")));
    ses.insert("amazonSesRegion".to_owned(), json!("not a valid region!!"));
    assert!(project_smtp_config_to_email_server(&ses)
        .is_err_and(|e| e.0.contains("is not an AWS Region")));

    // Mailgun missing domain & invalid domain
    let mut mg = base_row();
    mg.insert(
        "transportType".to_owned(),
        json!(MailTransportType::Mailgun.as_str()),
    );
    mg.insert("mailgunApiKey".to_owned(), json!("key-123"));
    assert!(project_smtp_config_to_email_server(&mg)
        .is_err_and(|e| e.0.contains("Mailgun Domain is not set")));
    mg.insert("mailgunDomain".to_owned(), json!("not a domain!!"));
    assert!(
        project_smtp_config_to_email_server(&mg).is_err_and(|e| e.0.contains("is not a domain"))
    );

    // SendGrid missing API key
    let mut sg = base_row();
    sg.insert(
        "transportType".to_owned(),
        json!(MailTransportType::SendGrid.as_str()),
    );
    assert!(project_smtp_config_to_email_server(&sg).is_err_and(|e| e.0.contains("is not set")));

    // SMTP missing host, port, username, password
    let mut smtp = base_row();
    smtp.insert(
        "transportType".to_owned(),
        json!(MailTransportType::Smtp.as_str()),
    );
    assert!(
        project_smtp_config_to_email_server(&smtp).is_err_and(|e| e.0.contains("host is not set"))
    );
    smtp.insert("hostname".to_owned(), json!("smtp.example.com"));
    assert!(
        project_smtp_config_to_email_server(&smtp).is_err_and(|e| e.0.contains("port is not set"))
    );
    smtp.insert("port".to_owned(), json!("587"));
    smtp.insert("secure".to_owned(), json!("true"));
    smtp.insert(
        "authType".to_owned(),
        json!(SMTP_AUTH_USERNAME_AND_PASSWORD),
    );
    assert!(project_smtp_config_to_email_server(&smtp)
        .is_err_and(|e| e.0.contains("username is not set")));
    smtp.insert("username".to_owned(), json!(12345));
    assert!(project_smtp_config_to_email_server(&smtp)
        .is_err_and(|e| e.0.contains("password is not set")));

    // SMTP OAuth missing username, clientId, clientSecret, tokenUrl, scope
    let mut oauth = base_row();
    oauth.insert(
        "transportType".to_owned(),
        json!(MailTransportType::Smtp.as_str()),
    );
    oauth.insert("hostname".to_owned(), json!("smtp.example.com"));
    oauth.insert("port".to_owned(), json!(587));
    oauth.insert("authType".to_owned(), json!(SMTP_AUTH_OAUTH));
    assert!(project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("for OAuth")));
    oauth.insert("username".to_owned(), json!("bot@example.com"));
    assert!(project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Client ID")));
    oauth.insert("clientId".to_owned(), json!("cid"));
    assert!(
        project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Client Secret"))
    );
    oauth.insert("clientSecret".to_owned(), json!("csec"));
    assert!(project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Token URL")));
    oauth.insert("tokenUrl".to_owned(), json!("https://idp.test/token"));
    assert!(project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Scope")));
}

/// Of the environment's variables, what is wrong is said by their names; of what is saved, as the
/// Emails page names it.
#[test]
fn what_the_servers_email_lacks_is_said_where_it_is_set() {
    let set_by = |pairs: &[(&str, &str)]| EnvSource::from_pairs(pairs.iter().copied());
    let nothing_set = set_by(&[]);
    let saved = ServerEmailConfig {
        email_server_type: Some("Sendgrid".to_owned()),
        ..ServerEmailConfig::default()
    };
    assert_eq!(
        email_set_up_problem(None, &nothing_set).as_deref(),
        Some("Nothing is set up under Settings > Emails yet.")
    );
    assert_eq!(
        email_set_up_problem(Some(&saved), &nothing_set).as_deref(),
        Some("SendGrid: the API Key is not set under Settings > Emails.")
    );

    let by_variables = [
        ("GLOBAL_EMAIL_SERVER_TYPE", "resend"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com"),
    ];
    let problem = email_set_up_problem(Some(&saved), &set_by(&by_variables));
    assert_eq!(
        problem.as_deref(),
        Some(
            "The email settings set by environment variables cannot send: \
             GLOBAL_EMAIL_RESEND_API_KEY is not set: Resend sends nothing without it."
        )
    );
    assert_eq!(
        problem.and_then(|problem| set_up_problem_words(&problem)),
        None
    );

    let with_its_key = [
        by_variables[0],
        by_variables[1],
        ("GLOBAL_EMAIL_RESEND_API_KEY", "re_1"),
    ];
    assert_eq!(
        email_set_up_problem(Some(&saved), &set_by(&with_its_key)),
        None
    );
}
