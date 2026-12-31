//! Pure-Rust hardened XML DOM parser, Exclusive XML Canonicalization 1.0 (`xml-exc-c14n`),
//! X.509 PEM certificate SPKI extractor, and XML-DSig verifier/signer backed by `aws-lc-rs`.
//!
//! Designed specifically for SAML 2.0 anti-XSW verification with zero `unsafe` code:
//! - Rejects `<!DOCTYPE`, `<!ENTITY`, and all processing instructions except root `<?xml ...?>`.
//! - Preserves comments and CDATA nodes in the DOM so identity-bearing elements can enforce
//!   strict plain-text-only content (blocking comment-splitting attacks like `admin<!--x-->@evil.com`).
//! - Never reads or trusts `<ds:KeyInfo>` / embedded certificates; always verifies strictly
//!   against the operator-configured X.509 PEM certificate.

use crate::AuthError;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    KeyPair, RsaKeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_FIXED,
    ECDSA_P384_SHA384_ASN1, ECDSA_P384_SHA384_FIXED, ECDSA_P521_SHA512_ASN1,
    ECDSA_P521_SHA512_FIXED, RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY,
    RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY, RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY,
    RSA_PKCS1_2048_8192_SHA384, RSA_PKCS1_SHA256,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use quick_xml::escape::{resolve_xml_entity, unescape};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::Reader;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::collections::{BTreeMap, BTreeSet};
use subtle::ConstantTimeEq;

/// XML Digital Signature namespace.
pub const XMLDSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
/// XML namespace URI for the implicit `xml` prefix.
pub const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
/// Exclusive XML Canonicalization 1.0 (without comments).
pub const EXC_C14N_URI: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
/// Exclusive XML Canonicalization 1.0 (with comments).
pub const EXC_C14N_WITH_COMMENTS_URI: &str = "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";
/// Inclusive XML Canonicalization 1.0 (without comments).
pub const C14N_URI: &str = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315";
/// Inclusive XML Canonicalization 1.0 (with comments).
pub const C14N_WITH_COMMENTS_URI: &str =
    "http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments";
/// Enveloped signature transform URI.
pub const ENVELOPED_SIGNATURE_URI: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";

/// RSA-SHA1 signature method URI.
pub const SIG_RSA_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#rsa-sha1";
/// RSA-SHA256 signature method URI.
pub const SIG_RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
/// RSA-SHA384 signature method URI.
pub const SIG_RSA_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha384";
/// RSA-SHA512 signature method URI.
pub const SIG_RSA_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512";
/// ECDSA-SHA256 signature method URI.
pub const SIG_ECDSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256";
/// ECDSA-SHA384 signature method URI.
pub const SIG_ECDSA_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384";
/// ECDSA-SHA512 signature method URI.
pub const SIG_ECDSA_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha512";

/// SHA-1 digest method URI.
pub const DIGEST_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
/// SHA-256 digest method URI.
pub const DIGEST_SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";
/// SHA-384 digest method URI.
pub const DIGEST_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#sha384";
/// SHA-512 digest method URI.
pub const DIGEST_SHA512: &str = "http://www.w3.org/2001/04/xmlenc#sha512";

const MAX_XML_DEPTH: usize = 64;

// ============================================================================
// 1. Strict Hardened XML DOM
// ============================================================================

/// XML attribute with resolved namespace URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlAttr {
    /// Original qualified name (e.g. `"ID"` or `"xsi:type"`).
    pub qname: String,
    /// Optional namespace prefix.
    pub prefix: Option<String>,
    /// Local attribute name.
    pub local_name: String,
    /// Resolved namespace URI (`""` for unprefixed attributes).
    pub namespace_uri: String,
    /// Unescaped attribute value.
    pub value: String,
}

/// Child node inside an `XmlElement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlNode {
    /// Nested element.
    Element(XmlElement),
    /// Plain character data node.
    Text(String),
    /// CDATA section (stored distinctly so strict plain-text checks can reject it).
    CData(String),
    /// XML comment (stored distinctly so strict plain-text checks reject comment-splitting).
    Comment(String),
}

/// Parsed XML element node with full namespace scope and unique `node_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlElement {
    /// Unique monotonic node identifier within the document.
    pub node_id: usize,
    /// Original qualified element name (e.g. `"samlp:Response"` or `"Assertion"`).
    pub qname: String,
    /// Optional namespace prefix.
    pub prefix: Option<String>,
    /// Local element name.
    pub local_name: String,
    /// Resolved namespace URI (empty string if unnamespaced).
    pub namespace_uri: String,
    /// Complete in-scope namespace map (`""` -> default NS URI, `"prefix"` -> NS URI).
    pub in_scope_ns: BTreeMap<String, String>,
    /// Non-`xmlns` attributes on this element.
    pub attributes: Vec<XmlAttr>,
    /// Ordered child nodes.
    pub children: Vec<XmlNode>,
}

impl XmlElement {
    /// Returns the value of an unprefixed attribute with local name `name`.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.prefix.is_none() && a.local_name == name)
            .map(|a| a.value.as_str())
    }

    /// Returns the ID attribute (`ID`, `Id`, or `id`) on this element, if present.
    pub fn id_attr(&self) -> Option<&str> {
        self.attr("ID")
            .or_else(|| self.attr("Id"))
            .or_else(|| self.attr("id"))
    }

    /// Iterates over all direct child elements.
    pub fn child_elements(&self) -> impl Iterator<Item = &XmlElement> {
        self.children.iter().filter_map(|n| match n {
            XmlNode::Element(e) => Some(e),
            _ => None,
        })
    }

    /// Returns direct child elements matching `namespace_uri` and `local_name`.
    pub fn direct_children_ns<'a>(
        &'a self,
        namespace_uri: &'a str,
        local_name: &'a str,
    ) -> Vec<&'a XmlElement> {
        self.child_elements()
            .filter(|e| e.namespace_uri == namespace_uri && e.local_name == local_name)
            .collect()
    }

    /// Recursively collects all elements in this subtree (including `self`) matching `predicate`.
    pub fn find_all<'a, F>(&'a self, predicate: &F, out: &mut Vec<&'a XmlElement>)
    where
        F: Fn(&XmlElement) -> bool,
    {
        if predicate(self) {
            out.push(self);
        }
        for child in self.child_elements() {
            child.find_all(predicate, out);
        }
    }

    /// Returns `Ok(text)` ONLY if this element contains pure `XmlNode::Text` children (no comments,
    /// no CDATA, no child elements). Blocks SAML comment-splitting attacks!
    pub fn strict_plain_text(&self) -> Result<String, AuthError> {
        let mut out = String::new();
        for node in &self.children {
            match node {
                XmlNode::Text(t) => out.push_str(t),
                XmlNode::Comment(_) => {
                    return Err(AuthError::BadData(format!(
                        "SAML element <{}> must not contain XML comments.",
                        self.local_name
                    )))
                }
                XmlNode::CData(_) => {
                    return Err(AuthError::BadData(format!(
                        "SAML element <{}> must not contain CDATA sections.",
                        self.local_name
                    )))
                }
                XmlNode::Element(_) => {
                    return Err(AuthError::BadData(format!(
                        "SAML element <{}> must contain plain text only (no child elements).",
                        self.local_name
                    )))
                }
            }
        }
        Ok(out)
    }
}

/// Strictly parses XML into a hardened `XmlElement` root.
///
/// Rejects `<!DOCTYPE`, `<!ENTITY` (XXE/billion laughs), and any Processing Instruction
/// except a single root `<?xml ...?>` declaration.
pub fn parse_xml_strict(xml: &str) -> Result<XmlElement, AuthError> {
    if xml.trim().is_empty() {
        return Err(AuthError::BadData("Empty XML document.".to_string()));
    }
    let upper_check = xml.to_ascii_uppercase();
    if upper_check.contains("<!DOCTYPE") || upper_check.contains("<!ENTITY") {
        return Err(AuthError::BadData(
            "DOCTYPE and entity declarations are not permitted in SAML XML.".to_string(),
        ));
    }

    // The document's own line ends are line feeds before anything is read (XML 1.0, 2.11). A
    // carriage return written as a reference (`&#13;`) stays one.
    let xml = xml.replace("\r\n", "\n").replace('\r', "\n");
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().check_end_names = true;
    reader.config_mut().allow_unmatched_ends = false;

    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;
    let mut seen_decl = false;
    let mut next_id: usize = 1;

    loop {
        match reader.read_event() {
            Ok(Event::Decl(_)) => {
                if seen_decl || root.is_some() || !stack.is_empty() {
                    return Err(AuthError::BadData(
                        "Unexpected XML declaration outside document prolog.".to_string(),
                    ));
                }
                seen_decl = true;
            }
            // A DOCTYPE is refused above, before reading begins, wherever it
            // stands; should one ever get this far it is refused here too.
            Ok(Event::PI(_) | Event::DocType(_)) => {
                return Err(AuthError::BadData(
                    "Processing instructions and DOCTYPE declarations are not permitted in SAML XML."
                        .to_string(),
                ));
            }
            Ok(Event::Start(e)) => {
                if root.is_some() {
                    return Err(AuthError::BadData(
                        "XML document must have a single root element.".to_string(),
                    ));
                }
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(AuthError::BadData(
                        "XML document exceeds maximum nesting depth.".to_string(),
                    ));
                }
                let parent_ns = stack.last().map(|p| &p.in_scope_ns);
                let elem = build_element(&e, parent_ns, next_id)?;
                next_id += 1;
                stack.push(elem);
            }
            Ok(Event::Empty(e)) => {
                if root.is_some() {
                    return Err(AuthError::BadData(
                        "XML document must have a single root element.".to_string(),
                    ));
                }
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(AuthError::BadData(
                        "XML document exceeds maximum nesting depth.".to_string(),
                    ));
                }
                let parent_ns = stack.last().map(|p| &p.in_scope_ns);
                let elem = build_element(&e, parent_ns, next_id)?;
                next_id += 1;
                attach_element(&mut stack, &mut root, elem);
            }
            Ok(Event::End(_)) => {
                // The reader refuses an end tag that closes nothing
                // (`allow_unmatched_ends = false`), so one is always open here.
                let Some(elem) = stack.pop() else { continue };
                attach_element(&mut stack, &mut root, elem);
            }
            Ok(Event::Text(t)) => {
                let text = t.xml10_content();
                push_xml_text(&mut stack, &text)?;
            }
            Ok(Event::GeneralRef(r)) => {
                let resolved = resolve_xml_ref(&r)?;
                push_xml_text(&mut stack, &resolved)?;
            }
            Ok(Event::CData(c)) => {
                let text = c.into_inner().into_owned();
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode::CData(text));
                } else {
                    return Err(AuthError::BadData(
                        "Unexpected CDATA outside root XML element.".to_string(),
                    ));
                }
            }
            Ok(Event::Comment(c)) => {
                let text = c.into_inner().into_owned();
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode::Comment(text));
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(AuthError::BadData(format!("Malformed SAML XML: {e}")));
            }
        }
    }

    if !stack.is_empty() {
        return Err(AuthError::BadData("Unclosed XML element.".to_string()));
    }
    root.ok_or_else(|| AuthError::BadData("XML document has no root element.".to_string()))
}

