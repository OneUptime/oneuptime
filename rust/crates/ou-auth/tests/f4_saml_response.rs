//! SAML sign-in responses held to what `SSO.ts` (`SSOUtil.getSamlResponseFromXML`)
//! accepts and refuses.

use aws_lc_rs::signature::RsaKeyPair;
use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use ou_auth::saml::{
    verify_saml_response, SamlServiceProvider, SamlSigningKey, VerifiedSamlResponse,
    SAML2_ASSERTION_NS, SAML_BEARER_METHOD, SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS,
};
use ou_auth::xml_dsig::build_enveloped_rsa_sha256_signature_xml;
use ou_auth::{AuthError, HttpProtocol};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ISSUER: &str = "https://idp.example.com/saml";

struct Idp {
    kp: RsaKeyPair,
    cert_pem: String,
}

struct Setup {
    idp: Idp,
    sp: SamlServiceProvider,
    now: DateTime<Utc>,
}

fn setup() -> Result<Setup, Box<dyn std::error::Error>> {
    let key = SamlSigningKey::generate("idp.example.com")?;
    let kp = RsaKeyPair::from_pkcs8(&key.private_key_pkcs8_der)?;
    let sp = SamlServiceProvider::for_project_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        "p1",
        "s1",
    );
    let now = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("now")?;
    Ok(Setup {
        idp: Idp {
            kp,
            cert_pem: key.certificate_pem,
        },
        sp,
        now,
    })
}

