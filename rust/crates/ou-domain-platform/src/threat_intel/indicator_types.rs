//! What a threat intel indicator is (`ThreatIntelIndicatorType`): STIX's object types, and a file
//! hash by its kind.

/// An IPv4 address, or a range of them.
pub const IPV4_ADDRESS: &str = "ipv4-addr";
/// An IPv6 address, or a range of them.
pub const IPV6_ADDRESS: &str = "ipv6-addr";
/// A domain name.
pub const DOMAIN_NAME: &str = "domain-name";
/// A URL.
pub const URL: &str = "url";
/// An email address.
pub const EMAIL_ADDRESS: &str = "email-addr";
/// A file's SHA-256.
pub const FILE_HASH_SHA256: &str = "file-hash-sha256";
/// A file's SHA-1.
pub const FILE_HASH_SHA1: &str = "file-hash-sha1";
/// A file's MD5.
pub const FILE_HASH_MD5: &str = "file-hash-md5";