/// Appends character data to the open element, coalescing consecutive text/reference chunks
/// without merging across comments or CDATA nodes.
fn push_xml_text(stack: &mut [XmlElement], text: &str) -> Result<(), AuthError> {
    if let Some(parent) = stack.last_mut() {
        if let Some(XmlNode::Text(existing)) = parent.children.last_mut() {
            existing.push_str(text);
        } else {
            parent.children.push(XmlNode::Text(text.to_string()));
        }
        Ok(())
    } else if !text.trim().is_empty() {
        Err(AuthError::BadData(
            "Unexpected text outside root XML element.".to_string(),
        ))
    } else {
        Ok(())
    }
}

/// Resolves an XML character reference (`&#...;`) or predefined XML entity (`&amp;`, `&lt;`,
/// `&gt;`, `&quot;`, `&apos;`), rejecting unknown or invalid references.
fn resolve_xml_ref(reference: &BytesRef<'_>) -> Result<String, AuthError> {
    if let Some(ch) = reference
        .resolve_char_ref()
        .map_err(|e| AuthError::BadData(format!("Invalid XML text/entity: {e}")))?
    {
        return Ok(ch.to_string());
    }
    let name = reference.xml10_content();
    resolve_xml_entity(&name)
        .map(str::to_string)
        .ok_or_else(|| {
            AuthError::BadData(format!("Invalid XML text/entity: unknown entity &{name};"))
        })
}

/// Puts a finished element under the element still open around it, or makes
/// it the document's root when none is.
fn attach_element(stack: &mut [XmlElement], root: &mut Option<XmlElement>, elem: XmlElement) {
    match stack.last_mut() {
        Some(parent) => parent.children.push(XmlNode::Element(elem)),
        None => *root = Some(elem),
    }
}

fn build_element(
    start: &BytesStart<'_>,
    parent_ns: Option<&BTreeMap<String, String>>,
    node_id: usize,
) -> Result<XmlElement, AuthError> {
    let qname = start.name().into_inner().to_string();

    let mut in_scope_ns = parent_ns.cloned().unwrap_or_default();
    let mut raw_attrs: Vec<(String, String)> = Vec::new();

    // The reader refuses an element that names an attribute twice.
    for attr_res in start.attributes().with_checks(true) {
        let attr =
            attr_res.map_err(|e| AuthError::BadData(format!("Malformed XML attribute: {e}")))?;
        let key = attr.key.into_inner().to_string();
        // A tab or a line end in a value is a space, unless it is written as a reference
        // (XML 1.0, 3.3.3).
        let raw = attr.value.replace(['\t', '\n'], " ");
        let val = unescape(&raw)
            .map_err(|e| AuthError::BadData(format!("Invalid XML attribute value: {e}")))?
            .into_owned();
        if key == "xmlns" {
            in_scope_ns.insert(String::new(), val);
        } else if let Some(prefix) = key.strip_prefix("xmlns:") {
            if prefix.is_empty() {
                return Err(AuthError::BadData("Empty xmlns prefix.".to_string()));
            }
            in_scope_ns.insert(prefix.to_string(), val);
        } else {
            raw_attrs.push((key, val));
        }
    }

    let (prefix, local_name) = split_qname(&qname);
    let namespace_uri = match prefix.as_deref() {
        Some(p) => in_scope_ns
            .get(p)
            .cloned()
            .ok_or_else(|| AuthError::BadData(format!("Unbound XML namespace prefix '{p}'.")))?,
        None => in_scope_ns.get("").cloned().unwrap_or_default(),
    };

    let mut attributes = Vec::with_capacity(raw_attrs.len());
    for (attr_qname, value) in raw_attrs {
        let (attr_prefix, attr_local) = split_qname(&attr_qname);
        let attr_ns = match attr_prefix.as_deref() {
            Some("xml") => XML_NS.to_string(),
            Some(p) => in_scope_ns.get(p).cloned().ok_or_else(|| {
                AuthError::BadData(format!("Unbound attribute namespace prefix '{p}'."))
            })?,
            None => String::new(),
        };
        attributes.push(XmlAttr {
            qname: attr_qname,
            prefix: attr_prefix,
            local_name: attr_local,
            namespace_uri: attr_ns,
            value,
        });
    }

    Ok(XmlElement {
        node_id,
        qname,
        prefix,
        local_name,
        namespace_uri,
        in_scope_ns,
        attributes,
        children: Vec::new(),
    })
}

fn split_qname(qname: &str) -> (Option<String>, String) {
    match qname.split_once(':') {
        Some((p, l)) => (Some(p.to_string()), l.to_string()),
        None => (None, qname.to_string()),
    }
}

// ============================================================================
// 2. Exclusive (and Inclusive) XML Canonicalization 1.0
// ============================================================================

/// Canonicalization algorithm options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct C14nOptions {
    /// Exclusive C14N (`true`) vs Inclusive C14N (`false`).
    pub exclusive: bool,
    /// Preserve comments (`WithComments`).
    pub with_comments: bool,
    /// `InclusiveNamespaces PrefixList` for Exclusive C14N.
    pub inclusive_prefixes: Vec<String>,
    /// Optional `node_id` to omit (used for `enveloped-signature` transform).
    pub omit_node_id: Option<usize>,
}

/// Canonicalizes `elem` into UTF-8 XML bytes according to W3C XML C14N / Exc-C14N 1.0.
pub fn canonicalize_xml(elem: &XmlElement, options: &C14nOptions) -> String {
    let mut out = String::new();
    let rendered_ns = BTreeMap::new();
    c14n_elem(elem, options, &rendered_ns, &mut out);
    out
}

fn c14n_elem(
    elem: &XmlElement,
    options: &C14nOptions,
    rendered_ns: &BTreeMap<String, String>,
    out: &mut String,
) {
    out.push('<');
    out.push_str(&elem.qname);

    // Determine candidate namespace prefixes to consider rendering on this element.
    let mut candidate_prefixes: BTreeSet<String> = BTreeSet::new();
    if options.exclusive {
        // Visibly utilized: element's prefix (or "" for default), attribute prefixes, inclusive list.
        candidate_prefixes.insert(elem.prefix.clone().unwrap_or_default());
        for attr in &elem.attributes {
            if let Some(ref p) = attr.prefix {
                if p != "xml" {
                    candidate_prefixes.insert(p.clone());
                }
            }
        }
        for inc in &options.inclusive_prefixes {
            let key = if inc == "#default" {
                String::new()
            } else {
                inc.clone()
            };
            if elem.in_scope_ns.contains_key(&key) {
                candidate_prefixes.insert(key);
            }
        }
    } else {
        for key in elem.in_scope_ns.keys() {
            candidate_prefixes.insert(key.clone());
        }
    }

    let mut next_rendered = rendered_ns.clone();
    // BTreeSet yields "" first (default xmlns), then prefixes in lexicographical order!
    for prefix in candidate_prefixes {
        let current_uri = elem
            .in_scope_ns
            .get(&prefix)
            .map(String::as_str)
            .unwrap_or("");
        let prev_uri = rendered_ns.get(&prefix).map(String::as_str).unwrap_or("");
        if current_uri != prev_uri {
            if prefix.is_empty() {
                out.push_str(" xmlns=\"");
            } else {
                out.push_str(" xmlns:");
                out.push_str(&prefix);
                out.push_str("=\"");
            }
            push_escaped_c14n_attr(out, current_uri);
            out.push('"');
            next_rendered.insert(prefix, current_uri.to_string());
        }
    }

    // Attributes sorted by (namespace_uri, local_name) per XML C14N 1.0 §2.2.
    let mut sorted_attrs: Vec<&XmlAttr> = elem.attributes.iter().collect();
    sorted_attrs.sort_by(|a, b| {
        a.namespace_uri
            .as_str()
            .cmp(b.namespace_uri.as_str())
            .then_with(|| a.local_name.as_str().cmp(b.local_name.as_str()))
    });
    for attr in sorted_attrs {
        out.push(' ');
        out.push_str(&attr.qname);
        out.push_str("=\"");
        push_escaped_c14n_attr(out, &attr.value);
        out.push('"');
    }
    out.push('>');

    for child in &elem.children {
        match child {
            XmlNode::Element(child_elem) => {
                if options.omit_node_id == Some(child_elem.node_id) {
                    continue;
                }
                c14n_elem(child_elem, options, &next_rendered, out);
            }
            XmlNode::Text(t) | XmlNode::CData(t) => push_escaped_c14n_text(out, t),
            XmlNode::Comment(c) => {
                if options.with_comments {
                    out.push_str("<!--");
                    out.push_str(c);
                    out.push_str("-->");
                }
            }
        }
    }

    out.push_str("</");
    out.push_str(&elem.qname);
    out.push('>');
}

