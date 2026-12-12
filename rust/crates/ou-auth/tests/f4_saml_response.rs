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

fn attribute(name: &str, value_xml: &str) -> String {
    format!(
        r#"<saml:Attribute Name="{name}"><saml:AttributeValue>{value_xml}</saml:AttributeValue></saml:Attribute>"#
    )
}

fn statement(attributes: &[String]) -> String {
    format!(
        "<saml:AttributeStatement>{}</saml:AttributeStatement>",
        attributes.concat()
    )
}

/// SSOUtil.assertIdentityValuesArePlainText: the values OneUptime reads -
/// the Issuer, the Name ID and the attributes it takes a name or object ID
/// from - must be text: a comment or element inside one would make two
/// readers of it disagree. Attributes it does not read are not its
/// business: Shibboleth releases eduPersonTargetedID as a NameID inside an
/// AttributeValue, and a person with it must still sign in. CDATA is text.
#[test]
fn only_the_values_read_are_held_to_plain_text() -> TestResult {
    let s = setup()?;
    let mut doc = Doc::new(&s);

    doc.attribute_statement = statement(&[
        attribute(
            "urn:oid:1.3.6.1.4.1.5923.1.1.1.10",
            r#"<saml:NameID Format="urn:oasis:names:tc:SAML:2.0:nameid-format:persistent">8a4ec1f2</saml:NameID>"#,
        ),
        attribute("memberOf", "admins<!-- and more -->"),
        attribute("displayName", "<![CDATA[Ada Lovelace]]>"),
    ]);
    let verified = doc.verify(&s)??;
    assert_eq!(verified.name.as_deref(), Some("Ada Lovelace"));

    let fresh = Doc::new(&s);
    doc.attribute_statement = String::new();
    doc.subject = fresh
        .subject
        .replace("ada@example.com", "<![CDATA[ada@example.com]]>");
    assert_eq!(doc.verify(&s)??.email, "ada@example.com");

    doc.subject = fresh
        .subject
        .replace("ada@example.com", "ada@example.com<!---->");
    assert_eq!(
        doc.refusal(&s)?,
        "SAML Assertion must not contain XML comments"
    );

    doc.subject = fresh.subject.clone();
    for (value, refusal) in [
        (
            "Ada<!-- -->",
            "SAML Assertion must not contain XML comments",
        ),
        (
            "<b>Ada</b>",
            "SAML Assertion identity values must not contain nested elements",
        ),
    ] {
        doc.attribute_statement = statement(&[attribute("givenName", value)]);
        assert_eq!(doc.refusal(&s)?, refusal);
    }
    Ok(())
}

