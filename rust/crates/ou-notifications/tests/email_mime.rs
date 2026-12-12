//! The RFC 5322 MIME messages the SMTP and Amazon SES transports send.

mod email_support;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use email_support::{message, TestResult};
use ou_notifications::email::{build_mime_message, EmailFileAttachment};

#[test]
fn a_custom_header_without_a_name_is_left_out() {
    let mut email = message("<p>Hi</p>");
    email
        .headers
        .insert(" \r\n ".to_owned(), "orphan".to_owned());
    email.headers.insert("X-Kept".to_owned(), "1".to_owned());
    let mime = build_mime_message(&email);
    assert!(mime.contains("\r\nX-Kept: 1\r\n"));
    assert!(!mime.contains("orphan"));
}

#[test]
fn a_long_attachment_is_wrapped_in_76_character_lines_without_losing_any() {
    let bytes: Vec<u8> = (0..=255u8).cycle().take(1_000).collect();
    let encoded = STANDARD.encode(&bytes);
    let mut email = message("<p>Report attached</p>");
    email.attachments.push(EmailFileAttachment {
        file_name: "report.bin".to_owned(),
        mime_type: "application/octet-stream".to_owned(),
        base64: encoded.clone(),
    });
    let mime = build_mime_message(&email);
    let (_, part) = mime
        .split_once("filename=\"report.bin\"\r\n\r\n")
        .unwrap_or_default();
    let lines: Vec<&str> = part
        .split("\r\n")
        .take_while(|l| !l.starts_with("--"))
        .collect();
    assert!(lines.iter().all(|l| l.len() <= 76));
    assert_eq!(lines.concat(), encoded);
    assert_eq!(lines.first().map(|l| l.len()), Some(76));
}

/// The header `name` of `mime` as written, folded lines and all, without its
/// final CRLF.
fn header<'m>(mime: &'m str, name: &str) -> Option<&'m str> {
    let start = if mime.starts_with(&format!("{name}:")) {
        0
    } else {
        mime.find(&format!("\r\n{name}:"))? + 2
    };
    let rest = &mime[start..];
    let mut end = 0;
    for line in rest.split("\r\n") {
        if end > 0 && !line.starts_with([' ', '\t']) {
            break;
        }
        end += line.len() + 2;
    }
    Some(&rest[..end - 2])
}

// Each expectation below is what nodemailer 10 (Node's MailService) writes for
// the same header: MimeNode.buildHeaders().

#[test]
fn plain_ascii_text_goes_as_it_is() {
    let mut email = message("<p>Hi</p>");
    email.subject = "Monitor api is down (prod)".to_owned();
    email
        .headers
        .insert("X-Team".to_owned(), "SRE core".to_owned());
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: Monitor api is down (prod)")
    );
    assert_eq!(header(&mime, "X-Team"), Some("X-Team: SRE core"));
    // A tab is folding whitespace, not a control character to hide.
    email.subject = "Tab\there".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(header(&mime, "Subject"), Some("Subject: Tab\there"));
}

#[test]
fn ascii_text_with_a_quote_goes_as_encoded_words() {
    let mut email = message("<p>Hi</p>");
    email.subject = "Monitor \"api\" is down".to_owned();
    email
        .headers
        .insert("X-Team".to_owned(), "SRE \"core\"".to_owned());
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: =?UTF-8?Q?Monitor_=22api=22_is_down?=")
    );
    assert_eq!(
        header(&mime, "X-Team"),
        Some("X-Team: =?UTF-8?Q?SRE_=22core=22?=")
    );
}

#[test]
fn ascii_text_with_a_control_character_goes_as_encoded_words() {
    let mut email = message("<p>Hi</p>");
    email.subject = "Ping\u{7} failed".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: =?UTF-8?Q?Ping=07_failed?=")
    );
    email.subject = "DEL\u{7f}here".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: =?UTF-8?Q?DEL=7Fhere?=")
    );
}

#[test]
fn a_long_header_line_is_folded_before_its_last_blank_within_76_characters() {
    let mut email = message("<p>Hi</p>");
    email.subject =
        "Monitor api is down: https://status.example.com/incidents/42 (prod, eu-west-1) since 10:42 UTC"
            .to_owned();
    email.to =
        "a-very-long-recipient-mailbox-name-for-the-on-call-rotation@status.example-company.com"
            .to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: Monitor api is down: https://status.example.com/incidents/42\r\n (prod, eu-west-1) since 10:42 UTC")
    );
    // With no other blank, the line breaks after the name, and a word
    // longer than the line is kept whole.
    assert_eq!(
        header(&mime, "To"),
        Some("To:\r\n a-very-long-recipient-mailbox-name-for-the-on-call-rotation@status.example-company.com")
    );
    email.subject = format!("Short {}", "y".repeat(85));
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject").map(str::to_owned),
        Some(format!("Subject: Short\r\n {}", "y".repeat(85)))
    );
}