fn push_escaped_c14n_attr(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn push_escaped_c14n_text(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

// ============================================================================
// 3. Pure-Rust X.509 PEM Certificate SPKI Extraction & Self-Signed Cert Builder
// ============================================================================

/// Public key extracted strictly from an operator-configured X.509 PEM certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertPublicKey {
    /// RSA public key (DER-encoded PKCS#1 `RSAPublicKey`).
    Rsa { pkcs1_der: Vec<u8> },
    /// ECDSA P-256 uncompressed SEC1 point.
    EcdsaP256 { point: Vec<u8> },
    /// ECDSA P-384 uncompressed SEC1 point.
    EcdsaP384 { point: Vec<u8> },
    /// ECDSA P-521 uncompressed SEC1 point.
    EcdsaP521 { point: Vec<u8> },
    /// Ed25519 32-byte public key.
    Ed25519 { public_key: Vec<u8> },
}

const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_SECP384R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_SECP521R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x23];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

/// Extracts the public key from an X.509 certificate in PEM format (or raw base64 DER).
pub fn extract_public_key_from_pem_cert(pem_or_b64: &str) -> Result<CertPublicKey, AuthError> {
    let der = decode_pem_certificate_der(pem_or_b64)?;
    extract_public_key_from_der_cert(&der)
}

/// Extracts the public key from a DER-encoded X.509 certificate (used for SAML
/// IdP certs and WebAuthn `x5c` attestation certificates, #13891).
pub fn extract_public_key_from_der_cert(der: &[u8]) -> Result<CertPublicKey, AuthError> {
    let mut pos = 0;
    let (cert_tag, cert_body) = read_der_tlv(der, &mut pos)?;
    if cert_tag != 0x30 {
        return Err(AuthError::BadData(
            "Invalid X.509 certificate: outer tag is not SEQUENCE.".to_string(),
        ));
    }

    let mut cpos = 0;
    let (tbs_tag, tbs_body) = read_der_tlv(cert_body, &mut cpos)?;
    if tbs_tag != 0x30 {
        return Err(AuthError::BadData(
            "Invalid X.509 certificate: TBSCertificate is not SEQUENCE.".to_string(),
        ));
    }

    let mut tpos = 0;
    // Optional [0] EXPLICIT version
    if tbs_body.get(tpos) == Some(&0xa0) {
        let _ = read_der_tlv(tbs_body, &mut tpos)?;
    }
    // Skip: serialNumber, signature, issuer, validity, subject (5 fields)
    for _ in 0..5 {
        let _ = read_der_tlv(tbs_body, &mut tpos)?;
    }
    let (spki_tag, spki_body) = read_der_tlv(tbs_body, &mut tpos)?;
    if spki_tag != 0x30 {
        return Err(AuthError::BadData(
            "Invalid X.509 certificate: missing SubjectPublicKeyInfo.".to_string(),
        ));
    }

    let mut spos = 0;
    let (alg_tag, alg_body) = read_der_tlv(spki_body, &mut spos)?;
    if alg_tag != 0x30 {
        return Err(AuthError::BadData(
            "Invalid X.509 SubjectPublicKeyInfo AlgorithmIdentifier.".to_string(),
        ));
    }
    let (bit_tag, bit_body) = read_der_tlv(spki_body, &mut spos)?;
    if bit_tag != 0x03 || bit_body.is_empty() || bit_body[0] != 0x00 {
        return Err(AuthError::BadData(
            "Invalid X.509 subjectPublicKey BIT STRING.".to_string(),
        ));
    }
    let key_bytes = &bit_body[1..];

    let mut apos = 0;
    let (oid_tag, alg_oid) = read_der_tlv(alg_body, &mut apos)?;
    if oid_tag != 0x06 {
        return Err(AuthError::BadData(
            "Invalid X.509 public key algorithm OID.".to_string(),
        ));
    }

    if alg_oid == OID_RSA_ENCRYPTION {
        return Ok(CertPublicKey::Rsa {
            pkcs1_der: key_bytes.to_vec(),
        });
    }
    if alg_oid == OID_EC_PUBLIC_KEY {
        let (curve_tag, curve_oid) = read_der_tlv(alg_body, &mut apos)?;
        if curve_tag != 0x06 {
            return Err(AuthError::BadData(
                "Invalid EC curve parameter in X.509 certificate.".to_string(),
            ));
        }
        if curve_oid == OID_PRIME256V1 {
            return Ok(CertPublicKey::EcdsaP256 {
                point: key_bytes.to_vec(),
            });
        }
        if curve_oid == OID_SECP384R1 {
            return Ok(CertPublicKey::EcdsaP384 {
                point: key_bytes.to_vec(),
            });
        }
        if curve_oid == OID_SECP521R1 {
            return Ok(CertPublicKey::EcdsaP521 {
                point: key_bytes.to_vec(),
            });
        }
    }
    if alg_oid == OID_ED25519 {
        return Ok(CertPublicKey::Ed25519 {
            public_key: key_bytes.to_vec(),
        });
    }

    Err(AuthError::BadData(
        "Unsupported public key algorithm in X.509 certificate.".to_string(),
    ))
}

/// Decodes PEM certificate body (with or without `-----BEGIN CERTIFICATE-----` headers) to DER.
/// When multiple PEM blocks are present (e.g. certificate chain), takes only the first block
/// just like Node's crypto (`#14488` Finding 14).
pub fn decode_pem_certificate_der(pem_or_b64: &str) -> Result<Vec<u8>, AuthError> {
    let mut in_block = false;
    let mut saw_begin = false;
    let mut first_block = String::new();
    for raw_line in pem_or_b64.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("-----BEGIN ") {
            if saw_begin {
                break;
            }
            saw_begin = true;
            in_block = true;
            continue;
        }
        if line.starts_with("-----END ") {
            if in_block {
                break;
            }
            continue;
        }
        if !saw_begin || in_block {
            first_block.push_str(line);
        }
    }
    if first_block.is_empty() {
        return Err(AuthError::BadData(
            "Public Certificate not found".to_string(),
        ));
    }
    STANDARD
        .decode(first_block)
        .map_err(|_| AuthError::BadData("Invalid X.509 certificate base64 encoding.".to_string()))
}

fn read_der_tlv<'a>(data: &'a [u8], pos: &mut usize) -> Result<(u8, &'a [u8]), AuthError> {
    let tag = *data
        .get(*pos)
        .ok_or_else(|| AuthError::BadData("Truncated DER TLV tag.".to_string()))?;
    *pos += 1;
    let len_byte = *data
        .get(*pos)
        .ok_or_else(|| AuthError::BadData("Truncated DER TLV length.".to_string()))?;
    *pos += 1;
    let len = if len_byte < 0x80 {
        usize::from(len_byte)
    } else {
        let count = usize::from(len_byte & 0x7f);
        if count == 0 || count > 4 {
            return Err(AuthError::BadData(
                "Invalid DER length encoding.".to_string(),
            ));
        }
        let mut acc = 0usize;
        for _ in 0..count {
            let b = *data
                .get(*pos)
                .ok_or_else(|| AuthError::BadData("Truncated DER long length.".to_string()))?;
            *pos += 1;
            acc = (acc << 8) | usize::from(b);
        }
        acc
    };
    let slice = data
        .get(*pos..)
        .and_then(|rest| rest.get(..len))
        .ok_or_else(|| AuthError::BadData("Truncated DER TLV value.".to_string()))?;
    *pos += len;
    Ok((tag, slice))
}

/// An RSASSA-PKCS1-v1_5 SHA-256 signature of `message` (`rsa-sha256`). aws-lc
/// refuses only a buffer of another length than the key's modulus, which this
/// is not, so the error is built up front rather than in a branch that never runs.
pub(crate) fn rsa_sha256_signature(
    key_pair: &RsaKeyPair,
    message: &[u8],
) -> Result<Vec<u8>, AuthError> {
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            message,
            &mut signature,
        )
        .ok()
        .ok_or(AuthError::Internal(
            "RSA-SHA256 signing failed.".to_string(),
        ))?;
    Ok(signature)
}

/// Builds a standards-compliant self-signed X.509 v3 PEM certificate for an `RsaKeyPair`.
pub fn build_self_signed_rsa_x509_pem(
    key_pair: &RsaKeyPair,
    common_name: &str,
) -> Result<String, AuthError> {
    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + body.len());
        out.push(tag);
        if body.len() < 0x80 {
            out.push(body.len() as u8);
        } else if body.len() <= 0xff {
            out.push(0x81);
            out.push(body.len() as u8);
        } else {
            out.push(0x82);
            out.push(((body.len() >> 8) & 0xff) as u8);
            out.push((body.len() & 0xff) as u8);
        }
        out.extend_from_slice(body);
        out
    }

    // sha256WithRSAEncryption OID: 1.2.840.113549.1.1.11
    const OID_SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
    // commonName OID: 2.5.4.3
    const OID_CN: &[u8] = &[0x55, 0x04, 0x03];

    let sig_alg = {
        let mut b = tlv(0x06, OID_SHA256_WITH_RSA);
        b.extend_from_slice(&[0x05, 0x00]); // NULL
        tlv(0x30, &b)
    };
    let name = {
        let mut atv = tlv(0x06, OID_CN);
        atv.extend_from_slice(&tlv(0x0c, common_name.as_bytes())); // UTF8String
        let rdn = tlv(0x31, &tlv(0x30, &atv));
        tlv(0x30, &rdn)
    };
    let validity = {
        let mut b = tlv(0x17, b"250101000000Z");
        b.extend_from_slice(&tlv(0x17, b"350101000000Z"));
        tlv(0x30, &b)
    };
    let spki = {
        let mut alg = tlv(0x06, OID_RSA_ENCRYPTION);
        alg.extend_from_slice(&[0x05, 0x00]);
        let mut bit_val = Vec::with_capacity(1 + key_pair.public_key().as_ref().len());
        bit_val.push(0x00);
        bit_val.extend_from_slice(key_pair.public_key().as_ref());
        let mut body = tlv(0x30, &alg);
        body.extend_from_slice(&tlv(0x03, &bit_val));
        tlv(0x30, &body)
    };

    let mut tbs_body = Vec::new();
    tbs_body.extend_from_slice(&tlv(0xa0, &tlv(0x02, &[0x02]))); // v3
    tbs_body.extend_from_slice(&tlv(0x02, &[0x01])); // serial 1
    tbs_body.extend_from_slice(&sig_alg);
    tbs_body.extend_from_slice(&name); // issuer
    tbs_body.extend_from_slice(&validity);
    tbs_body.extend_from_slice(&name); // subject
    tbs_body.extend_from_slice(&spki);
    let tbs = tlv(0x30, &tbs_body);

    let sig_bytes = rsa_sha256_signature(key_pair, &tbs)?;

    let mut sig_bit_val = Vec::with_capacity(1 + sig_bytes.len());
    sig_bit_val.push(0x00);
    sig_bit_val.extend_from_slice(&sig_bytes);

    let mut cert_body = tbs;
    cert_body.extend_from_slice(&sig_alg);
    cert_body.extend_from_slice(&tlv(0x03, &sig_bit_val));
    let cert_der = tlv(0x30, &cert_body);

    let b64 = STANDARD.encode(cert_der);
    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    // Base64 is ASCII, so each line is text.
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(&String::from_utf8_lossy(chunk));
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----");
    Ok(pem)
}