/// SSOUtil.getIssuerFromAssertion, getEmailFromAssertion,
/// getNameFromAssertion, getObjectIdFromAssertion and
/// getSessionIndexFromAssertion, value by value.
#[test]
fn identity_values_are_read_as_node_reads_them() -> TestResult {
    let s = setup()?;
    let fresh = Doc::new(&s);
    let mut doc = Doc::new(&s);
    let name_of = |doc: &Doc| -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(doc.verify(&s)??.name)
    };

    // A display name; else given and family name; else the name claim,
    // unless it holds an "@".
    doc.attribute_statement = statement(&[
        attribute("givenName", "Ada"),
        attribute("SURNAME", "Lovelace"),
        attribute(
            "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name",
            "ada",
        ),
    ]);
    assert_eq!(name_of(&doc)?.as_deref(), Some("Ada Lovelace"));
    doc.attribute_statement = statement(&[attribute("lastName", "Lovelace")]);
    assert_eq!(name_of(&doc)?.as_deref(), Some("Lovelace"));
    for (claim, name) in [("Ada at home", Some("Ada at home")), ("Ada @ home", None)] {
        doc.attribute_statement = statement(&[attribute(
            "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name",
            claim,
        )]);
        assert_eq!(name_of(&doc)?.as_deref(), name);
    }

    // Cut to what an account's name holds, so a long name still signs in.
    doc.attribute_statement = statement(&[attribute(
        "displayName",
        &format!("{} Lovelace", "A".repeat(49)),
    )]);
    assert_eq!(name_of(&doc)?, Some("A".repeat(49)));
    doc.attribute_statement = statement(&[attribute(
        "displayName",
        &format!("{}\u{1F600}", "A".repeat(49)),
    )]);
    assert_eq!(name_of(&doc)?, Some("A".repeat(49)));

    // The first value of the first attribute of a name, in the first
    // statement only; an empty one leaves the name to the next attribute.
    doc.attribute_statement = format!(
        "{}{}",
        statement(&[
            attribute("displayName", ""),
            attribute("displayName", "Second"),
            attribute("givenName", "Ada"),
        ]),
        statement(&[attribute("familyName", "Lovelace")])
    );
    assert_eq!(name_of(&doc)?.as_deref(), Some("Ada"));
    doc.attribute_statement = statement(&[
        r#"<saml:Attribute Name="displayName"><saml:AttributeValue>First</saml:AttributeValue><saml:AttributeValue>Second</saml:AttributeValue></saml:Attribute>"#.to_string(),
    ]);
    assert_eq!(name_of(&doc)?.as_deref(), Some("First"));

    // Entra ID's object ID: a GUID in lower case, anything else as sent.
    let object_id = "http://schemas.microsoft.com/identity/claims/objectidentifier";
    for (sent, read) in [
        (
            "AABBCCDD-1122-4333-8444-556677889900",
            "aabbccdd-1122-4333-8444-556677889900",
        ),
        (
            "{AABBCCDD-1122-4333-8444-556677889900}",
            "{AABBCCDD-1122-4333-8444-556677889900}",
        ),
        (
            "AABBCCDD112243338444556677889900",
            "AABBCCDD112243338444556677889900",
        ),
    ] {
        doc.attribute_statement = statement(&[attribute(object_id, sent)]);
        assert_eq!(doc.verify(&s)??.object_id.as_deref(), Some(read));
    }
    doc.attribute_statement = statement(&[attribute(object_id, &"é".repeat(100))]);
    assert_eq!(doc.verify(&s)??.object_id, Some("é".repeat(100)));
    doc.attribute_statement = statement(&[attribute(object_id, &"a".repeat(101))]);
    assert_eq!(
        doc.refusal(&s)?,
        "The SAML objectidentifier claim is too long to be an object ID."
    );
    doc.attribute_statement = String::new();

    // The SessionIndex of the first statement that names one.
    doc.authn_statement = format!(
        r#"<saml:AuthnStatement AuthnInstant="{0}"/><saml:AuthnStatement AuthnInstant="{0}" SessionIndex="_s2"/>"#,
        time(s.now)
    );
    let verified = doc.verify(&s)??;
    assert_eq!(verified.session_index.as_deref(), Some("_s2"));
    assert_eq!(verified.authn_instant, None);
    doc.authn_statement = fresh.authn_statement.clone();

    // What is missing, in Node's words.
    doc.subject = fresh.subject.replace("ada@example.com", " ");
    assert_eq!(doc.refusal(&s)?, "SAML Email not found");
    doc.subject = fresh
        .subject
        .replace("ada@example.com", "Ada Lovelace <ada@example.com>");
    doc.subject = doc
        .subject
        .replace('<', "&lt;")
        .replace("&lt;saml", "<saml")
        .replace("&lt;/saml", "</saml");
    assert_eq!(
        doc.refusal(&s)?,
        "SAML response did not include a valid email address"
    );
    doc.subject = fresh
        .subject
        .replace("<saml:NameID>ada@example.com</saml:NameID>", "");
    assert_eq!(doc.refusal(&s)?, "SAML NAME ID not found");
    Ok(())
}

