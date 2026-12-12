//! SAML Single Logout held to what `SamlSingleLogout.ts` accepts and refuses.

use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_auth::saml::{
    SamlSigningKey, SamlSingleLogout, VerifiedLogoutRequest, VerifiedLogoutResponse,
    SAML2_ASSERTION_NS, SAML_PROTOCOL_NS,
};
use ou_auth::xml_dsig::build_enveloped_rsa_sha256_signature_xml;
use ou_auth::AuthError;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Verified = Result<Result<VerifiedLogoutRequest, VerifiedLogoutResponse>, AuthError>;

const ISSUER: &str = "https://idp.example.com/saml";
const SLO_URL: &str = "https://oneuptime.example.com/identity/idp-logout/p1/s1";
const PROVIDER_TYPE: &str = "ProjectSSO";
const PROVIDER_ID: &str = "s1";

struct Parties {
    idp: SamlSigningKey,
    idp_kp: RsaKeyPair,
    sp: SamlSigningKey,
    now: DateTime<Utc>,
}

fn parties() -> Result<Parties, Box<dyn std::error::Error>> {
    let idp = SamlSigningKey::generate("idp.example.com")?;
    let idp_kp = RsaKeyPair::from_pkcs8(&idp.private_key_pkcs8_der)?;
    let sp = SamlSigningKey::generate("oneuptime.example.com")?;
    let now = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("now")?;
    Ok(Parties {
        idp,
        idp_kp,
        sp,
        now,
    })
}

/// Signs the root element (by `id`) and places the signature after its `<saml:Issuer>`.
fn sign(p: &Parties, xml: &str, id: &str) -> Result<String, Box<dyn std::error::Error>> {
    let signature = build_enveloped_rsa_sha256_signature_xml(xml, id, &p.idp_kp, None)?;
    Ok(xml.replacen("</saml:Issuer>", &format!("</saml:Issuer>{signature}"), 1))
}

fn post_request(p: &Parties, xml: &str) -> Verified {
    SamlSingleLogout::verify_post_message(
        Some(&STANDARD.encode(xml)),
        None,
        None,
        PROVIDER_TYPE,
        PROVIDER_ID,
        ISSUER,
        SLO_URL,
        &p.idp.certificate_pem,
        &p.sp,
        p.now,
    )
}

fn refusal(result: Verified) -> Result<String, Box<dyn std::error::Error>> {
    match result {
        Ok(_) => Err("the message was accepted".into()),
        Err(err) => Ok(err.to_string()),
    }
}

fn logout_request(attributes: &str, body: &str) -> String {
    format!(
        r#"<samlp:LogoutRequest xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_lr1" Version="2.0"{attributes}><saml:Issuer>{ISSUER}</saml:Issuer>{body}</samlp:LogoutRequest>"#
    )
}

const ADA: &str = "<saml:NameID>ada@example.com</saml:NameID>";