// ============================================================================
// 4. XML-DSig Signature Verification & Enveloped RSA-SHA256 Signer
// ============================================================================

/// A verified `<ds:Reference>` target plus the exact canonical XML bytes that were hashed.
#[derive(Debug, Clone)]
pub struct VerifiedReference {
    /// `node_id` of the resolved target element in the parsed document.
    pub target_node_id: usize,
    /// Exact canonical XML bytes that matched `<ds:DigestValue>`.
    pub canonical_xml: String,
}

/// Algorithm policy enforced during XML-DSig and SAML Redirect signature verification.
///
/// By default, legacy SHA-1 signatures and SHA-1 digests are rejected. A saved provider's are
/// taken ([`Self::of_a_saved_provider`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct XmlDsigAlgorithmPolicy {
    /// Whether `SIG_RSA_SHA1` is permitted.
    pub allow_sha1_signature: bool,
    /// Whether `DIGEST_SHA1` is permitted.
    pub allow_sha1_digest: bool,
}

impl XmlDsigAlgorithmPolicy {
    /// What a saved SAML provider may sign with: SHA-1 too. The provider's own `signatureMethod`
    /// and `digestMethod` do not narrow it: nothing compared them with what the provider signs
    /// with, so a sign-in that has always worked would stop where the two differ.
    pub fn of_a_saved_provider() -> Self {
        Self {
            allow_sha1_signature: true,
            allow_sha1_digest: true,
        }
    }
}

/// Verifies a single `<ds:Signature>` element strictly against `pem_cert` (ignoring any `<KeyInfo>`)
/// using the default policy (SHA-256 and up).
///
/// Returns every verified `<ds:Reference>` (its `target_node_id` and exact canonical signed XML bytes).
#[cfg(any(test, feature = "testing"))]
pub fn verify_xml_signature(
    doc_root: &XmlElement,
    signature_elem: &XmlElement,
    pem_cert: &str,
) -> Result<Vec<VerifiedReference>, AuthError> {
    verify_xml_signature_with_policy(
        doc_root,
        signature_elem,
        pem_cert,
        XmlDsigAlgorithmPolicy::default(),
    )
}

/// Verifies a single `<ds:Signature>` element strictly against `pem_cert` (ignoring any `<KeyInfo>`)
/// enforcing `policy`.
///
/// Returns every verified `<ds:Reference>` (its `target_node_id` and exact canonical signed XML bytes).
pub fn verify_xml_signature_with_policy(
    doc_root: &XmlElement,
    signature_elem: &XmlElement,
    pem_cert: &str,
    policy: XmlDsigAlgorithmPolicy,
) -> Result<Vec<VerifiedReference>, AuthError> {
    let pub_key = extract_public_key_from_pem_cert(pem_cert)?;

    let signed_infos = signature_elem.direct_children_ns(XMLDSIG_NS, "SignedInfo");
    if signed_infos.len() != 1 {
        return Err(AuthError::BadData(
            "XML Signature must contain exactly one SignedInfo element.".to_string(),
        ));
    }
    let signed_info = signed_infos[0];

    let sig_values = signature_elem.direct_children_ns(XMLDSIG_NS, "SignatureValue");
    if sig_values.len() != 1 {
        return Err(AuthError::BadData(
            "XML Signature must contain exactly one SignatureValue element.".to_string(),
        ));
    }
    let sig_value_b64: String = sig_values[0]
        .strict_plain_text()?
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let sig_bytes = STANDARD
        .decode(&sig_value_b64)
        .map_err(|_| AuthError::BadData("Invalid SignatureValue base64.".to_string()))?;

    let c14n_methods = signed_info.direct_children_ns(XMLDSIG_NS, "CanonicalizationMethod");
    if c14n_methods.len() != 1 {
        return Err(AuthError::BadData(
            "SignedInfo must contain exactly one CanonicalizationMethod.".to_string(),
        ));
    }
    let signed_info_c14n_opts = parse_c14n_method(c14n_methods[0])?;

    let sig_methods = signed_info.direct_children_ns(XMLDSIG_NS, "SignatureMethod");
    if sig_methods.len() != 1 {
        return Err(AuthError::BadData(
            "SignedInfo must contain exactly one SignatureMethod.".to_string(),
        ));
    }
    let sig_alg_uri = sig_methods[0]
        .attr("Algorithm")
        .ok_or_else(|| AuthError::BadData("SignatureMethod missing Algorithm.".to_string()))?;

    // Verify cryptographic signature over canonicalized <ds:SignedInfo>
    let canonical_signed_info = canonicalize_xml(signed_info, &signed_info_c14n_opts);
    verify_signature_bytes_with_policy(
        &pub_key,
        sig_alg_uri,
        canonical_signed_info.as_bytes(),
        &sig_bytes,
        policy.allow_sha1_signature,
    )?;

    // Verify EVERY <ds:Reference> in <ds:SignedInfo>
    let references = signed_info.direct_children_ns(XMLDSIG_NS, "Reference");
    if references.is_empty() {
        return Err(AuthError::BadData(
            "SignedInfo contains no Reference elements.".to_string(),
        ));
    }

    let mut verified_refs = Vec::with_capacity(references.len());
    for reference in references {
        let uri = reference.attr("URI").unwrap_or("");
        let target = resolve_reference_uri(doc_root, uri)?;

        let (has_enveloped, ref_c14n_opts) = parse_reference_transforms(reference)?;
        let c14n_opts = C14nOptions {
            omit_node_id: if has_enveloped {
                Some(signature_elem.node_id)
            } else {
                None
            },
            ..ref_c14n_opts
        };

        let canonical_target = canonicalize_xml(target, &c14n_opts);

        let digest_methods = reference.direct_children_ns(XMLDSIG_NS, "DigestMethod");
        let digest_values = reference.direct_children_ns(XMLDSIG_NS, "DigestValue");
        if digest_methods.len() != 1 || digest_values.len() != 1 {
            return Err(AuthError::BadData(
                "Reference must have exactly one DigestMethod and one DigestValue.".to_string(),
            ));
        }
        let digest_alg = digest_methods[0]
            .attr("Algorithm")
            .ok_or_else(|| AuthError::BadData("DigestMethod missing Algorithm.".to_string()))?;
        let expected_digest_b64: String = digest_values[0]
            .strict_plain_text()?
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let expected_digest = STANDARD
            .decode(&expected_digest_b64)
            .map_err(|_| AuthError::BadData("Invalid DigestValue base64.".to_string()))?;

        let computed_digest = compute_digest_with_policy(
            digest_alg,
            canonical_target.as_bytes(),
            policy.allow_sha1_digest,
        )?;
        if computed_digest.len() != expected_digest.len()
            || !bool::from(computed_digest.ct_eq(&expected_digest))
        {
            return Err(AuthError::BadData(
                "XML-DSig Reference DigestValue mismatch.".to_string(),
            ));
        }

        verified_refs.push(VerifiedReference {
            target_node_id: target.node_id,
            canonical_xml: canonical_target,
        });
    }

    Ok(verified_refs)
}

/// Verifies a raw signature over `message` against `pub_key` and an XML-DSig `Algorithm` URI
/// using the default policy (rejecting SHA-1).
#[cfg(any(test, feature = "testing"))]
pub fn verify_signature_bytes(
    pub_key: &CertPublicKey,
    alg_uri: &str,
    message: &[u8],
    signature: &[u8],
) -> Result<(), AuthError> {
    verify_signature_bytes_with_policy(pub_key, alg_uri, message, signature, false)
}

/// Verifies a raw signature over `message` against `pub_key` and an XML-DSig `Algorithm` URI.
/// Legacy `SIG_RSA_SHA1` is rejected unless `allow_sha1` is `true`. What is weak and taken all the
/// same, SHA-1 or an RSA key under 2048 bits, is said in the log.
pub fn verify_signature_bytes_with_policy(
    pub_key: &CertPublicKey,
    alg_uri: &str,
    message: &[u8],
    signature: &[u8],
    allow_sha1: bool,
) -> Result<(), AuthError> {
    if let CertPublicKey::Rsa { pkcs1_der } = pub_key {
        // A key of 2048 bits takes 256 bytes for its modulus alone.
        if pkcs1_der.len() < 256 {
            tracing::warn!(
                "A SAML identity provider signs with an RSA key of fewer than 2048 bits, which can be broken. Give it a new certificate."
            );
        }
        if allow_sha1 && alg_uri == SIG_RSA_SHA1 {
            tracing::warn!(
                "A SAML identity provider signs with SHA-1, which is out of date. Set it to sign with SHA-256."
            );
        }
    }
    let ok = match (pub_key, alg_uri) {
        (CertPublicKey::Rsa { pkcs1_der }, SIG_RSA_SHA1) => {
            if !allow_sha1 {
                return Err(AuthError::BadData(
                    "Legacy SHA-1 SAML signatures are not permitted.".to_string(),
                ));
            }
            UnparsedPublicKey::new(&RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY, pkcs1_der)
                .verify(message, signature)
                .is_ok()
        }
        (CertPublicKey::Rsa { pkcs1_der }, SIG_RSA_SHA256) => {
            UnparsedPublicKey::new(&RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY, pkcs1_der)
                .verify(message, signature)
                .is_ok()
        }
        (CertPublicKey::Rsa { pkcs1_der }, SIG_RSA_SHA384) => {
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA384, pkcs1_der)
                .verify(message, signature)
                .is_ok()
        }
        (CertPublicKey::Rsa { pkcs1_der }, SIG_RSA_SHA512) => {
            UnparsedPublicKey::new(&RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY, pkcs1_der)
                .verify(message, signature)
                .is_ok()
        }
        (CertPublicKey::EcdsaP256 { point }, SIG_ECDSA_SHA256) => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
                .verify(message, signature)
                .is_ok()
                || UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
                    .verify(message, signature)
                    .is_ok()
        }
        (CertPublicKey::EcdsaP384 { point }, SIG_ECDSA_SHA384) => {
            UnparsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, point)
                .verify(message, signature)
                .is_ok()
                || UnparsedPublicKey::new(&ECDSA_P384_SHA384_ASN1, point)
                    .verify(message, signature)
                    .is_ok()
        }
        (CertPublicKey::EcdsaP521 { point }, SIG_ECDSA_SHA512) => {
            UnparsedPublicKey::new(&ECDSA_P521_SHA512_FIXED, point)
                .verify(message, signature)
                .is_ok()
                || UnparsedPublicKey::new(&ECDSA_P521_SHA512_ASN1, point)
                    .verify(message, signature)
                    .is_ok()
        }
        _ => {
            return Err(AuthError::BadData(format!(
                "Unsupported or mismatched XML-DSig SignatureMethod '{alg_uri}'."
            )))
        }
    };
    if ok {
        Ok(())
    } else {
        Err(AuthError::BadData(
            "Signature is not valid or Public Certificate configured with this SSO provider is not valid"
                .to_string(),
        ))
    }
}

