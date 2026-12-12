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
