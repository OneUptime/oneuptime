//! Certificate revocation lists (RFC 5280 section 5, `Crl.ts`): the issuer's signed list of
//! every certificate it has revoked. Since 2023 a public certificate authority must publish
//! CRLs while OCSP is optional, and Let's Encrypt and Google Trust Services no longer run
//! OCSP at all, so a CRL is often the only place to ask.
//!
//! A CRL is read once, checked (issued by this certificate's issuer, signed with its key) and
//! then kept, compact: what it says of each certificate it lists, sorted by serial number, so
//! looking up one certificate is cheap however many monitors share the issuer. Whether it is
//! current, and complete, is judged at each lookup.

use super::answer::{reason_name, why_not_current, RevocationAnswer, REASON_REMOVE_FROM_CRL};
use super::certificate::{CertificateInfo, Issuer};
use super::der::{self, tag, DerParseError, Element};
use super::signature::{self, oid};
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;

const ENTRY_EXTENSIONS_UNDERSTOOD: [&str; 2] = [oid::CRL_REASON, oid::INVALIDITY_DATE];

const EXTENSIONS_UNDERSTOOD: [&str; 4] = [
    oid::CRL_NUMBER,
    oid::AUTHORITY_KEY_IDENTIFIER,
    oid::ISSUING_DISTRIBUTION_POINT,
    oid::FRESHEST_CRL,
];

/// An entry that gives no reason.
const NO_REASON: i32 = -1;
/// An entry the probe cannot use: its problem says why.
const UNUSABLE: i32 = -2;

/// What the memory a kept CRL holds is counted at, beyond its columns: the objects around
/// them, and each problem's entry in its map.
const RETAINED_BYTES_PER_CRL: usize = 1024;
const RETAINED_BYTES_PER_PROBLEM: usize = 64;

/// What each certificate a CRL lists is counted at, beside its serial number: where its
/// serial ends, when it was revoked and why.
const RETAINED_BYTES_PER_REVOKED: usize = size_of::<u32>() + size_of::<i64>() + size_of::<i32>();

/// The certificates a CRL lists, and what it says of each, in columns (#12306): each serial
/// number once, sorted by length and then byte by byte, in one buffer, with when it was
/// revoked and why beside it.
///
/// Each entry is read in full when the CRL is, so an entry the probe cannot use (one it
/// cannot read, or one with a critical extension it does not understand) keeps why instead,
/// and answers only for its own serial.
#[derive(Debug, Default, PartialEq, Eq)]
struct RevokedCertificates {
    /// Every serial number's octets, in its shortest form, in order.
    serials: Vec<u8>,
    /// Where each serial ends in `serials`: it starts where the one before ends.
    serial_ends: Vec<u32>,
    /// When each was revoked, in milliseconds since 1970.
    revoked_at: Vec<i64>,
    /// Its CRLReason code, or `NO_REASON`, or `UNUSABLE`.
    reason_codes: Vec<i32>,
    /// Why each `UNUSABLE` entry cannot be used, by its index.
    problems: BTreeMap<usize, String>,
}

/// A CRL its certificate's issuer published and signed.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct VerifiedCrl {
    this_update: DateTime<Utc>,
    /// When its issuer publishes the next one.
    pub(super) next_update: Option<DateTime<Utc>>,
    /// Why it cannot say a certificate is NOT revoked, if it cannot.
    incomplete_because: Option<String>,
    revoked: RevokedCertificates,
}

/// What one entry of a CRL says of its certificate.
struct Entry<'a> {
    serial: &'a [u8],
    /// When it was revoked, in milliseconds since 1970, and why; or why the entry cannot be
    /// used.
    says: Result<(i64, i32), String>,
}

/// The DER of a CRL: some servers publish it as PEM.
pub(super) fn to_der(body: &[u8]) -> Cow<'_, [u8]> {
    const BEGIN: &[u8] = b"-----BEGIN X509 CRL-----";
    const END: &[u8] = b"-----END X509 CRL-----";
    let find = |text: &[u8], words: &[u8]| text.windows(words.len()).position(|at| at == words);
    let Some(text) = find(body.get(..body.len().min(1024)).unwrap_or_default(), BEGIN)
        .and_then(|begin| body.get(begin + BEGIN.len()..))
    else {
        return Cow::Borrowed(body);
    };
    let Some(base64) = find(text, END).and_then(|end| text.get(..end)) else {
        return Cow::Borrowed(body);
    };
    let base64: Vec<u8> = base64
        .iter()
        .copied()
        .filter(|octet| octet.is_ascii_alphanumeric() || matches!(octet, b'+' | b'/'))
        .collect();
    let lenient = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    lenient
        .decode(base64)
        .map_or(Cow::Borrowed(body), Cow::Owned)
}