fn resolve_reference_uri<'a>(
    doc_root: &'a XmlElement,
    uri: &str,
) -> Result<&'a XmlElement, AuthError> {
    if uri.is_empty() {
        return Ok(doc_root);
    }
    let Some(target_id) = uri.strip_prefix('#') else {
        return Err(AuthError::BadData(format!(
            "Unsupported external XML-DSig Reference URI '{uri}'."
        )));
    };
    if target_id.is_empty() {
        return Err(AuthError::BadData(
            "Empty fragment in XML-DSig Reference URI.".to_string(),
        ));
    }
    let mut matches = Vec::new();
    doc_root.find_all(&|e| e.id_attr() == Some(target_id), &mut matches);
    if matches.len() != 1 {
        return Err(AuthError::BadData(format!(
            "XML-DSig Reference '#{target_id}' resolved to {} elements (must be exactly 1).",
            matches.len()
        )));
    }
    Ok(matches[0])
}

fn parse_c14n_method(elem: &XmlElement) -> Result<C14nOptions, AuthError> {
    let alg = elem.attr("Algorithm").ok_or_else(|| {
        AuthError::BadData("CanonicalizationMethod missing Algorithm.".to_string())
    })?;
    let inclusive_prefixes = extract_inclusive_prefixes(elem);
    match alg {
        EXC_C14N_URI => Ok(C14nOptions {
            exclusive: true,
            with_comments: false,
            inclusive_prefixes,
            omit_node_id: None,
        }),
        EXC_C14N_WITH_COMMENTS_URI => Ok(C14nOptions {
            exclusive: true,
            with_comments: true,
            inclusive_prefixes,
            omit_node_id: None,
        }),
        C14N_URI => Ok(C14nOptions {
            exclusive: false,
            with_comments: false,
            inclusive_prefixes: Vec::new(),
            omit_node_id: None,
        }),
        C14N_WITH_COMMENTS_URI => Ok(C14nOptions {
            exclusive: false,
            with_comments: true,
            inclusive_prefixes: Vec::new(),
            omit_node_id: None,
        }),
        _ => Err(AuthError::BadData(format!(
            "Unsupported XML canonicalization algorithm '{alg}'."
        ))),
    }
}

fn parse_reference_transforms(reference: &XmlElement) -> Result<(bool, C14nOptions), AuthError> {
    let mut has_enveloped = false;
    // Matches xml-crypto 6.1.2 (`lib/signed-xml.js:573-576`): when a Reference specifies only
    // the enveloped transform (and no explicit canonicalization transform), inclusive C14N is used (#14488 #14).
    let mut c14n = C14nOptions {
        exclusive: false,
        with_comments: false,
        inclusive_prefixes: Vec::new(),
        omit_node_id: None,
    };

    let transforms_containers = reference.direct_children_ns(XMLDSIG_NS, "Transforms");
    if transforms_containers.len() > 1 {
        return Err(AuthError::BadData(
            "Reference must not contain multiple Transforms elements.".to_string(),
        ));
    }
    if let Some(container) = transforms_containers.first() {
        for transform in container.direct_children_ns(XMLDSIG_NS, "Transform") {
            let alg = transform
                .attr("Algorithm")
                .ok_or_else(|| AuthError::BadData("Transform missing Algorithm.".to_string()))?;
            match alg {
                ENVELOPED_SIGNATURE_URI => {
                    has_enveloped = true;
                }
                EXC_C14N_URI | EXC_C14N_WITH_COMMENTS_URI | C14N_URI | C14N_WITH_COMMENTS_URI => {
                    c14n = parse_c14n_method(transform)?;
                }
                _ => {
                    return Err(AuthError::BadData(format!(
                        "Unsupported XML-DSig Transform algorithm '{alg}'."
                    )));
                }
            }
        }
    }
    Ok((has_enveloped, c14n))
}