fn time(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn status(code: &str) -> String {
    format!(r#"<samlp:Status><samlp:StatusCode Value="{code}"/></samlp:Status>"#)
}

/// The pieces of a SAML Response, each as XML, so a test changes only the one it is about.
struct Doc {
    response_attributes: String,
    before_status: String,
    status: String,
    assertion_attributes: String,
    subject: String,
    conditions: String,
    authn_statement: String,
    attribute_statement: String,
}

impl Doc {
    fn new(s: &Setup) -> Self {
        let reply = &s.sp.reply_url;
        let entity = &s.sp.entity_id;
        let now = time(s.now);
        let later = time(s.now + Duration::minutes(5));
        let earlier = time(s.now - Duration::seconds(30));
        Self {
            response_attributes: format!(r#" IssueInstant="{now}" Destination="{reply}""#),
            before_status: String::new(),
            status: status(SAML_STATUS_SUCCESS),
            assertion_attributes: format!(r#" IssueInstant="{now}""#),
            subject: format!(
                r#"<saml:Subject><saml:NameID>ada@example.com</saml:NameID><saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{reply}" NotOnOrAfter="{later}"/></saml:SubjectConfirmation></saml:Subject>"#
            ),
            conditions: format!(
                r#"<saml:Conditions NotBefore="{earlier}" NotOnOrAfter="{later}"><saml:AudienceRestriction><saml:Audience>{entity}</saml:Audience></saml:AudienceRestriction></saml:Conditions>"#
            ),
            authn_statement: format!(
                r#"<saml:AuthnStatement AuthnInstant="{now}" SessionIndex="_s1"/>"#
            ),
            attribute_statement: String::new(),
        }
    }

    /// The Response, its Assertion signed by the identity provider.
    fn build(&self, idp: &Idp) -> Result<String, Box<dyn std::error::Error>> {
        let assertion = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="_a1" Version="2.0"{}><saml:Issuer>{ISSUER}</saml:Issuer>{}{}{}{}</saml:Assertion>"#,
            self.assertion_attributes,
            self.subject,
            self.conditions,
            self.authn_statement,
            self.attribute_statement
        );
        let signature = build_enveloped_rsa_sha256_signature_xml(&assertion, "_a1", &idp.kp, None)?;
        let assertion =
            assertion.replacen("</saml:Issuer>", &format!("</saml:Issuer>{signature}"), 1);
        Ok(format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r1" Version="2.0"{}><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{ISSUER}</saml:Issuer>{}{}{assertion}</samlp:Response>"#,
            self.response_attributes, self.before_status, self.status
        ))
    }

    fn verify(
        &self,
        s: &Setup,
    ) -> Result<Result<VerifiedSamlResponse, AuthError>, Box<dyn std::error::Error>> {
        Ok(verify_saml_response(
            &self.build(&s.idp)?,
            &s.idp.cert_pem,
            &s.sp,
            s.now,
        ))
    }

    fn refusal(&self, s: &Setup) -> Result<String, Box<dyn std::error::Error>> {
        match self.verify(s)? {
            Ok(_) => Err("the response was accepted".into()),
            Err(err) => Ok(err.to_string()),
        }
    }
}

#[test]
fn the_default_response_is_accepted() -> TestResult {
    let s = setup()?;
    let verified = Doc::new(&s).verify(&s)??;
    assert_eq!(verified.email, "ada@example.com");
    assert_eq!(verified.issuer_url, ISSUER);
    Ok(())
}

/// SSOUtil.assertStatusIsSuccess: exactly one Status in the whole document,
/// directly under the Response, with exactly one StatusCode whose Value is
/// Success as sent. The status is not signed, so it is named in the refusal
/// only when it looks like a status code: anyone could otherwise put their
/// own words on the error page a victim's browser is sent to.
#[test]
fn a_failed_status_is_named_only_when_it_looks_like_a_status_code() -> TestResult {
    let s = setup()?;
    let mut doc = Doc::new(&s);

    doc.status = status("urn:oasis:names:tc:SAML:2.0:status:Responder");
    assert_eq!(
        doc.refusal(&s)?,
        "SAML Response was not successful. Status: urn:oasis:names:tc:SAML:2.0:status:Responder"
    );

    doc.status = status("Your account is locked. Call +1 555 0100 to unlock it");
    assert_eq!(doc.refusal(&s)?, "SAML Response was not successful");

    doc.status = status(&"a".repeat(201));
    assert_eq!(doc.refusal(&s)?, "SAML Response was not successful");

    doc.status = status(&format!(" {SAML_STATUS_SUCCESS} "));
    assert_eq!(doc.refusal(&s)?, "SAML Response was not successful");

    doc.status = r#"<samlp:Status><samlp:StatusCode/></samlp:Status>"#.to_string();
    assert_eq!(doc.refusal(&s)?, "SAML Response was not successful");

    doc.status = String::new();
    assert_eq!(
        doc.refusal(&s)?,
        "Expected exactly one Status element in SAML Response"
    );

    doc.status = format!("{0}{0}", status(SAML_STATUS_SUCCESS));
    assert_eq!(
        doc.refusal(&s)?,
        "Expected exactly one Status element in SAML Response"
    );

    doc.status = status(SAML_STATUS_SUCCESS);
    doc.before_status = format!(
        "<samlp:Extensions>{}</samlp:Extensions>",
        status(SAML_STATUS_SUCCESS)
    );
    assert_eq!(
        doc.refusal(&s)?,
        "Expected exactly one Status element in SAML Response"
    );

    doc.status = String::new();
    assert_eq!(
        doc.refusal(&s)?,
        "SAML Status must be a direct child of the SAML Response"
    );

    doc.before_status = String::new();
    for codes in [
        String::new(),
        format!(
            r#"<samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/>"#
        ),
    ] {
        doc.status = format!("<samlp:Status>{codes}</samlp:Status>");
        assert_eq!(
            doc.refusal(&s)?,
            "Expected exactly one StatusCode element in SAML Status"
        );
    }
    Ok(())
}

/// SSOUtil.parseSamlTime and readTime: an xs:dateTime with an optional
/// fraction (cut to milliseconds) and an optional zone - none is UTC, an
/// offset is at most 14:59 - and nothing else; a date or time that does not
/// exist is not a time. A time attribute that is there but is not a time is
/// refused by its element's and attribute's names.
#[test]
fn saml_times_are_read_as_node_reads_them() -> TestResult {
    let s = setup()?;
    let mut doc = Doc::new(&s);

    for accepted in [
        "2026-06-01T12:00:00",
        " 2026-06-01T12:00:00Z ",
        "2026-06-01T14:00:00.123456789+02:00",
        "2026-06-01T07:59:00-04:01",
        "2026-06-01T12:00:00.5Z",
    ] {
        doc.assertion_attributes = format!(r#" IssueInstant="{accepted}""#);
        assert!(doc.verify(&s)?.is_ok(), "{accepted} is a time");
    }

    for refused in [
        "",
        "2026-06-01 12:00:00Z",
        "2026-06-01t12:00:00Z",
        "2026-06-01T12:00:00z",
        "2026-06-01T12:00:60Z",
        "2026-06-01T24:00:00Z",
        "2026-02-30T12:00:00Z",
        "2026-13-01T12:00:00Z",
        "2026-06-01T12:00:00+15:00",
        "2026-06-01T12:00:00+02:60",
        "2026-06-01T12:00:00+0200",
        "2026-06-01T12:00:00.Z",
        "2026-06-01T12:00:00.1234567890Z",
        "2026-06-01T12:00Z",
        "0099-06-01T12:00:00Z",
        "+2026-06-01T12:00:00Z",
        "2026-6-01T12:00:00Z",
        "２０２６-06-01T12:00:00Z",
        "2026-06-01T12:00:00.000000000000000000000000000000000000000000000000000000Z",
    ] {
        doc.assertion_attributes = format!(r#" IssueInstant="{refused}""#);
        assert_eq!(
            doc.refusal(&s)?,
            "SAML Assertion has an invalid IssueInstant",
            "{refused} is not a time"
        );
    }

    doc.assertion_attributes = String::new();
    assert_eq!(doc.refusal(&s)?, "SAML Assertion has no IssueInstant");

    let fresh = Doc::new(&s);
    let mut doc = Doc::new(&s);
    doc.conditions = fresh
        .conditions
        .replacen("NotBefore=\"", "NotBefore=\"x", 1);
    assert_eq!(doc.refusal(&s)?, "SAML Conditions has an invalid NotBefore");

    let mut doc = Doc::new(&s);
    doc.subject = fresh
        .subject
        .replacen("NotOnOrAfter=\"", "NotOnOrAfter=\"x", 1);
    assert_eq!(
        doc.refusal(&s)?,
        "SAML SubjectConfirmationData has an invalid NotOnOrAfter"
    );

    // AuthnInstant is never a reason to refuse: unreadable, it is unknown.
    let mut doc = Doc::new(&s);
    doc.authn_statement =
        r#"<saml:AuthnStatement AuthnInstant="2026-06-01T11:59:00" SessionIndex="_s1"/>"#
            .to_string();
    let verified = doc.verify(&s)??;
    assert_eq!(verified.authn_instant, Some(s.now - Duration::minutes(1)));
    doc.authn_statement =
        r#"<saml:AuthnStatement AuthnInstant="yesterday" SessionIndex="_s1"/>"#.to_string();
    assert_eq!(doc.verify(&s)??.authn_instant, None);
    Ok(())
}
