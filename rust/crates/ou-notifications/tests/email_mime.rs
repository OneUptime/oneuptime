//! The RFC 5322 MIME messages the SMTP and Amazon SES transports send.

mod email_support;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use email_support::{message, TestResult, TINY_PNG_B64};
use ou_markdown::email::EmailInlineImage;
use ou_notifications::email::{build_mime_message, EmailFileAttachment};
use ou_notifications::email_mime::{compose_mime, MimeIds, MimeMail};

// Node's MailService sends no custom headers. nodemailer would write a nameless
// one as a broken `: orphan` line; it is left out instead, and the named ones come
// first, ahead of From, as nodemailer writes them.
#[test]
fn a_custom_header_without_a_name_is_left_out() {
    let mut email = message("<p>Hi</p>");
    email
        .headers
        .insert(" \r\n ".to_owned(), "orphan".to_owned());
    email.headers.insert("X-Kept".to_owned(), "1".to_owned());
    let mime = build_mime_message(&email);
    assert!(mime.starts_with("X-Kept: 1\r\nFrom: "));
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
        .split_once("filename=report.bin\r\n\r\n")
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
    // nodemailer given the name and the address apart, as Node's Mailgun path
    // gives them (MimeMessage.ts). Its SMTP path gives one "name <address>"
    // string, which nodemailer parses again: the same for every name here but
    // the one with quotes, which it drops.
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

/// The `Content-Type` and `Content-Disposition` of the attachment named `name`
/// (sent as `application/pdf`), as written.
fn attachment_headers(name: &str) -> Result<(String, String), Box<dyn std::error::Error>> {
    let mut email = message("<p>Report attached</p>");
    email.attachments.push(EmailFileAttachment {
        file_name: name.to_owned(),
        mime_type: "application/pdf".to_owned(),
        base64: STANDARD.encode("hello"),
    });
    let mime = build_mime_message(&email);
    let start = mime
        .find("Content-Type: application/pdf")
        .ok_or("the attachment's part")?;
    let (part, _) = mime[start..].split_once("\r\n\r\n").ok_or("its headers")?;
    let content_type = header(part, "Content-Type").ok_or("its Content-Type")?;
    let disposition = header(part, "Content-Disposition").ok_or("its Content-Disposition")?;
    Ok((content_type.to_owned(), disposition.to_owned()))
}

// What nodemailer's MailComposer writes for an attachment of each name.

#[test]
fn a_plain_file_name_goes_as_it_is() -> TestResult {
    assert_eq!(
        attachment_headers("report.pdf")?,
        (
            "Content-Type: application/pdf; name=report.pdf".to_owned(),
            "Content-Disposition: attachment; filename=report.pdf".to_owned()
        )
    );
    Ok(())
}

#[test]
fn a_file_name_with_a_blank_or_a_special_goes_quoted() -> TestResult {
    for name in ["my report (final).pdf", "x'y.pdf", "-dash.pdf"] {
        assert_eq!(
            attachment_headers(name)?,
            (
                format!("Content-Type: application/pdf; name=\"{name}\""),
                format!("Content-Disposition: attachment; filename=\"{name}\"")
            )
        );
    }
    Ok(())
}

#[test]
fn a_file_name_beyond_ascii_goes_as_encoded_words_and_rfc_2231_sections() -> TestResult {
    assert_eq!(
        attachment_headers("Bericht über Störungen.pdf")?,
        (
            "Content-Type: application/pdf;\r\n name=\"=?UTF-8?Q?Bericht_=C3=BCber_St=C3=B6rungen=2Epdf?=\"".to_owned(),
            "Content-Disposition: attachment;\r\n filename*0*=utf-8''Bericht%20%C3%BCber%20St%C3%B6rungen.pdf".to_owned()
        )
    );
    assert_eq!(
        attachment_headers("障害レポート.pdf")?,
        (
            "Content-Type: application/pdf;\r\n name=\"=?UTF-8?B?6Zqc5a6z44Os44Od44O844OILnBkZg==?=\"".to_owned(),
            "Content-Disposition: attachment;\r\n filename*0*=utf-8''%E9%9A%9C%E5%AE%B3%E3%83%AC%E3%83%9D;\r\n filename*1*=%E3%83%BC%E3%83%88.pdf".to_owned()
        )
    );
    Ok(())
}

#[test]
fn a_plain_run_in_a_long_file_name_is_written_again_encoded_when_it_has_room() -> TestResult {
    // A section that begins on a character needing no encoding stays plain
    // until one that does; with room for it, the section starts over encoded.
    assert_eq!(
        attachment_headers("Monatsbericht für den Zeitraum Januar bis Dezember 2026 – endgültige Fassung.pdf")?,
        (
            "Content-Type: application/pdf;\r\n name=\"=?UTF-8?Q?Monatsbericht_f=C3=BCr_den_Zeitraum_Janu?=\r\n =?UTF-8?Q?ar_bis_Dezember_2026_=E2=80=93_endg?=\r\n =?UTF-8?Q?=C3=BCltige_Fassung=2Epdf?=\"".to_owned(),
            "Content-Disposition: attachment;\r\n filename*0*=utf-8''Monatsbericht%20f%C3%BCr%20den%20Zeitraum;\r\n filename*1*=%20Januar%20bis%20Dezember%202026%20%E2%80%93%20e;\r\n filename*2*=ndg%C3%BCltige%20Fassung.pdf".to_owned()
        )
    );
    // A last section with nothing to encode stays plain.
    let name = format!("{} ä.txt", "a".repeat(82));
    assert_eq!(
        attachment_headers(&name)?,
        (
            format!("Content-Type: application/pdf;\r\n name=\"=?UTF-8?Q?{a40}?=\r\n =?UTF-8?Q?{a40}?=\r\n =?UTF-8?Q?aa_=C3=A4=2Etxt?=\"", a40 = "a".repeat(40)),
            format!("Content-Disposition: attachment;\r\n filename*0*=utf-8''{};\r\n filename*1*={}%20%C3%A4;\r\n filename*2=.txt", "a".repeat(42), "a".repeat(40))
        )
    );
    Ok(())
}

#[test]
fn a_plain_run_without_room_for_an_encoded_character_ends_its_section() -> TestResult {
    assert_eq!(
        attachment_headers("monthly-availability-and-incident-report-for-every-monitor-in-the-eu-west-and-central-für-2026.pdf")?,
        (
            "Content-Type: application/pdf;\r\n name=\"=?UTF-8?Q?monthly-availability-and-incident-report?=\r\n =?UTF-8?Q?-for-every-monitor-in-the-eu-west-and-ce?=\r\n =?UTF-8?Q?ntral-f=C3=BCr-2026=2Epdf?=\"".to_owned(),
            "Content-Disposition: attachment;\r\n filename*0*=utf-8''monthly-availability-and-incident-report-f;\r\n filename*1=or-every-monitor-in-the-eu-west-and-central-f;\r\n filename*2*=%C3%BCr-2026.pdf".to_owned()
        )
    );
    Ok(())
}

#[test]
fn a_long_plain_file_name_is_split_into_plain_sections() -> TestResult {
    assert_eq!(
        attachment_headers("a-very-long-file-name-for-the-monthly-incident-and-uptime-report-of-2026.pdf")?,
        (
            "Content-Type: application/pdf;\r\n name=a-very-long-file-name-for-the-monthly-incident-and-uptime-report-of-2026.pdf".to_owned(),
            "Content-Disposition: attachment;\r\n filename*0=a-very-long-file-name-for-the-monthly-incident-and;\r\n filename*1=\"-uptime-report-of-2026.pdf\"".to_owned()
        )
    );
    // An apostrophe inside a section needs no quotes.
    assert_eq!(
        attachment_headers("it's-a-very-long-file-name-for-the-monthly-incident-and-uptime-report-'.pdf")?,
        (
            "Content-Type: application/pdf;\r\n name=\"it's-a-very-long-file-name-for-the-monthly-incident-and-uptime-report-'.pdf\"".to_owned(),
            "Content-Disposition: attachment;\r\n filename*0=it's-a-very-long-file-name-for-the-monthly-inciden;\r\n filename*1=t-and-uptime-report-'.pdf".to_owned()
        )
    );
    Ok(())
}

#[test]
fn an_ascii_file_name_a_receiver_could_misread_is_encoded() -> TestResult {
    let cases = [
        (
            "tab\there.pdf",
            "Content-Type: application/pdf; name=\"=?UTF-8?Q?tab=09here=2Epdf?=\"",
            "Content-Disposition: attachment; filename*0*=utf-8''tab%09here.pdf",
        ),
        (
            "say \"hi\".pdf",
            "Content-Type: application/pdf; name=\"=?UTF-8?Q?say_=22hi=22=2Epdf?=\"",
            "Content-Disposition: attachment; filename*0*=utf-8''say%20%22hi%22.pdf",
        ),
        // Plain text that looks like an encoded word would be decoded as one.
        (
            "a=?b.pdf",
            "Content-Type: application/pdf; name=\"a=?b.pdf\"",
            "Content-Disposition: attachment; filename*0*=utf-8''a%3D%3Fb.pdf",
        ),
    ];
    for (name, content_type, disposition) in cases {
        assert_eq!(
            attachment_headers(name)?,
            (content_type.to_owned(), disposition.to_owned())
        );
    }
    Ok(())
}

// nodemailer names a part that has no file name after its place and type.
#[test]
fn a_part_without_a_file_name_is_named_as_nodemailer_names_it() -> TestResult {
    assert_eq!(
        attachment_headers("")?,
        (
            "Content-Type: application/pdf; name=attachment-1.pdf".to_owned(),
            "Content-Disposition: attachment; filename=attachment-1.pdf".to_owned()
        )
    );
    Ok(())
}

#[test]
fn a_file_name_keeps_its_blanks_and_line_breaks_encoded() -> TestResult {
    let cases = [
        // A line break goes encoded, never into the header as it is.
        (
            "line\r\nbreak.pdf",
            "Content-Type: application/pdf; name=\"=?UTF-8?Q?line=0D=0Abreak=2Epdf?=\"",
            "Content-Disposition: attachment; filename*0*=utf-8''line%0D%0Abreak.pdf",
        ),
        // Quoted-printable writes a space ending a line or the text as =20.
        (
            "a \r\nb.pdf",
            "Content-Type: application/pdf; name=\"=?UTF-8?Q?a=20=0D=0Ab=2Epdf?=\"",
            "Content-Disposition: attachment; filename*0*=utf-8''a%20%0D%0Ab.pdf",
        ),
        (
            "Bericht ü ",
            "Content-Type: application/pdf; name=\"=?UTF-8?Q?Bericht_=C3=BC=20?=\"",
            "Content-Disposition: attachment; filename*0*=utf-8''Bericht%20%C3%BC%20",
        ),
        (
            " lead.pdf",
            "Content-Type: application/pdf; name=\" lead.pdf\"",
            "Content-Disposition: attachment; filename=\" lead.pdf\"",
        ),
        (
            "trail.pdf ",
            "Content-Type: application/pdf; name=\"trail.pdf \"",
            "Content-Disposition: attachment; filename=\"trail.pdf \"",
        ),
        (
            "a\\b.pdf",
            "Content-Type: application/pdf; name=\"a\\\\b.pdf\"",
            "Content-Disposition: attachment; filename=\"a\\\\b.pdf\"",
        ),
    ];
    for (name, content_type, disposition) in cases {
        assert_eq!(
            attachment_headers(name)?,
            (content_type.to_owned(), disposition.to_owned()),
            "{name:?}"
        );
    }
    Ok(())
}

#[test]
fn an_inline_image_is_named_as_an_attachment_is() -> TestResult {
    let mut email = message("<p>Hi <img src=\"cid:pic@x\"></p>");
    email.inline_images.push(EmailInlineImage {
        content_id: "pic@x".to_owned(),
        file_name: "Bericht über Störungen.png".to_owned(),
        mime_type: "image/png".to_owned(),
        base64: TINY_PNG_B64.to_owned(),
        byte_length: 68,
    });
    let mime = build_mime_message(&email);
    let start = mime
        .find("Content-Type: image/png")
        .ok_or("the image's part")?;
    let (part, _) = mime[start..].split_once("\r\n\r\n").ok_or("its headers")?;
    assert_eq!(
        header(part, "Content-Type"),
        Some("Content-Type: image/png;\r\n name=\"=?UTF-8?Q?Bericht_=C3=BCber_St=C3=B6rungen=2Epng?=\"")
    );
    assert_eq!(header(part, "Content-ID"), Some("Content-ID: <pic@x>"));
    assert_eq!(
        header(part, "Content-Disposition"),
        Some("Content-Disposition: inline;\r\n filename*0*=utf-8''Bericht%20%C3%BCber%20St%C3%B6rungen.png")
    );
    Ok(())
}

// What nodemailer 10 writes for a recipient's domain beyond ASCII: its punycode
// (the WHATWG URL parser's, `ß` kept), or for an address that needs SMTPUTF8
// anyway, its U-labels. Run against MailComposer for these exact addresses.
#[test]
fn a_domain_beyond_ascii_goes_as_nodemailer_writes_it() {
    let cc = vec!["ops@Straße.test".to_owned()];
    let headers = std::collections::BTreeMap::new();
    for (to, to_header, envelope_to) in [
        (
            "jane@Bücher.TEST",
            "To: jane@xn--bcher-kva.test",
            "jane@xn--bcher-kva.test",
        ),
        (
            "jürgen@bücher.test",
            "To: jürgen@bücher.test",
            "jürgen@bücher.test",
        ),
        (
            "jane@xn--bcher-kva.test",
            "To: jane@xn--bcher-kva.test",
            "jane@xn--bcher-kva.test",
        ),
    ] {
        let composed = compose_mime(
            &MimeMail {
                from_name: "Alerts",
                from_address: "alerts@oneuptime.test",
                to,
                cc: &cc,
                reply_to: None,
                subject: "s",
                text: "Hi",
                html: "",
                inline_images: &[],
                attachments: &[],
                headers: &headers,
            },
            chrono::Utc::now(),
            &MimeIds::random(),
        );
        let (head, _) = composed.message.split_once("\r\n\r\n").unwrap_or_default();
        let lines: Vec<&str> = head
            .split("\r\n")
            .filter(|l| l.starts_with("To:") || l.starts_with("Cc:"))
            .collect();
        assert_eq!(lines, [to_header, "Cc: ops@xn--strae-oqa.test"], "{to}");
        assert_eq!(composed.envelope_from, "alerts@oneuptime.test");
        assert_eq!(
            composed.envelope_to,
            [envelope_to, "ops@xn--strae-oqa.test"],
            "{to}"
        );
    }
}