#[test]
fn a_subject_mostly_in_latin_letters_goes_as_q_encoded_words() {
    let mut email = message("<p>Hi</p>");
    email.subject = "Grüße aus Köln".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: =?UTF-8?Q?Gr=C3=BC=C3=9Fe_aus_K=C3=B6ln?=")
    );
}

#[test]
fn q_encoded_words_keep_only_what_a_phrase_may_hold() {
    let mut email = message("<p>Hi</p>");
    email.subject = "Prix: 5 € = \"cinq\" (1/2_x)?".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some(
            "Subject: =?UTF-8?Q?Prix=3A_5_=E2=82=AC_=3D_=22cinq=22_=281/?=\r\n =?UTF-8?Q?2=5Fx=29=3F?="
        )
    );
}

#[test]
fn a_subject_mostly_outside_latin_letters_goes_as_b_encoded_words() {
    let mut email = message("<p>Hi</p>");
    email.subject = "障害が発生しました".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: =?UTF-8?B?6Zqc5a6z44GM55m655Sf44GX44G+44GX44Gf?=")
    );
    // As many Latin letters as other characters is not more: B.
    email.subject = "ab€€".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some("Subject: =?UTF-8?B?YWLigqzigqw=?=")
    );
}

#[test]
fn a_long_subject_goes_as_words_of_whole_characters_on_folded_lines() {
    let mut email = message("<p>Hi</p>");
    email.subject = "Incident #42 – Datenbank auf db-1.example.com nicht erreichbar: Verbindungsabbrüche seit 10:42 Uhr".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some(
            "Subject: =?UTF-8?Q?Incident_=2342_=E2=80=93_Datenbank_auf_d?=\r\n =?UTF-8?Q?b-1=2Eexample=2Ecom_nicht_erreichbar=3A_?=\r\n =?UTF-8?Q?Verbindungsabbr=C3=BCche_seit_10=3A42_Uh?= =?UTF-8?Q?r?="
        )
    );

    email.subject =
        "監視対象のサーバーで重大な障害が発生しました。至急確認してください。".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some(
            "Subject: =?UTF-8?B?55uj6KaW5a++6LGh44Gu44K144O844OQ44O844Gn?=\r\n =?UTF-8?B?6YeN5aSn44Gq6Zqc5a6z44GM55m655Sf44GX44G+?=\r\n =?UTF-8?B?44GX44Gf44CC6Iez5oCl56K66KqN44GX44Gm44GP?=\r\n =?UTF-8?B?44Gg44GV44GE44CC?="
        )
    );
}

#[test]
fn an_emoji_is_never_split_between_encoded_words() {
    let mut email = message("<p>Hi</p>");
    email.subject =
        "🚨 Kritisch: 🔥🔥🔥 Datenbank-Cluster db-eu-west-1 ist ausgefallen 🔥🔥🔥 seit 10:42 UTC"
            .to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some(
            "Subject: =?UTF-8?Q?=F0=9F=9A=A8_Kritisch=3A_=F0=9F=94=A5?=\r\n =?UTF-8?Q?=F0=9F=94=A5=F0=9F=94=A5_Datenbank-Clust?=\r\n =?UTF-8?Q?er_db-eu-west-1_ist_ausgefallen_?=\r\n =?UTF-8?Q?=F0=9F=94=A5=F0=9F=94=A5=F0=9F=94=A5_sei?=\r\n =?UTF-8?Q?t_10=3A42_UTC?="
        )
    );

    email.subject = "🔥🔥🔥🔥🔥🔥🔥🔥🔥🔥🔥 Alarm".to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "Subject"),
        Some(
            "Subject: =?UTF-8?B?8J+UpfCflKXwn5Sl8J+UpfCflKXwn5Sl8J+UpQ==?=\r\n =?UTF-8?B?8J+UpfCflKXwn5Sl8J+UpSBBbGFybQ==?="
        )
    );
}

