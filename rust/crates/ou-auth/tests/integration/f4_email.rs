//! The email addresses an identity provider's assertion or ID token may
//! name, held to Node's `Email.isValid` (Common/Types/Email.ts).

use ou_auth::oidc::is_valid_email;

/// Email.ts ONE_EMAIL_ADDRESS: one RFC 5322 mailbox - a dot-atom or quoted
/// local part, "@", dotted labels or a bracketed literal - and nothing
/// around it, so a list, a display name with an address, or any text that
/// is not ASCII is not read as whichever address sits inside it.
#[test]
fn an_email_address_is_one_mailbox_as_node_reads_it() {
    for valid in [
        "ada@example.com",
        "ADA@EXAMPLE.COM",
        " ada@example.com ",
        "a.b+c@sub.example.co.uk",
        "!#$%&'*+/=?^_`{|}~-@example.com",
        "x@a-b.c",
        "x@1.2",
        "\"quoted\"@example.com",
        "\"\"@example.com",
        "\"a@b\"@example.com",
        "\"a\\ b\"@example.com",
        "\"a\\\"b\"@example.com",
        "a@[127.0.0.1]",
        "a@[IPv6:2001:db8::1]",
    ] {
        assert!(is_valid_email(valid), "{valid:?} is one mailbox");
    }

    let longest = format!("{}@example.com", "a".repeat(254 - 12));
    assert!(is_valid_email(&longest));

    for invalid in [
        "",
        "ada",
        "ada@",
        "@example.com",
        "a@b",
        "a@b@example.com",
        "alice<a@example.com>",
        "Alice <a@example.com>",
        "a@example.com, b@example.com",
        "a,b@example.com",
        "a..b@example.com",
        ".a@example.com",
        "a.@example.com",
        "a@example..com",
        "a@.example.com",
        "a@example.com.",
        "a@-example.com",
        "a@example-.com",
        "a@exa_mple.com",
        "a@exa mple.com",
        "ädä@example.com",
        "a@exämple.com",
        "a@example.com\u{0}",
        "a\u{0}@example.com",
        "\"a\"b@example.com",
        "\"a b\"@example.com",
        "\"a\\\"@example.com",
        "\"a\"\"@example.com",
        "\"@example.com",
        "\"a\u{7f}\u{80}\"@example.com",
        "a@[]",
        "a@[127.0.0.1",
        "a@[a/b]",
    ] {
        assert!(!is_valid_email(invalid), "{invalid:?} is not one mailbox");
    }

    assert!(!is_valid_email(&format!(
        "{}@example.com",
        "a".repeat(254 - 11)
    )));
    assert!(!is_valid_email(&format!("a@[{}]", "1".repeat(65))));
    assert!(is_valid_email(&format!("a@[{}]", "1".repeat(64))));
}