/// Reads and checks a CRL fetched for a certificate `issuer` issued. It is verified against
/// the issuer's key, so it can be used for every other certificate the same issuer signed.
/// Why it cannot be used otherwise, worded to follow the CRL's name.
pub(super) fn verify(
    crl_der: &[u8],
    certificate: &CertificateInfo,
    issuer: &Issuer,
) -> Result<VerifiedCrl, String> {
    read(crl_der, certificate, issuer)
        .unwrap_or_else(|error| Err(format!("could not be read ({error})")))
}

fn read(
    crl_der: &[u8],
    certificate: &CertificateInfo,
    issuer: &Issuer,
) -> Result<Result<VerifiedCrl, String>, DerParseError> {
    // CertificateList ::= SEQUENCE {
    //   tbsCertList TBSCertList,
    //   signatureAlgorithm AlgorithmIdentifier,
    //   signatureValue BIT STRING }
    let list = der::parse(crl_der)?
        .expect(tag::SEQUENCE, "CRL")?
        .children()?;
    let tbs = der::expect_at(&list, 0, tag::SEQUENCE, "TBSCertList")?;
    let signature_algorithm = signature::algorithm_oid_at(&list, 1)?;
    let signature = der::expect_at(&list, 2, tag::BIT_STRING, "CRL signature")?.bit_string()?;

    // TBSCertList ::= SEQUENCE {
    //   version Version OPTIONAL,
    //   signature AlgorithmIdentifier,
    //   issuer Name,
    //   thisUpdate Time,
    //   nextUpdate Time OPTIONAL,
    //   revokedCertificates SEQUENCE OF SEQUENCE { ... } OPTIONAL,
    //   crlExtensions [0] EXPLICIT Extensions OPTIONAL }
    let fields = tbs.children()?;
    let mut at = usize::from(
        fields
            .first()
            .is_some_and(|first| first.tag == tag::INTEGER),
    );
    let mut next = || {
        at += 1;
        at - 1
    };
    let inner_signature_algorithm = signature::algorithm_oid_at(&fields, next())?;
    let issuer_name = der::expect_at(&fields, next(), tag::SEQUENCE, "CRL issuer")?;
    let this_update = der::at(&fields, next(), "CRL this update")?.time()?;
    let mut optional = fields.get(next()..).unwrap_or_default().iter().peekable();
    let next_update = optional
        .next_if(|field| field.is_time())
        .map(Element::time)
        .transpose()?;
    let revoked = optional.next_if(|field| field.tag == tag::SEQUENCE);
    let extensions = optional
        .next_if(|field| field.is_context(0))
        .map(Element::children)
        .transpose()?
        .and_then(|wrapped| wrapped.first().copied());

    if issuer_name.encoded != certificate.issuer_name_der {
        return Ok(Err(
            "was published by another issuer than the certificate's".to_string(),
        ));
    }
    if signature_algorithm != inner_signature_algorithm {
        return Ok(Err("names two different signature algorithms".to_string()));
    }
    match signature::is_signed_by(&issuer.key, &signature_algorithm, tbs.encoded, signature) {
        Ok(true) => {}
        Ok(false) => return Ok(Err("is not signed by the certificate's issuer".to_string())),
        Err(unsupported) => return Ok(Err(format!("is {unsupported}"))),
    }
    Ok(Ok(VerifiedCrl {
        this_update,
        next_update,
        incomplete_because: extensions
            .map(|extensions| read_incompleteness(&extensions))
            .transpose()?
            .flatten(),
        revoked: RevokedCertificates::read(revoked)?,
    }))
}