#[test]
fn an_ascii_sender_name_is_bare_or_quoted_as_nodemailer_writes_it() {
    let cases = [
        ("Alerts", "From: Alerts <alerts@oneuptime.local>"),
        (
            "OneUptime Alerts",
            "From: OneUptime Alerts <alerts@oneuptime.local>",
        ),
        (
            "Alerts_Team 2",
            "From: Alerts_Team 2 <alerts@oneuptime.local>",
        ),
        (
            "Acme, Inc.",
            "From: \"Acme, Inc.\" <alerts@oneuptime.local>",
        ),
        ("O'Brien", "From: \"O'Brien\" <alerts@oneuptime.local>"),
        ("a_b-c.d", "From: \"a_b-c.d\" <alerts@oneuptime.local>"),
        (
            "Alice \"Dev\"",
            "From: \"Alice \\\"Dev\\\"\" <alerts@oneuptime.local>",
        ),
        (
            "back\\slash",
            "From: \"back\\\\slash\" <alerts@oneuptime.local>",
        ),
        // A control character cannot be quoted: encoded words.
        (
            "Alerts\tTeam",
            "From: =?UTF-8?Q?Alerts=09Team?= <alerts@oneuptime.local>",
        ),
    ];
    let mut email = message("<p>Hi</p>");
    for (name, expected) in cases {
        email.from_name = Some(name.to_owned());
        let mime = build_mime_message(&email);
        assert_eq!(header(&mime, "From"), Some(expected), "{name:?}");
    }
    email.from_name = None;
    let mime = build_mime_message(&email);
    assert_eq!(header(&mime, "From"), Some("From: alerts@oneuptime.local"));
}

#[test]
fn a_sender_name_outside_ascii_goes_as_encoded_words_outside_quotes() {
    let mut email = message("<p>Hi</p>");
    email.from_name = Some("Jörg Müller".to_owned());
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "From"),
        Some("From: =?UTF-8?Q?J=C3=B6rg_M=C3=BCller?= <alerts@oneuptime.local>")
    );

    email.from_name = Some("株式会社ワンアップタイム 通知".to_owned());
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "From"),
        Some(
            "From: =?UTF-8?B?5qCq5byP5Lya56S+44Ov44Oz44Ki44OD44OX44K/?=\r\n =?UTF-8?B?44Kk44OgIOmAmuefpQ==?= <alerts@oneuptime.local>"
        )
    );

    email.from_name = Some(
        "Zoë Ödegaard-Ångström, Leitung Bereitschaftsdienst und Störungsmanagement".to_owned(),
    );
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "From"),
        Some(
            "From: =?UTF-8?Q?Zo=C3=AB_=C3=96degaard-=C3=85ngstr=C3=B6?=\r\n =?UTF-8?Q?m=2C_Leitung_Bereitschaftsdienst_und_St?=\r\n =?UTF-8?Q?=C3=B6rungsmanagement?= <alerts@oneuptime.local>"
        )
    );
}

#[test]
fn a_long_sender_address_after_an_encoded_name_is_folded_but_kept_whole() {
    let mut email = message("<p>Hi</p>");
    email.from_name = Some("Jörg".to_owned());
    email.from_email =
        "a-very-long-mailbox-name-for-alerts-and-notifications@status.example-company.com"
            .to_owned();
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "From"),
        Some(
            "From: =?UTF-8?Q?J=C3=B6rg?=\r\n <a-very-long-mailbox-name-for-alerts-and-notifications@status.example-company.com>"
        )
    );
}

#[test]
fn a_custom_header_outside_ascii_goes_as_encoded_words() {
    let mut email = message("<p>Hi</p>");
    email
        .headers
        .insert("X-Team".to_owned(), "Équipe d'astreinte".to_owned());
    let mime = build_mime_message(&email);
    assert_eq!(
        header(&mime, "X-Team"),
        Some("X-Team: =?UTF-8?Q?=C3=89quipe_d=27astreinte?=")
    );
}

#[test]
fn every_header_of_a_message_in_any_script_is_ascii_within_76_characters() -> TestResult {
    let mut email = message("<p>Hi</p>");
    email.from_name = Some("Ünïcödé Ålerts ✉".to_owned());
    email.subject = "Сервер недоступен — проверьте подключение к базе данных немедленно".to_owned();
    email
        .headers
        .insert("X-Note".to_owned(), "注意: 自動送信メールです".to_owned());
    let mime = build_mime_message(&email);
    let (head, _) = mime
        .split_once("Content-Type: multipart/alternative")
        .ok_or("headers, then the body")?;
    assert!(head.is_ascii(), "{head}");
    assert!(head.split("\r\n").all(|l| l.len() <= 76), "{head}");
    Ok(())
}