/// SamlSingleLogout.assertRequestIsForUs: a LogoutRequest with no
/// IssueInstant is not one issued "in the last few minutes", so a signed
/// request captured once cannot end sessions for ever after.
#[test]
fn a_logout_request_must_carry_a_recent_issue_instant() -> TestResult {
    let p = parties()?;
    let destination = format!(r#" Destination="{SLO_URL}""#);

    let without = sign(&p, &logout_request(&destination, ADA), "_lr1")?;
    assert_eq!(
        refusal(post_request(&p, &without))?,
        "The sign-out request was not issued in the last few minutes."
    );

    let blank = format!(r#"{destination} IssueInstant=" ""#);
    let blank = sign(&p, &logout_request(&blank, ADA), "_lr1")?;
    assert_eq!(
        refusal(post_request(&p, &blank))?,
        "The sign-out request was not issued in the last few minutes."
    );

    // Issued more than its lifetime and the clock skew ago, or too far ahead.
    for issued in [
        p.now - Duration::minutes(13),
        p.now + Duration::minutes(3) + Duration::seconds(1),
    ] {
        let attributes = format!(r#"{destination} IssueInstant="{}""#, issued.to_rfc3339());
        let stale = sign(&p, &logout_request(&attributes, ADA), "_lr1")?;
        assert_eq!(
            refusal(post_request(&p, &stale))?,
            "The sign-out request was not issued in the last few minutes."
        );
    }

    let unreadable = format!(r#"{destination} IssueInstant="yesterday""#);
    let unreadable = sign(&p, &logout_request(&unreadable, ADA), "_lr1")?;
    assert_eq!(
        refusal(post_request(&p, &unreadable))?,
        "The SAML sign-out message has an invalid IssueInstant."
    );

    let late = format!(
        r#"{destination} IssueInstant="{}" NotOnOrAfter="{}""#,
        p.now.to_rfc3339(),
        (p.now - Duration::minutes(3)).to_rfc3339()
    );
    let late = sign(&p, &logout_request(&late, ADA), "_lr1")?;
    assert_eq!(
        refusal(post_request(&p, &late))?,
        "The sign-out request has expired."
    );

    // At the edges of the window it is still taken.
    for issued in [
        p.now - Duration::minutes(13) + Duration::seconds(1),
        p.now + Duration::minutes(3),
    ] {
        let attributes = format!(
            r#"{destination} IssueInstant="{}" NotOnOrAfter="{}""#,
            issued.to_rfc3339(),
            (p.now - Duration::minutes(3) + Duration::seconds(1)).to_rfc3339()
        );
        let fresh = sign(&p, &logout_request(&attributes, ADA), "_lr1")?;
        let request = post_request(&p, &fresh)?.ok().ok_or("not a request")?;
        assert_eq!(request.name_id, "ada@example.com");
    }
    Ok(())
}

fn redirect(p: &Parties, query: &str) -> Verified {
    SamlSingleLogout::verify_redirect_message(
        query,
        PROVIDER_TYPE,
        PROVIDER_ID,
        ISSUER,
        SLO_URL,
        &p.idp.certificate_pem,
        &p.sp,
        p.now,
    )
}

/// The query of an HTTP-Redirect message the identity provider signed.
fn signed_redirect_query(
    p: &Parties,
    parameter: &str,
    xml: &str,
    relay_state: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    let url =
        SamlSingleLogout::build_signed_redirect_url(SLO_URL, parameter, xml, relay_state, &p.idp)?;
    let (_, query) = url.split_once('?').ok_or("no query")?;
    Ok(query.to_string())
}

fn post_response(p: &Parties, xml: &str) -> Verified {
    SamlSingleLogout::verify_post_message(
        None,
        Some(&STANDARD.encode(xml)),
        None,
        PROVIDER_TYPE,
        PROVIDER_ID,
        ISSUER,
        SLO_URL,
        &p.idp.certificate_pem,
        &p.sp,
        p.now,
    )
}

fn logout_response(attributes: &str, body: &str) -> String {
    format!(
        r#"<samlp:LogoutResponse xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_resp1" Version="2.0"{attributes}><saml:Issuer>{ISSUER}</saml:Issuer>{body}</samlp:LogoutResponse>"#
    )
}

fn status(code: &str) -> String {
    format!(r#"<samlp:Status><samlp:StatusCode Value="{code}"/></samlp:Status>"#)
}

const NO_DESTINATION: &str =
    "The signed SAML sign-out message names no Destination, which a signed message must.";
const ELSEWHERE: &str = "The SAML sign-out message was sent to another address: its Destination is not this provider's Single Logout URL.";

/// SamlSingleLogout.assertFromProviderToUs: a signed message names the
/// address it was sent to (SAML 2.0 Bindings 3.4.5.2, 3.5.5.2), so its
/// signature covers where it was meant to go; an unsigned one may leave it
/// out, and one that names another address is refused.
#[test]
fn a_signed_sign_out_message_must_name_its_destination() -> TestResult {
    let p = parties()?;
    let issued = format!(r#" IssueInstant="{}""#, p.now.to_rfc3339());

    let post = sign(&p, &logout_request(&issued, ADA), "_lr1")?;
    assert_eq!(refusal(post_request(&p, &post))?, NO_DESTINATION);

    let query = signed_redirect_query(&p, "SAMLRequest", &logout_request(&issued, ADA), None)?;
    assert_eq!(refusal(redirect(&p, &query))?, NO_DESTINATION);

    let elsewhere = format!(
        r#"{issued} Destination="https://oneuptime.example.com/identity/idp-logout/p1/s2""#
    );
    let post = sign(&p, &logout_request(&elsewhere, ADA), "_lr1")?;
    assert_eq!(refusal(post_request(&p, &post))?, ELSEWHERE);

    let request_id = SamlSingleLogout::create_request_id(PROVIDER_TYPE, PROVIDER_ID, &p.sp, p.now);
    let unsigned = logout_response(
        &format!(r#"{issued} InResponseTo="{request_id}""#),
        &status(ou_auth::saml::SAML_STATUS_SUCCESS),
    );
    let response = post_response(&p, &unsigned)?
        .err()
        .ok_or("not a response")?;
    assert!(!response.is_signed);
    Ok(())
}

const ANSWERS_NOTHING: &str = "The sign-out response answers no sign-out request OneUptime sent for this provider, or came too late.";

/// SamlSingleLogout.assertConfirmsSignOut: a LogoutResponse confirms a
/// sign-out only when it answers a LogoutRequest OneUptime sent for this
/// provider, while that request waits, and says Success - signed or not.
#[test]
fn a_logout_response_must_answer_our_own_request_with_success() -> TestResult {
    let p = parties()?;
    let to_us = format!(
        r#" IssueInstant="{}" Destination="{SLO_URL}""#,
        p.now.to_rfc3339()
    );
    let ours = SamlSingleLogout::create_request_id(PROVIDER_TYPE, PROVIDER_ID, &p.sp, p.now);
    let success = status(ou_auth::saml::SAML_STATUS_SUCCESS);

    // Signed, but answering a request OneUptime never sent.
    let foreign = logout_response(&format!(r#"{to_us} InResponseTo="_foreign""#), &success);
    let foreign = sign(&p, &foreign, "_resp1")?;
    assert_eq!(refusal(post_response(&p, &foreign))?, ANSWERS_NOTHING);

    // Signed, answering no request at all.
    let unanswered = sign(&p, &logout_response(&to_us, &success), "_resp1")?;
    assert_eq!(refusal(post_response(&p, &unanswered))?, ANSWERS_NOTHING);

    // Our request, for another provider, or after it stopped waiting.
    let other = SamlSingleLogout::create_request_id(PROVIDER_TYPE, "s2", &p.sp, p.now);
    let late = SamlSingleLogout::create_request_id(
        PROVIDER_TYPE,
        PROVIDER_ID,
        &p.sp,
        p.now - Duration::minutes(13),
    );
    for request_id in [other, late] {
        let xml = logout_response(&format!(r#"{to_us} InResponseTo="{request_id}""#), &success);
        assert_eq!(refusal(post_response(&p, &xml))?, ANSWERS_NOTHING);
    }

    let answering = format!(r#"{to_us} InResponseTo="{ours}""#);
    let responder = sign(
        &p,
        &logout_response(&answering, &status(ou_auth::saml::SAML_STATUS_RESPONDER)),
        "_resp1",
    )?;
    assert_eq!(
        refusal(post_response(&p, &responder))?,
        "The identity provider did not sign the person out: urn:oasis:names:tc:SAML:2.0:status:Responder."
    );

    // A status that is not one, or not exactly one, is "no status".
    for body in [
        status("&lt;b&gt;bold&lt;/b&gt;"),
        status(""),
        String::new(),
        format!("{success}{success}"),
        r#"<samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>"#.to_string(),
    ] {
        let xml = logout_response(&answering, &body);
        assert_eq!(
            refusal(post_response(&p, &xml))?,
            "The identity provider did not sign the person out: no status."
        );
    }

    let confirmed = sign(&p, &logout_response(&answering, &success), "_resp1")?;
    let response = post_response(&p, &confirmed)?
        .err()
        .ok_or("not a response")?;
    assert!(response.is_signed);
    assert_eq!(response.in_response_to.as_deref(), Some(ours.as_str()));
    assert_eq!(response.status_code, ou_auth::saml::SAML_STATUS_SUCCESS);
    Ok(())
}

const NOT_FROM_PROVIDER: &str = "The SAML sign-out message is not from this provider's identity provider: its Issuer does not match.";

/// SamlSingleLogout.isIdentityProviderIssuer: the configured Issuer
/// exactly (whitespace aside), or for Microsoft Entra ID the same tenant
/// under any of its hosts. Case and trailing slashes are part of an
/// Issuer: Keycloak's realms "Acme" and "acme" are two identity providers.
#[test]
fn the_sign_out_issuer_is_the_configured_issuer_exactly() -> TestResult {
    use ou_auth::saml::is_matching_idp_issuer as matches;
    let tenant = "11111111-2222-4333-8444-555555555555";
    let tenant_upper = tenant.to_uppercase();

    assert!(matches(ISSUER, ISSUER));
    assert!(matches(&format!(" {ISSUER}\n"), ISSUER));
    assert!(!matches("https://IDP.example.com/saml", ISSUER));
    assert!(!matches(&format!("{ISSUER}/"), ISSUER));
    assert!(!matches(
        "https://kc.example.com/realms/acme",
        "https://kc.example.com/realms/Acme"
    ));
    assert!(!matches("", ""));
    assert!(!matches(" ", " "));

    assert!(matches(
        &format!("https://sts.windows.net/{tenant_upper}/"),
        &format!("https://login.microsoftonline.com/{tenant}")
    ));
    assert!(matches(
        &format!("HTTPS://LOGIN.PARTNER.MICROSOFTONLINE.CN/{tenant}"),
        &format!("https://sts.chinacloudapi.cn/{tenant}/")
    ));
    assert!(!matches(
        &format!("https://sts.windows.net/{tenant}//"),
        &format!("https://login.microsoftonline.com/{tenant}")
    ));
    let simple = tenant.replace('-', "");
    assert!(!matches(
        &format!("https://sts.windows.net/{simple}"),
        &format!("https://login.microsoftonline.com/{simple}")
    ));
    assert!(!matches(
        &format!("https://sts.windows.net/{tenant}"),
        "https://login.microsoftonline.com/11111111-2222-4333-8444-666666666666"
    ));
    assert!(!matches(
        &format!("https://sts.example.net/{tenant}"),
        &format!("https://login.microsoftonline.com/{tenant}")
    ));

    // The signed request of an Issuer that differs only in case is refused.
    let p = parties()?;
    let to_us = format!(
        r#" IssueInstant="{}" Destination="{SLO_URL}""#,
        p.now.to_rfc3339()
    );
    let other_realm = logout_request(&to_us, ADA).replace(ISSUER, "https://IDP.example.com/saml");
    let other_realm = sign(&p, &other_realm, "_lr1")?;
    assert_eq!(refusal(post_request(&p, &other_realm))?, NOT_FROM_PROVIDER);

    let blank = logout_request(&to_us, ADA).replace(ISSUER, " ");
    let blank = sign(&p, &blank, "_lr1")?;
    assert_eq!(refusal(post_request(&p, &blank))?, NOT_FROM_PROVIDER);

    let missing =
        logout_request(&to_us, ADA).replace(&format!("<saml:Issuer>{ISSUER}</saml:Issuer>"), "");
    let signature = build_enveloped_rsa_sha256_signature_xml(&missing, "_lr1", &p.idp_kp, None)?;
    let missing = missing.replacen(ADA, &format!("{signature}{ADA}"), 1);
    assert_eq!(refusal(post_request(&p, &missing))?, NOT_FROM_PROVIDER);

    let twice = logout_request(&to_us, &format!("<saml:Issuer>{ISSUER}</saml:Issuer>{ADA}"));
    let twice = sign(&p, &twice, "_lr1")?;
    assert_eq!(
        refusal(post_request(&p, &twice))?,
        "The SAML sign-out message names more than one Issuer."
    );
    Ok(())
}

const NO_ONE_PERSON: &str = "The identity provider's sign-out request names no one person.";

/// SamlSingleLogout.readLogoutRequest: the request names exactly one
/// person by one SAML 2.0 NameID whose value a session could have kept;
/// one naming them by EncryptedID or BaseID is not supported.
#[test]
fn a_logout_request_names_exactly_one_person() -> TestResult {
    let p = parties()?;
    let to_us = format!(
        r#" IssueInstant="{}" Destination="{SLO_URL}""#,
        p.now.to_rfc3339()
    );
    let refuse = |body: &str| -> Result<String, Box<dyn std::error::Error>> {
        let signed = sign(&p, &logout_request(&to_us, body), "_lr1")?;
        refusal(post_request(&p, &signed))
    };

    assert_eq!(refuse("")?, NO_ONE_PERSON);
    assert_eq!(
        refuse(
            "<saml:NameID>ada@example.com</saml:NameID><saml:NameID>bob@example.com</saml:NameID>"
        )?,
        NO_ONE_PERSON
    );
    assert_eq!(refuse("<saml:NameID> </saml:NameID>")?, NO_ONE_PERSON);
    assert_eq!(
        refuse("<saml:NameID>ada&#1;@example.com</saml:NameID>")?,
        NO_ONE_PERSON
    );
    assert_eq!(
        refuse(&format!("<saml:NameID>{}</saml:NameID>", "a".repeat(1025)))?,
        NO_ONE_PERSON
    );
    // A NameID in another namespace is not the SAML 2.0 one.
    assert_eq!(
        refuse(r#"<x:NameID xmlns:x="urn:example">ada@example.com</x:NameID>"#)?,
        NO_ONE_PERSON
    );
    for refused in ["EncryptedID", "BaseID"] {
        assert_eq!(
            refuse(&format!(
                r#"<saml:{refused} xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/>{ADA}"#
            ))?,
            format!("A sign-out request that names the person by {refused} is not supported.")
        );
    }
    let other_ns = format!(r#"<x:EncryptedID xmlns:x="urn:example"/>{ADA}"#);
    assert_eq!(
        refuse(&other_ns)?,
        "A sign-out request that names the person by EncryptedID is not supported."
    );

    let longest = "a".repeat(1024);
    let named = sign(
        &p,
        &logout_request(
            &to_us,
            &format!(
                "<saml:NameID>{longest}</saml:NameID><samlp:SessionIndex>_s1</samlp:SessionIndex><samlp:SessionIndex> </samlp:SessionIndex>"
            ),
        ),
        "_lr1",
    )?;
    let request = post_request(&p, &named)?.ok().ok_or("not a request")?;
    assert_eq!(request.name_id, longest);
    assert_eq!(request.session_indexes, vec!["_s1".to_string()]);
    Ok(())
}

/// What a sign-out message must be before anything in it is read: at most
/// one signature, and one over the message itself; a SAML 2.0 protocol
/// message with an ID; the kind the endpoint takes; a request signed.
#[test]
fn a_sign_out_message_is_one_signed_protocol_message_of_the_kind_expected() -> TestResult {
    let p = parties()?;
    let attributes = format!(
        r#" Destination="{SLO_URL}" IssueInstant="{}""#,
        p.now.to_rfc3339()
    );
    let request = logout_request(&attributes, ADA);

    let signature = build_enveloped_rsa_sha256_signature_xml(&request, "_lr1", &p.idp_kp, None)?;
    let twice = request.replacen(
        "</saml:Issuer>",
        &format!("</saml:Issuer>{signature}{signature}"),
        1,
    );
    assert_eq!(
        refusal(post_request(&p, &twice))?,
        "SAML SLO message must contain at most one <ds:Signature>."
    );

    let named = logout_request(
        &attributes,
        r#"<saml:NameID ID="_n1">ada@example.com</saml:NameID>"#,
    );
    let over_name = build_enveloped_rsa_sha256_signature_xml(&named, "_n1", &p.idp_kp, None)?;
    let over_name = named.replacen("</saml:Issuer>", &format!("</saml:Issuer>{over_name}"), 1);
    assert_eq!(
        refusal(post_request(&p, &over_name))?,
        "SAML SLO XML Signature must cover the root message."
    );

    let foreign = request.replace(
        &format!(r#"xmlns:samlp="{SAML_PROTOCOL_NS}""#),
        r#"xmlns:samlp="urn:example""#,
    );
    assert_eq!(
        refusal(post_request(&p, &foreign))?,
        "SAML SLO root must be in SAML 2.0 protocol namespace."
    );

    let response = logout_response("", &status("urn:oasis:names:tc:SAML:2.0:status:Success"));
    assert_eq!(
        refusal(post_response(&p, &response.replace(r#" ID="_resp1""#, "")))?,
        "SAML SLO message missing valid ID."
    );
    assert_eq!(
        refusal(post_request(&p, &response))?,
        "Expected <LogoutRequest> root element."
    );
    assert_eq!(
        refusal(post_response(&p, &request))?,
        "Expected <LogoutResponse> root element."
    );
    assert_eq!(
        refusal(post_request(&p, &logout_request("", ADA)))?,
        "Incoming SAML LogoutRequest must be cryptographically signed."
    );
    Ok(())
}

/// An HTTP-Redirect request hands its RelayState on; one whose inflated
/// message is not UTF-8 text is refused.
#[test]
fn a_redirect_message_is_text_and_hands_on_its_relay_state() -> TestResult {
    let p = parties()?;
    let attributes = format!(
        r#" Destination="{SLO_URL}" IssueInstant="{}""#,
        p.now.to_rfc3339()
    );
    let query = signed_redirect_query(
        &p,
        "SAMLRequest",
        &logout_request(&attributes, ADA),
        Some("state-1"),
    )?;
    let request = redirect(&p, &query)?.ok().ok_or("not a request")?;
    assert_eq!(request.relay_state.as_deref(), Some("state-1"));

    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, b"\xff\xfe<a/>")?;
    let encoded: String =
        url::form_urlencoded::byte_serialize(STANDARD.encode(encoder.finish()?).as_bytes())
            .collect();
    assert_eq!(
        refusal(redirect(&p, &format!("SAMLRequest={encoded}")))?,
        "Inflated SAML message is not valid UTF-8."
    );
    Ok(())
}