/// Why a CRL cannot say a certificate is NOT revoked: only a complete, direct list for
/// end-entity certificates can. A delta CRL, one limited to some reasons or to the
/// certificates of certificate authorities, an indirect CRL, or one with a critical extension
/// the probe does not understand (RFC 5280 says not to use it) cannot.
fn read_incompleteness(extensions: &Element<'_>) -> Result<Option<String>, DerParseError> {
    for extension in extensions
        .expect(tag::SEQUENCE, "CRL extensions")?
        .children()?
    {
        let (oid, is_critical, value) = read_extension(&extension)?;
        match oid.as_str() {
            oid::DELTA_CRL_INDICATOR => return Ok(Some("is a delta CRL".to_string())),
            oid::ISSUING_DISTRIBUTION_POINT => {
                // IssuingDistributionPoint ::= SEQUENCE {
                //   distributionPoint [0], onlyContainsUserCerts [1] BOOLEAN,
                //   onlyContainsCACerts [2] BOOLEAN, onlySomeReasons [3],
                //   indirectCRL [4] BOOLEAN, onlyContainsAttributeCerts [5] BOOLEAN }
                for field in der::parse(value)?
                    .expect(tag::SEQUENCE, "Issuing distribution point")?
                    .children()?
                {
                    let is_true =
                        !field.is_constructed() && field.value.first().is_some_and(|it| *it != 0);
                    let why = if field.is_context(2) && is_true {
                        "only lists CA certificates"
                    } else if field.is_context(3) {
                        "only lists some revocation reasons"
                    } else if field.is_context(4) && is_true {
                        "is an indirect CRL"
                    } else if field.is_context(5) && is_true {
                        "only lists attribute certificates"
                    } else {
                        continue;
                    };
                    return Ok(Some(why.to_string()));
                }
            }
            other if is_critical && !EXTENSIONS_UNDERSTOOD.contains(&other) => {
                return Ok(Some(format!(
                    "has a critical extension the probe does not understand ({other})"
                )));
            }
            _ => {}
        }
    }
    Ok(None)
}

/// An `Extension`: its OID, whether it is critical, and its value.
fn read_extension<'a>(extension: &Element<'a>) -> Result<(String, bool, &'a [u8]), DerParseError> {
    let parts = extension.children()?;
    let oid = der::at(&parts, 0, "Extension id")?.object_identifier()?;
    let is_critical = match parts.as_slice() {
        [_, critical, _] => critical.boolean()?,
        _ => false,
    };
    let value = parts.last().map_or(&[][..], |last| last.value);
    Ok((oid, is_critical, value))
}

/// Reads an entry: `SEQUENCE { userCertificate INTEGER, revocationDate Time,
/// crlEntryExtensions OPTIONAL }`. A serial number that cannot be read is an error; anything
/// else wrong is kept as the entry's problem.
fn read_entry<'a>(entry: &Element<'a>) -> Result<Entry<'a>, DerParseError> {
    Ok(Entry {
        serial: der::parse(entry.value)?.integer()?,
        says: read_entry_says(entry)
            .unwrap_or_else(|error| Err(format!("could not be read ({error})"))),
    })
}

fn read_entry_says(entry: &Element<'_>) -> Result<Result<(i64, i32), String>, DerParseError> {
    let parts = entry.children()?;
    let revoked_at = der::at(&parts, 1, "CRL entry revocation date")?
        .time()?
        .timestamp_millis();
    let mut reason = NO_REASON;
    if let Some(extensions) = parts.get(2) {
        for extension in extensions
            .expect(tag::SEQUENCE, "CRL entry extensions")?
            .children()?
        {
            let (oid, is_critical, value) = read_extension(&extension)?;
            if oid == oid::CRL_REASON {
                let code = der::parse(value)?.small_number(tag::ENUMERATED)?;
                reason = i32::try_from(code).unwrap_or(i32::MAX);
            } else if is_critical && !ENTRY_EXTENSIONS_UNDERSTOOD.contains(&oid.as_str()) {
                return Ok(Err(format!(
                    "lists the certificate with a critical extension the probe does not \
                     understand ({oid})"
                )));
            }
        }
    }
    Ok(Ok((revoked_at, reason)))
}