fn extract_inclusive_prefixes(elem: &XmlElement) -> Vec<String> {
    for child in elem.child_elements() {
        if child.local_name == "InclusiveNamespaces" {
            if let Some(list) = child.attr("PrefixList") {
                return list
                    .split_whitespace()
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
fn compute_digest(alg_uri: &str, data: &[u8]) -> Result<Vec<u8>, AuthError> {
    compute_digest_with_policy(alg_uri, data, false)
}

fn compute_digest_with_policy(
    alg_uri: &str,
    data: &[u8],
    allow_sha1: bool,
) -> Result<Vec<u8>, AuthError> {
    match alg_uri {
        DIGEST_SHA1 => {
            if !allow_sha1 {
                return Err(AuthError::BadData(
                    "Legacy SHA-1 XML-DSig digests are not permitted.".to_string(),
                ));
            }
            Ok(Sha1::digest(data).to_vec())
        }
        DIGEST_SHA256 => Ok(Sha256::digest(data).to_vec()),
        DIGEST_SHA384 => Ok(Sha384::digest(data).to_vec()),
        DIGEST_SHA512 => Ok(Sha512::digest(data).to_vec()),
        _ => Err(AuthError::BadData(format!(
            "Unsupported XML-DSig DigestMethod '{alg_uri}'."
        ))),
    }
}

/// Builds a `<ds:Signature>` XML element with RSA-SHA256 + Exclusive C14N + Enveloped Signature
/// covering the element identified by `target_id` inside `xml` (used for SAML POST/IdP fixtures).
#[cfg(any(test, feature = "testing"))]
pub fn build_enveloped_rsa_sha256_signature_xml(
    xml: &str,
    target_id: &str,
    key_pair: &RsaKeyPair,
    embedded_cert_b64: Option<&str>,
) -> Result<String, AuthError> {
    let doc = parse_xml_strict(xml)?;
    let target = resolve_reference_uri(&doc, &format!("#{target_id}"))?;
    let c14n_opts = C14nOptions {
        exclusive: true,
        with_comments: false,
        inclusive_prefixes: Vec::new(),
        omit_node_id: None,
    };
    let canonical_target = canonicalize_xml(target, &c14n_opts);
    let digest_b64 = STANDARD.encode(Sha256::digest(canonical_target.as_bytes()));

    let signed_info_xml = format!(
        r##"<ds:SignedInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"></ds:CanonicalizationMethod><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"></ds:SignatureMethod><ds:Reference URI="#{target_id}"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"></ds:Transform><ds:Transform Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"></ds:DigestMethod><ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference></ds:SignedInfo>"##
    );
    let signed_info_dom = parse_xml_strict(&signed_info_xml)?;
    let canonical_si = canonicalize_xml(&signed_info_dom, &c14n_opts);

    let sig_b64 = STANDARD.encode(rsa_sha256_signature(key_pair, canonical_si.as_bytes())?);

    let key_info = match embedded_cert_b64 {
        Some(cert) => format!(
            "<ds:KeyInfo><ds:X509Data><ds:X509Certificate>{cert}</ds:X509Certificate></ds:X509Data></ds:KeyInfo>"
        ),
        None => String::new(),
    };

    Ok(format!(
        r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">{signed_info_xml}<ds:SignatureValue>{sig_b64}</ds:SignatureValue>{key_info}</ds:Signature>"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::rsa::KeySize;

    /// A certificate with an RSA key of 1024 bits, whose private key nobody kept.
    const CERTIFICATE_OF_1024_BITS: &str = "-----BEGIN CERTIFICATE-----\nMIICEDCCAXmgAwIBAgIUGmhWbVyYp9nTZAcRpSA3whOm7CAwDQYJKoZIhvcNAQEL\nBQAwGjEYMBYGA1UEAwwPb2xkLmV4YW1wbGUuY29tMB4XDTI2MTIzMTA5Mjg0MVoX\nDTM2MTIyODA5Mjg0MVowGjEYMBYGA1UEAwwPb2xkLmV4YW1wbGUuY29tMIGfMA0G\nCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDCMXN/BRIRVvNtUa85FAGYEXZoV4DN2kzM\niFMXYvDqvFbmTlKsIvXPg/vN4y+R6hxpGAzuTdJmMSU6JcP9JIM6uql7bJkqBvjE\no2BfZLW54+lmC95mFZ+t/TbQ7ftzE0oNGbdS7JGqJlrJCVQ/r8TRca1vx6tBcXLs\n8ftDF7jRyQIDAQABo1MwUTAdBgNVHQ4EFgQUJlmjiUbn6bAAknTyLItZcG1Eh5Ew\nHwYDVR0jBBgwFoAUJlmjiUbn6bAAknTyLItZcG1Eh5EwDwYDVR0TAQH/BAUwAwEB\n/zANBgkqhkiG9w0BAQsFAAOBgQAH6rX7fbP0PpFlcDBe+dQRCVVlJqDtkPUzskzq\nAAhN87boKS/ki3yIRx2c0rkPOilWcKg6nSAqJNIINv/VIa5XOPtPkExKe+pOjDZs\nmhs919j/znVWENO7GSM/FedaPv4bT1jmWfmUHmorlZeKS1IO4sn8oP76k9pShBgN\nxU5uwg==\n-----END CERTIFICATE-----";
    /// `old`, signed with it and SHA-256.
    const SIGNED_WITH_1024_BITS: &str = "E1o6m5j+u2OtF9Fg2P4PTu7gFToFkFj2kUg23v3do0lui2Kkc5Osjx2T82K76m81AKdL0QGgb3VoJ+l3i0LV5RrwyeyO4t9cPWSJiIJ4TFcv3mh2Vk3vw3pnSB8hnRtG0E4ZoocGc7MsWGEYcyEsjwi4I4iJxuN+EAtg26MJbmE=";

    impl XmlElement {
        /// Returns concatenated text content across direct `XmlNode::Text` children.
        fn text_content(&self) -> String {
            let mut out = String::new();
            for node in &self.children {
                if let XmlNode::Text(t) = node {
                    out.push_str(t);
                }
            }
            out
        }
    }

    #[test]
    fn strict_xml_parser_rejects_doctype_entity_and_pi() -> Result<(), Box<dyn std::error::Error>> {
        assert!(parse_xml_strict("").is_err());
        assert!(parse_xml_strict("<!DOCTYPE foo [<!ENTITY xxe \"boom\">]><a/>").is_err());
        assert!(parse_xml_strict("<?xml version=\"1.0\"?><?evil pi?><a/>").is_err());
        assert!(parse_xml_strict("<a><?p not-an-?>admin</a>").is_err());
        assert!(parse_xml_strict("<a id=\"1\" id=\"2\"/>").is_err());
        assert!(parse_xml_strict("<a><b></a>").is_err());
        assert!(parse_xml_strict("<a/><b/>").is_err());

        let doc = parse_xml_strict(
            r#"<?xml version="1.0" encoding="UTF-8"?><ns:Root xmlns:ns="urn:test" b="2" a="1"><ns:Val>ok</ns:Val><ns:Bad>a<!--split-->b</ns:Bad></ns:Root>"#,
        )?;
        assert_eq!(doc.local_name, "Root");
        let val = doc.direct_children_ns("urn:test", "Val")[0];
        assert_eq!(val.strict_plain_text()?, "ok");
        let bad = doc.direct_children_ns("urn:test", "Bad")[0];
        assert!(bad.strict_plain_text().is_err());

        // Exclusive C14N sorts attributes and renders namespaces canonically
        let c14n = canonicalize_xml(
            &doc,
            &C14nOptions {
                exclusive: true,
                with_comments: false,
                inclusive_prefixes: Vec::new(),
                omit_node_id: None,
            },
        );
        assert_eq!(
            c14n,
            r#"<ns:Root xmlns:ns="urn:test" a="1" b="2"><ns:Val>ok</ns:Val><ns:Bad>ab</ns:Bad></ns:Root>"#
        );
        Ok(())
    }

    #[test]
    fn rsa_self_signed_cert_and_enveloped_xml_dsig_roundtrip(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let pem = build_self_signed_rsa_x509_pem(&kp, "test-idp.example.com")?;
        assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"));

        let base_xml = r#"<saml:Assertion xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion" ID="_assert1"><saml:Issuer>https://idp.example.com</saml:Issuer></saml:Assertion>"#;
        let sig_xml = build_enveloped_rsa_sha256_signature_xml(base_xml, "_assert1", &kp, None)?;
        let signed_xml =
            base_xml.replace("</saml:Assertion>", &format!("{sig_xml}</saml:Assertion>"));

        let doc = parse_xml_strict(&signed_xml)?;
        let sig_elem = doc.direct_children_ns(XMLDSIG_NS, "Signature")[0];
        let verified = verify_xml_signature(&doc, sig_elem, &pem)?;
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].target_node_id, doc.node_id);

        // Wrong certificate fails even if embedded KeyInfo matches!
        let other_kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let other_pem = build_self_signed_rsa_x509_pem(&other_kp, "evil-idp.example.com")?;
        assert!(verify_xml_signature(&doc, sig_elem, &other_pem).is_err());

        // Tampered content fails digest check!
        let tampered = signed_xml.replace("https://idp.example.com", "https://evil.example.com");
        let tampered_doc = parse_xml_strict(&tampered)?;
        let tampered_sig = tampered_doc.direct_children_ns(XMLDSIG_NS, "Signature")[0];
        assert!(verify_xml_signature(&tampered_doc, tampered_sig, &pem).is_err());
        Ok(())
    }

    #[test]
    fn xml_dsig_c14n_modes_ecdsa_certs_digests_and_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use aws_lc_rs::signature::{
            EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING,
            ECDSA_P521_SHA512_FIXED_SIGNING, RSA_PKCS1_SHA384, RSA_PKCS1_SHA512,
        };

        // C14N: Inclusive, WithComments, InclusiveNamespaces PrefixList, attribute/text escapes, CDATA
        let complex = r#"<?xml version="1.0"?><a:Root xmlns:a="urn:a" xmlns:b="urn:b" xmlns="urn:def" attr="x&amp;&lt;&quot;&#x9;&#xA;&#xD;"><a:Child><![CDATA[hi & <there>]]><!-- keep -->text&#xD;&#xA;end&#xD;</a:Child></a:Root>"#;
        let dom = parse_xml_strict(complex)?;
        assert!(dom
            .child_elements()
            .next()
            .ok_or("child")?
            .strict_plain_text()
            .is_err());
        assert_eq!(dom.text_content(), "");

        let exc_inc = canonicalize_xml(
            &dom,
            &C14nOptions {
                exclusive: true,
                with_comments: true,
                inclusive_prefixes: vec!["#default".to_string(), "b".to_string()],
                omit_node_id: None,
            },
        );
        assert!(exc_inc.contains("xmlns:b=\"urn:b\""));
        assert!(exc_inc.contains("<!-- keep -->"));
        assert!(exc_inc.contains("hi &amp; &lt;there&gt;"));

        let incl = canonicalize_xml(
            &dom,
            &C14nOptions {
                exclusive: false,
                with_comments: false,
                inclusive_prefixes: vec![],
                omit_node_id: None,
            },
        );
        assert!(incl.contains("xmlns=\"urn:def\""));
        assert!(!incl.contains("<!-- keep -->"));

        // Parser edge errors: second decl, deep nesting, unbound prefix, text outside root, CDATA outside root, unclosed tag
        assert!(parse_xml_strict("<?xml version=\"1.0\"?><?xml version=\"1.0\"?><a/>").is_err());
        assert!(parse_xml_strict("junk<a/>").is_err());
        assert!(parse_xml_strict("<![CDATA[x]]><a/>").is_err());
        assert!(parse_xml_strict("<p:a/>").is_err());
        assert!(parse_xml_strict("<a xmlns:=\"urn:x\"/>").is_err());
        assert!(parse_xml_strict("<a p:x=\"1\"/>").is_err());
        assert!(parse_xml_strict("<a>").is_err());
        let mut deep = String::new();
        for _ in 0..70 {
            deep.push_str("<a>");
        }
        assert!(parse_xml_strict(&deep).is_err());

        // Digest algorithms: SHA1 rejected by default, allowed when explicitly configured; SHA256/384/512 accepted
        assert!(compute_digest(DIGEST_SHA1, b"abc").is_err());
        assert_eq!(
            compute_digest_with_policy(DIGEST_SHA1, b"abc", true)?.len(),
            20
        );
        assert_eq!(compute_digest(DIGEST_SHA256, b"abc")?.len(), 32);
        assert_eq!(compute_digest(DIGEST_SHA384, b"abc")?.len(), 48);
        assert_eq!(compute_digest(DIGEST_SHA512, b"abc")?.len(), 64);
        assert!(compute_digest("urn:md5", b"abc").is_err());

        // RSA SHA384 / SHA512 signature verification
        let kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let pem = build_self_signed_rsa_x509_pem(&kp, "rsa.example.com")?;
        let pub_key = extract_public_key_from_pem_cert(&pem)?;
        let rng = SystemRandom::new();
        for (alg, enc) in [
            (SIG_RSA_SHA384, &RSA_PKCS1_SHA384),
            (SIG_RSA_SHA512, &RSA_PKCS1_SHA512),
        ] {
            let mut sig = vec![0u8; kp.public_modulus_len()];
            kp.sign(enc, &rng, b"payload", &mut sig)?;
            verify_signature_bytes(&pub_key, alg, b"payload", &sig)?;
        }
        assert!(verify_signature_bytes(&pub_key, "urn:unknown", b"payload", &[0; 4]).is_err());

        // ECDSA P-256 / P-384 / P-521 X.509 cert SPKI extraction & signature verification!
        fn build_minimal_ec_cert_pem(curve_oid: &[u8], point: &[u8]) -> String {
            fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
                let mut o = vec![tag];
                if body.len() < 0x80 {
                    o.push(body.len() as u8);
                } else {
                    o.push(0x81);
                    o.push(body.len() as u8);
                }
                o.extend_from_slice(body);
                o
            }
            let mut alg_b = tlv(0x06, OID_EC_PUBLIC_KEY);
            alg_b.extend_from_slice(&tlv(0x06, curve_oid));
            let mut bit = vec![0u8];
            bit.extend_from_slice(point);
            let mut spki_b = tlv(0x30, &alg_b);
            spki_b.extend_from_slice(&tlv(0x03, &bit));
            let mut tbs_b = Vec::new();
            tbs_b.extend_from_slice(&tlv(0x02, &[1])); // serial
            tbs_b.extend_from_slice(&tlv(0x30, &[])); // sig
            tbs_b.extend_from_slice(&tlv(0x30, &[])); // issuer
            tbs_b.extend_from_slice(&tlv(0x30, &[])); // validity
            tbs_b.extend_from_slice(&tlv(0x30, &[])); // subject
            tbs_b.extend_from_slice(&tlv(0x30, &spki_b));
            let cert = tlv(0x30, &tlv(0x30, &tbs_b));
            STANDARD.encode(cert)
        }

        let p256_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?;
        let p256_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, p256_pk8.as_ref())?;
        let p256_pub = extract_public_key_from_pem_cert(&build_minimal_ec_cert_pem(
            OID_PRIME256V1,
            p256_kp.public_key().as_ref(),
        ))?;
        let p256_sig = p256_kp.sign(&rng, b"ec-msg")?;
        verify_signature_bytes(&p256_pub, SIG_ECDSA_SHA256, b"ec-msg", p256_sig.as_ref())?;

        let p384_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, &rng)?;
        let p384_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, p384_pk8.as_ref())?;
        let p384_pub = extract_public_key_from_pem_cert(&build_minimal_ec_cert_pem(
            OID_SECP384R1,
            p384_kp.public_key().as_ref(),
        ))?;
        let p384_sig = p384_kp.sign(&rng, b"ec-msg")?;
        verify_signature_bytes(&p384_pub, SIG_ECDSA_SHA384, b"ec-msg", p384_sig.as_ref())?;

        let p521_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P521_SHA512_FIXED_SIGNING, &rng)?;
        let p521_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P521_SHA512_FIXED_SIGNING, p521_pk8.as_ref())?;
        let p521_pub = extract_public_key_from_pem_cert(&build_minimal_ec_cert_pem(
            OID_SECP521R1,
            p521_kp.public_key().as_ref(),
        ))?;
        let p521_sig = p521_kp.sign(&rng, b"ec-msg")?;
        verify_signature_bytes(&p521_pub, SIG_ECDSA_SHA512, b"ec-msg", p521_sig.as_ref())?;

        // Malformed certs & reference URIs & transforms
        assert!(extract_public_key_from_pem_cert("").is_err());
        assert!(extract_public_key_from_pem_cert("!!!").is_err());
        assert!(extract_public_key_from_pem_cert(&STANDARD.encode([0x04, 0x01, 0x00])).is_err());
        assert!(extract_public_key_from_pem_cert(&build_minimal_ec_cert_pem(
            &[0x01, 0x02],
            &[4, 1, 2]
        ))
        .is_err());

        let doc = parse_xml_strict(r#"<Root ID="r1"/>"#)?;
        assert_eq!(resolve_reference_uri(&doc, "")?.node_id, doc.node_id);
        assert!(resolve_reference_uri(&doc, "http://external").is_err());
        assert!(resolve_reference_uri(&doc, "#").is_err());
        assert!(resolve_reference_uri(&doc, "#missing").is_err());

        let c14n_elem = parse_xml_strict(
            r#"<ds:CanonicalizationMethod xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#WithComments"><ec:InclusiveNamespaces xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#" PrefixList="ds saml"/></ds:CanonicalizationMethod>"#,
        )?;
        let parsed_c14n = parse_c14n_method(&c14n_elem)?;
        assert!(parsed_c14n.with_comments);
        assert_eq!(parsed_c14n.inclusive_prefixes, vec!["ds", "saml"]);
        let c14n_inc = parse_xml_strict(
            r#"<ds:CanonicalizationMethod xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments"/>"#,
        )?;
        assert!(!parse_c14n_method(&c14n_inc)?.exclusive);
        let c14n_bad = parse_xml_strict(
            r#"<ds:CanonicalizationMethod xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Algorithm="urn:bad"/>"#,
        )?;
        assert!(parse_c14n_method(&c14n_bad).is_err());

        let bad_ref = parse_xml_strict(
            r#"<ds:Reference xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/TR/1999/REC-xslt-19991116"/></ds:Transforms></ds:Reference>"#,
        )?;
        assert!(parse_reference_transforms(&bad_ref).is_err());
        Ok(())
    }

    #[test]
    fn xml_dsig_exhaustive_parser_der_and_signature_validation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use aws_lc_rs::signature::{
            EcdsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1_SIGNING,
            ECDSA_P521_SHA512_ASN1_SIGNING,
        };

        // 1. Strict plain text rejecting child element, text_content concatenation, xml:lang attr,
        // prefixed attr C14N, \r\n attr escaping, comment outside root, multiple roots, empty at max depth
        let with_child = parse_xml_strict(
            r#"<!-- outer --><r xmlns:p="urn:p" p:k="a&#xD;&#xA;b" xml:lang="en">hi<c/>there</r>"#,
        )?;
        assert!(with_child.strict_plain_text().is_err());
        assert_eq!(with_child.text_content(), "hithere");
        let c14n_prefixed = canonicalize_xml(
            &with_child,
            &C14nOptions {
                exclusive: true,
                with_comments: false,
                inclusive_prefixes: vec!["nonexistent".to_string()],
                omit_node_id: None,
            },
        );
        assert!(c14n_prefixed.contains("xmlns:p=\"urn:p\""));
        assert!(c14n_prefixed.contains("p:k=\"a&#xD;&#xA;b\""));

        assert!(parse_xml_strict("<a></a><b></b>").is_err());
        assert!(parse_xml_strict("<a>&bogus;</a>").is_err());
        assert!(parse_xml_strict("<a k=\"&bogus;\"/>").is_err());
        assert!(parse_xml_strict("<!-- only comment -->").is_err());
        let mut deep_empty = String::new();
        for _ in 0..MAX_XML_DEPTH {
            deep_empty.push_str("<a>");
        }
        deep_empty.push_str("<leaf/>");
        assert!(parse_xml_strict(&deep_empty).is_err());

        // 2. DER TLV error paths + X.509 malformed inner tags
        assert!(read_der_tlv(&[], &mut 0).is_err());
        assert!(read_der_tlv(&[0x30], &mut 0).is_err());
        assert!(read_der_tlv(&[0x30, 0x80], &mut 0).is_err());
        assert!(read_der_tlv(&[0x30, 0x85, 1, 2, 3, 4, 5], &mut 0).is_err());
        assert!(read_der_tlv(&[0x30, 0x82, 0x01], &mut 0).is_err());
        assert!(read_der_tlv(&[0x30, 0x05, 0x01], &mut 0).is_err());

        fn wrap_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut o = vec![tag, body.len() as u8];
            o.extend_from_slice(body);
            o
        }
        // TBS not SEQUENCE
        let bad_tbs = wrap_tlv(0x30, &wrap_tlv(0x04, &[1]));
        assert!(extract_public_key_from_pem_cert(&STANDARD.encode(&bad_tbs)).is_err());
        // SPKI not SEQUENCE
        let mut tbs_bad_spki = Vec::new();
        for _ in 0..5 {
            tbs_bad_spki.extend_from_slice(&wrap_tlv(0x02, &[1]));
        }
        tbs_bad_spki.extend_from_slice(&wrap_tlv(0x04, &[1]));
        assert!(extract_public_key_from_pem_cert(
            &STANDARD.encode(wrap_tlv(0x30, &wrap_tlv(0x30, &tbs_bad_spki),))
        )
        .is_err());
        // SPKI alg not SEQUENCE
        let build_cert_with_spki = |spki_body: &[u8]| {
            let mut tbs = Vec::new();
            for _ in 0..5 {
                tbs.extend_from_slice(&wrap_tlv(0x02, &[1]));
            }
            tbs.extend_from_slice(&wrap_tlv(0x30, spki_body));
            STANDARD.encode(wrap_tlv(0x30, &wrap_tlv(0x30, &tbs)))
        };
        assert!(
            extract_public_key_from_pem_cert(&build_cert_with_spki(&wrap_tlv(0x04, &[1]))).is_err()
        );
        // SPKI bit string invalid (wrong tag & non-zero unused bits)
        let mut bad_bit = wrap_tlv(0x30, &wrap_tlv(0x06, OID_RSA_ENCRYPTION));
        bad_bit.extend_from_slice(&wrap_tlv(0x03, &[0x01, 0x02]));
        assert!(extract_public_key_from_pem_cert(&build_cert_with_spki(&bad_bit)).is_err());
        // SPKI alg OID tag wrong
        let mut bad_oid_tag = wrap_tlv(0x30, &wrap_tlv(0x04, &[1]));
        bad_oid_tag.extend_from_slice(&wrap_tlv(0x03, &[0x00, 0x01]));
        assert!(extract_public_key_from_pem_cert(&build_cert_with_spki(&bad_oid_tag)).is_err());
        // EC curve param tag wrong
        let mut ec_alg_bad = wrap_tlv(0x06, OID_EC_PUBLIC_KEY);
        ec_alg_bad.extend_from_slice(&wrap_tlv(0x04, &[1]));
        let mut ec_spki_bad = wrap_tlv(0x30, &ec_alg_bad);
        ec_spki_bad.extend_from_slice(&wrap_tlv(0x03, &[0x00, 0x04]));
        assert!(extract_public_key_from_pem_cert(&build_cert_with_spki(&ec_spki_bad)).is_err());

        // 3. RSA-SHA1 legacy rejected by default, permitted only when explicitly configured + ECDSA ASN1 fallback
        let rng = SystemRandom::new();
        let kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let pem = build_self_signed_rsa_x509_pem(&kp, "sha1.example.com")?;
        let pub_key = extract_public_key_from_pem_cert(&pem)?;
        let mut sig_sha1 = vec![0u8; kp.public_modulus_len()];
        sig_sha1[0] = 0x01;
        let sha1_default_err = verify_signature_bytes(&pub_key, SIG_RSA_SHA1, b"legacy", &sig_sha1)
            .err()
            .ok_or("SHA-1 must be rejected by default")?;
        assert!(
            sha1_default_err.to_string().contains("Legacy SHA-1"),
            "unexpected error: {sha1_default_err}"
        );
        assert!(verify_signature_bytes_with_policy(
            &pub_key,
            SIG_RSA_SHA1,
            b"legacy",
            &sig_sha1,
            true
        )
        .is_err());

        // A key of 1024 bits, which some identity providers still have, verifies.
        let old_key = extract_public_key_from_pem_cert(CERTIFICATE_OF_1024_BITS)?;
        let old_sig = STANDARD.decode(SIGNED_WITH_1024_BITS)?;
        verify_signature_bytes(&old_key, SIG_RSA_SHA256, b"old", &old_sig)?;
        assert!(verify_signature_bytes(&old_key, SIG_RSA_SHA256, b"other", &old_sig).is_err());

        let p256_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)?;
        let p256_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, p256_pk8.as_ref())?;
        let p256_sig = p256_kp.sign(&rng, b"asn1")?;
        verify_signature_bytes(
            &CertPublicKey::EcdsaP256 {
                point: p256_kp.public_key().as_ref().to_vec(),
            },
            SIG_ECDSA_SHA256,
            b"asn1",
            p256_sig.as_ref(),
        )?;

        let p384_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, &rng)?;
        let p384_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, p384_pk8.as_ref())?;
        let p384_sig = p384_kp.sign(&rng, b"asn1")?;
        verify_signature_bytes(
            &CertPublicKey::EcdsaP384 {
                point: p384_kp.public_key().as_ref().to_vec(),
            },
            SIG_ECDSA_SHA384,
            b"asn1",
            p384_sig.as_ref(),
        )?;

        let p521_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P521_SHA512_ASN1_SIGNING, &rng)?;
        let p521_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P521_SHA512_ASN1_SIGNING, p521_pk8.as_ref())?;
        let p521_sig = p521_kp.sign(&rng, b"asn1")?;
        verify_signature_bytes(
            &CertPublicKey::EcdsaP521 {
                point: p521_kp.public_key().as_ref().to_vec(),
            },
            SIG_ECDSA_SHA512,
            b"asn1",
            p521_sig.as_ref(),
        )?;

        // 4. verify_xml_signature structural error paths + detached signature (omit_node_id = None)
        let bad_sig_cases = [
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"/>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo/></ds:Signature>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo/><ds:SignatureValue>!!!notb64!!!</ds:SignatureValue></ds:Signature>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo/><ds:SignatureValue>AAAA</ds:SignatureValue></ds:Signature>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/></ds:SignedInfo><ds:SignatureValue>AAAA</ds:SignatureValue></ds:Signature>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><ds:SignatureMethod/></ds:SignedInfo><ds:SignatureValue>AAAA</ds:SignatureValue></ds:Signature>"#,
        ];
        for xml in bad_sig_cases {
            let d = parse_xml_strict(xml)?;
            assert!(verify_xml_signature(&d, &d, &pem).is_err());
        }

        // SignedInfo with valid signature but missing Reference / missing DigestMethod / bad DigestValue b64 / non-enveloped reference
        let sign_si = |si_xml: &str| -> Result<String, Box<dyn std::error::Error>> {
            let si_dom = parse_xml_strict(si_xml)?;
            let can = canonicalize_xml(
                &si_dom,
                &C14nOptions {
                    exclusive: true,
                    with_comments: false,
                    inclusive_prefixes: vec![],
                    omit_node_id: None,
                },
            );
            let mut sb = vec![0u8; kp.public_modulus_len()];
            kp.sign(&RSA_PKCS1_SHA256, &rng, can.as_bytes(), &mut sb)?;
            Ok(format!(
                r#"<Root ID="_r"><Body ID="_b">ok</Body><ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">{si_xml}<ds:SignatureValue>{}</ds:SignatureValue></ds:Signature></Root>"#,
                STANDARD.encode(&sb)
            ))
        };
        // No Reference
        let no_ref = sign_si(
            r#"<ds:SignedInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/></ds:SignedInfo>"#,
        )?;
        let d = parse_xml_strict(&no_ref)?;
        assert!(
            verify_xml_signature(&d, d.direct_children_ns(XMLDSIG_NS, "Signature")[0], &pem)
                .is_err()
        );

        // Missing DigestMethod/DigestValue, missing DigestMethod Algorithm, invalid DigestValue b64
        for ref_inner in [
            "",
            r#"<ds:DigestMethod/><ds:DigestValue>AAAA</ds:DigestValue>"#,
            r#"<ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue>!!!bad!!!</ds:DigestValue>"#,
        ] {
            let si = format!(
                r##"<ds:SignedInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/><ds:Reference URI="#_b">{ref_inner}</ds:Reference></ds:SignedInfo>"##
            );
            let full = sign_si(&si)?;
            let doc = parse_xml_strict(&full)?;
            assert!(verify_xml_signature(
                &doc,
                doc.direct_children_ns(XMLDSIG_NS, "Signature")[0],
                &pem
            )
            .is_err());
        }

        // Non-enveloped (detached sibling reference) succeeds with omit_node_id: None
        let body_digest = STANDARD.encode(Sha256::digest(b"<Body ID=\"_b\">ok</Body>"));
        let detached_si = format!(
            r##"<ds:SignedInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/><ds:Reference URI="#_b"><ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue>{body_digest}</ds:DigestValue></ds:Reference></ds:SignedInfo>"##
        );
        let detached_doc = parse_xml_strict(&sign_si(&detached_si)?)?;
        let verified_detached = verify_xml_signature(
            &detached_doc,
            detached_doc.direct_children_ns(XMLDSIG_NS, "Signature")[0],
            &pem,
        )?;
        assert_eq!(verified_detached.len(), 1);

        // parse_c14n_method: missing Algorithm + inclusive C14N_URI without comments
        assert!(parse_c14n_method(&parse_xml_strict("<m/>")?).is_err());
        let c14n_plain = parse_xml_strict(
            r#"<m Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
        )?;
        assert!(!parse_c14n_method(&c14n_plain)?.with_comments);

        // parse_reference_transforms: multiple Transforms, Transform missing Algorithm
        let multi_tf = parse_xml_strict(
            r#"<ds:Reference xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Transforms/><ds:Transforms/></ds:Reference>"#,
        )?;
        assert!(parse_reference_transforms(&multi_tf).is_err());
        let missing_alg_tf = parse_xml_strict(
            r#"<ds:Reference xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Transforms><ds:Transform/></ds:Transforms></ds:Reference>"#,
        )?;
        assert!(parse_reference_transforms(&missing_alg_tf).is_err());

        Ok(())
    }

    /// The document's own line ends are line feeds, and spaces in an attribute's value; those
    /// written as references stay what they are, in the signed form too. (The same document
    /// read and written by xmldom and xml-crypto gives these texts.)
    #[test]
    fn line_ends_are_read_and_written_as_xml_says() -> Result<(), Box<dyn std::error::Error>> {
        let doc = parse_xml_strict(
            "<r a=\"one\r\ntwo\tthree\rfour\" b=\"&#13;&#10;&#9;\">x\r\ny\rz&#13;\nw<![CDATA[c\r\nd]]><!--e\r\nf--></r>",
        )?;
        assert_eq!(doc.attr("a"), Some("one two three four"));
        assert_eq!(doc.attr("b"), Some("\r\n\t"));
        let signed_form = canonicalize_xml(
            &doc,
            &C14nOptions {
                exclusive: true,
                with_comments: true,
                inclusive_prefixes: Vec::new(),
                omit_node_id: None,
            },
        );
        assert_eq!(
            signed_form,
            "<r a=\"one two three four\" b=\"&#xD;&#xA;&#x9;\">x\ny\nz&#xD;\nwc\nd<!--e\nf--></r>"
        );
        Ok(())
    }

    /// Character data stands only inside the root element.
    #[test]
    fn cdata_outside_the_root_element_is_refused() {
        assert!(parse_xml_strict("<![CDATA[x]]><a/>").is_err());
        assert!(parse_xml_strict("<a/><![CDATA[x]]>").is_err());
        assert!(parse_xml_strict("<a><![CDATA[x]]></a>").is_ok());
        assert!(parse_xml_strict("\n<a/>\n").is_ok());
    }

    /// A certificate whose key is neither RSA nor EC is refused, as is a name
    /// long enough to need a one-byte DER length.
    #[test]
    fn certificate_keys_other_than_rsa_and_ec_are_refused() -> Result<(), Box<dyn std::error::Error>>
    {
        let kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let pem = build_self_signed_rsa_x509_pem(&kp, &"n".repeat(130))?;
        assert!(matches!(
            extract_public_key_from_pem_cert(&pem)?,
            CertPublicKey::Rsa { .. }
        ));
        let mut der = decode_pem_certificate_der(&pem)?;
        let at = der
            .windows(9)
            .position(|w| w == OID_RSA_ENCRYPTION)
            .ok_or("no OID")?;
        der[at + 8] = 0x7f;
        let other = extract_public_key_from_pem_cert(&STANDARD.encode(&der));
        assert_eq!(
            other.err().map(|e| e.to_string()).as_deref(),
            Some("Unsupported public key algorithm in X.509 certificate.")
        );
        Ok(())
    }

    /// Only an `InclusiveNamespaces` child's `PrefixList` names the prefixes kept.
    #[test]
    fn inclusive_prefixes_come_from_a_prefix_list() -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<ds:Transform xmlns:ds="http://www.w3.org/2000/09/xmldsig#" xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#"><ds:Other/><ec:InclusiveNamespaces/><ec:InclusiveNamespaces PrefixList="a  b"/></ds:Transform>"#;
        let transform = parse_xml_strict(xml)?;
        assert_eq!(extract_inclusive_prefixes(&transform), vec!["a", "b"]);
        Ok(())
    }

    /// Predefined XML entities and numeric character references coalesce into a single text node
    /// without merging across comments, while unknown entities are rejected.
    #[test]
    fn xml_entity_references_coalesce_and_reject_unknown_entities(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let parsed = parse_xml_strict("<NameID>a&amp;b&#x2B;c&lt;d</NameID>")?;
        assert_eq!(parsed.children, vec![XmlNode::Text("a&b+c<d".to_string())]);

        let split = parse_xml_strict("<NameID>admin<!--x-->&amp;@evil.com</NameID>")?;
        assert_eq!(
            split.children,
            vec![
                XmlNode::Text("admin".to_string()),
                XmlNode::Comment("x".to_string()),
                XmlNode::Text("&@evil.com".to_string()),
            ]
        );

        let err = parse_xml_strict("<NameID>hello &unknown; world</NameID>");
        assert!(err.is_err(), "unknown entity must be refused");
        Ok(())
    }
}