/// SSOUtil.getInResponseToFromAssertion: the request the assertion answers,
/// as all its bearer confirmations for this provider name it - open now or
/// not - when they agree on one.
#[test]
fn in_response_to_is_what_every_confirmation_for_this_provider_agrees_on() -> TestResult {
    let s = setup()?;
    let mut doc = Doc::new(&s);
    let reply = &s.sp.reply_url;
    let open = time(s.now + Duration::minutes(5));
    let closed = time(s.now - Duration::minutes(5));
    let confirmation = |not_on_or_after: &str, in_response_to: &str| {
        format!(
            r#"<saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{reply}" NotOnOrAfter="{not_on_or_after}"{in_response_to}/></saml:SubjectConfirmation>"#
        )
    };
    let subject = |confirmations: &[String]| {
        format!(
            "<saml:Subject><saml:NameID>ada@example.com</saml:NameID>{}</saml:Subject>",
            confirmations.concat()
        )
    };

    doc.subject = subject(&[
        confirmation(&closed, r#" InResponseTo="_req_a""#),
        confirmation(&open, r#" InResponseTo="_req_b""#),
    ]);
    assert_eq!(doc.verify(&s)??.in_response_to, None);

    doc.subject = subject(&[
        confirmation(&closed, r#" InResponseTo="_req_a""#),
        confirmation(&open, ""),
    ]);
    assert_eq!(doc.verify(&s)??.in_response_to.as_deref(), Some("_req_a"));

    doc.subject = subject(&[
        confirmation(&open, r#" InResponseTo=" _req_a ""#),
        confirmation(&open, r#" InResponseTo="_req_a""#),
    ]);
    assert_eq!(doc.verify(&s)??.in_response_to.as_deref(), Some("_req_a"));
    Ok(())
}

/// SSOUtil.getResponseElement, assertNoEncryptedElements and
/// getSingleAssertion: assertions are counted across the whole document in
/// any namespace - the decoy every signature-wrapping variant needs - and
/// the one there is must be a SAML assertion directly under the Response.
#[test]
fn the_document_holds_one_saml_assertion_in_any_namespace() -> TestResult {
    let s = setup()?;
    let mut doc = Doc::new(&s);

    doc.before_status =
        r#"<samlp:Extensions><x:Assertion xmlns:x="urn:example:decoy"/></samlp:Extensions>"#
            .to_string();
    assert_eq!(
        doc.refusal(&s)?,
        "Expected exactly one Assertion in SAML Response"
    );

    let signed = Doc::new(&s).build(&s.idp)?;
    let foreign = signed
        .replace(
            &format!(r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}""#),
            r#"<saml:Assertion xmlns:saml="urn:example:not-saml""#,
        )
        .replace(
            "<saml:Issuer>",
            "<saml:Issuer xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\">",
        );
    assert_eq!(
        refusal_of(&s, &foreign),
        "SAML Assertion has an invalid namespace"
    );

    let none = format!(
        r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r1" Version="2.0">{}</samlp:Response>"#,
        status(SAML_STATUS_SUCCESS)
    );
    assert_eq!(refusal_of(&s, &none), "SAML Assertion not found");

    let nested = signed
        .replacen("<saml:Assertion ", "<samlp:Extensions><saml:Assertion ", 1)
        .replacen(
            "</saml:Assertion>",
            "</saml:Assertion></samlp:Extensions>",
            1,
        );
    assert_eq!(
        refusal_of(&s, &nested),
        "SAML Assertion must be a direct child of the SAML Response"
    );

    let wrong_root = signed
        .replacen("<samlp:Response ", "<samlp:LogoutResponse ", 1)
        .replacen("</samlp:Response>", "</samlp:LogoutResponse>", 1);
    assert_eq!(
        refusal_of(&s, &wrong_root),
        "SAML Response must be a samlp:Response element in the urn:oasis:names:tc:SAML:2.0:protocol namespace"
    );

    doc.before_status =
        r#"<samlp:Extensions><x:EncryptedAttribute xmlns:x="urn:example"/></samlp:Extensions>"#
            .to_string();
    assert_eq!(
        doc.refusal(&s)?,
        "Encrypted SAML Responses are not supported. Please configure this SSO provider to send an unencrypted, signed assertion."
    );
    Ok(())
}

fn refusal_of(s: &Setup, xml: &str) -> String {
    match verify_saml_response(xml, &s.idp.cert_pem, &s.sp, s.now) {
        Ok(_) => "accepted".to_string(),
        Err(err) => err.to_string(),
    }
}

/// No certificate, nothing to verify against; an assertion the Response's
/// signature covers but that names no ID is refused; a zone that is not
/// `±HH:MM` makes a time unreadable.
#[test]
fn a_response_needs_a_certificate_an_assertion_id_and_readable_zones() -> TestResult {
    let s = setup()?;
    let doc = Doc::new(&s);
    let refused = verify_saml_response(&doc.build(&s.idp)?, "  ", &s.sp, s.now);
    assert_eq!(
        refused.err().map(|e| e.to_string()).as_deref(),
        Some("Public Certificate not found")
    );

    let assertion = format!(
        r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" Version="2.0"{}><saml:Issuer>{ISSUER}</saml:Issuer>{}{}{}</saml:Assertion>"#,
        doc.assertion_attributes, doc.subject, doc.conditions, doc.authn_statement
    );
    let response = format!(
        r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r1" Version="2.0"{}><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{ISSUER}</saml:Issuer>{}{assertion}</samlp:Response>"#,
        doc.response_attributes, doc.status
    );
    let signature = build_enveloped_rsa_sha256_signature_xml(&response, "_r1", &s.idp.kp, None)?;
    let signed = response.replacen("</saml:Issuer>", &format!("</saml:Issuer>{signature}"), 1);
    let refused = verify_saml_response(&signed, &s.idp.cert_pem, &s.sp, s.now);
    assert_eq!(
        refused.err().map(|e| e.to_string()).as_deref(),
        Some("SAML Assertion has no ID")
    );

    for zone in ["+01_00", "+0a:00"] {
        let mut doc = Doc::new(&s);
        doc.assertion_attributes = format!(r#" IssueInstant="2026-06-01T12:00:00{zone}""#);
        assert_eq!(
            doc.refusal(&s)?,
            "SAML Assertion has an invalid IssueInstant",
            "{zone}"
        );
    }
    Ok(())
}