/// How serial numbers are kept in order: shorter ones first, then byte by byte.
fn by_length_then_bytes(a: &[u8], b: &[u8]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

impl RevokedCertificates {
    /// Reads every entry of a CRL's `revokedCertificates` into its compact form. A serial
    /// listed twice keeps its first entry.
    fn read(revoked: Option<&Element<'_>>) -> Result<Self, DerParseError> {
        let Some(revoked) = revoked else {
            return Ok(Self::default());
        };
        let mut entries = revoked
            .each_child()?
            .map(|entry| read_entry(&entry?))
            .collect::<Result<Vec<Entry<'_>>, _>>()?;
        // A stable sort: of the entries of one serial, the first listed stays first.
        entries.sort_by(|a, b| by_length_then_bytes(a.serial, b.serial));
        entries.dedup_by(|later, first| later.serial == first.serial);

        let mut read = Self {
            serials: Vec::with_capacity(entries.iter().map(|entry| entry.serial.len()).sum()),
            serial_ends: Vec::with_capacity(entries.len()),
            revoked_at: Vec::with_capacity(entries.len()),
            reason_codes: Vec::with_capacity(entries.len()),
            problems: BTreeMap::new(),
        };
        for (index, entry) in entries.into_iter().enumerate() {
            read.serials.extend_from_slice(entry.serial);
            read.serial_ends
                .push(u32::try_from(read.serials.len()).unwrap_or(u32::MAX));
            let (revoked_at, reason) = entry.says.unwrap_or_else(|problem| {
                read.problems.insert(index, problem);
                (0, UNUSABLE)
            });
            read.revoked_at.push(revoked_at);
            read.reason_codes.push(reason);
        }
        Ok(read)
    }

    fn serial(&self, at: usize) -> &[u8] {
        let start = at
            .checked_sub(1)
            .and_then(|before| self.serial_ends.get(before))
            .map_or(0, |end| *end as usize);
        let end = self.serial_ends.get(at).map_or(start, |end| *end as usize);
        self.serials.get(start..end).unwrap_or_default()
    }

    /// Where a serial number is among the entries, if it is listed.
    fn find(&self, serial: &[u8]) -> Option<usize> {
        let (mut low, mut high) = (0usize, self.serial_ends.len());
        while low < high {
            let middle = low + (high - low) / 2;
            match by_length_then_bytes(self.serial(middle), serial) {
                Ordering::Less => low = middle + 1,
                Ordering::Greater => high = middle,
                Ordering::Equal => return Some(middle),
            }
        }
        None
    }
}

impl VerifiedCrl {
    /// What it says about one certificate, now.
    pub(super) fn lookup(
        &self,
        certificate: &CertificateInfo,
        now: DateTime<Utc>,
    ) -> RevocationAnswer {
        if let Some(problem) = why_not_current(self.this_update, self.next_update, now)
            .or_else(|| self.incomplete_because.clone())
        {
            return RevocationAnswer::NoAnswer(problem);
        }
        let next_update = self.next_update;
        let not_revoked = RevocationAnswer::NotRevoked { next_update };
        let Some(index) = self.revoked.find(&certificate.serial_number) else {
            return not_revoked;
        };
        let reason = match self.revoked.reason_codes.get(index) {
            Some(&UNUSABLE) | None => {
                return RevocationAnswer::none(
                    self.revoked
                        .problems
                        .get(&index)
                        .map_or("could not be read", String::as_str),
                );
            }
            Some(code) => u32::try_from(*code).ok(),
        };
        // Taken off the list again, which only a delta CRL (refused above) should say.
        if reason == Some(REASON_REMOVE_FROM_CRL) {
            return not_revoked;
        }
        let revoked_at = self.revoked.revoked_at.get(index).copied();
        RevocationAnswer::Revoked {
            revoked_at: revoked_at
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or_default(),
            reason: reason.map(reason_name),
            next_update,
        }
    }

    /// The memory it holds, as it is counted against `PROBE_CRL_CACHE_MAX_MB`.
    pub(super) fn retained_bytes(&self) -> usize {
        let problems: usize = self
            .revoked
            .problems
            .values()
            .map(|problem| RETAINED_BYTES_PER_PROBLEM + problem.len())
            .sum();
        RETAINED_BYTES_PER_CRL
            + self.revoked.serials.len()
            + self.revoked.serial_ends.len() * RETAINED_BYTES_PER_REVOKED
            + problems
    }

    /// A CRL of `serials`, each revoked in 1970 for no reason, for tests of what is kept.
    #[cfg(test)]
    pub(super) fn listing(serials: &[&[u8]]) -> Self {
        let mut revoked = RevokedCertificates::default();
        for serial in serials {
            revoked.serials.extend_from_slice(serial);
            revoked
                .serial_ends
                .push(u32::try_from(revoked.serials.len()).unwrap_or(u32::MAX));
            revoked.revoked_at.push(0);
            revoked.reason_codes.push(NO_REASON);
        }
        Self {
            this_update: DateTime::UNIX_EPOCH,
            next_update: None,
            incomplete_because: None,
            revoked,
        }
    }
}
