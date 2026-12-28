//! A request body's fields, read as Node's identity routes read them (#13895).
//!
//! Node's clients send a field either as JSON text or as the envelope Node's
//! JSON functions write for its type, `{"_type": "Email", "value":
//! "ada@example.com"}`, and the routes that read a body through its model
//! (`BaseModel.fromJSON`, `JSONFunctions.deserialize`) take both:
//!
//! - the accounts app, the dashboard and a status page send a password as a
//!   `HashedString` (`BasicForm` makes one of every password field);
//! - the mobile app sends the address as an `Email` and the password as a
//!   `HashedString`;
//! - the email-verification page sends its token as an `ObjectID`, and a
//!   status page's sign-in pages name the page by one.
//!
//! A route Node reads as text alone - a dashboard's or a form's private
//! user, a sign-in link, an invitation - keeps reading text alone.

use crate::crypto_tokens::CredentialGuard;
use crate::AuthError;
use serde_json::Value;

/// A type whose values Node's JSON functions write as an envelope of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextType {
    /// `Email`: an address.
    Email,
    /// `HashedString`: a password, as the form that took it sends it.
    HashedString,
    /// `ObjectID`: an id.
    ObjectId,
    /// `Name`: a person's name.
    Name,
}

impl TextType {
    /// The `_type` Node writes for it (`ObjectType`).
    const fn type_name(self) -> &'static str {
        match self {
            Self::Email => "Email",
            Self::HashedString => "HashedString",
            Self::ObjectId => "ObjectID",
            Self::Name => "Name",
        }
    }
}

/// The text `data[key]` holds as a field of `text_type`: JSON text, or the
/// text in the envelope Node writes for that type. Anything else - a number,
/// a list, another type's envelope, an envelope holding no text - holds none.
pub fn typed_text<'a>(data: &'a Value, key: &str, text_type: TextType) -> Option<&'a str> {
    match data.get(key)? {
        Value::String(text) => Some(text),
        Value::Object(envelope)
            if envelope.get("_type").and_then(Value::as_str) == Some(text_type.type_name()) =>
        {
            envelope.get("value").and_then(Value::as_str)
        }
        _ => None,
    }
}

/// The address `data[key]` holds, as text or an `Email`, trimmed; "Email is
/// required." when it holds none (`CredentialGuard`).
pub fn email<'a>(data: &'a Value, key: &str) -> Result<&'a str, AuthError> {
    CredentialGuard::assert_present(typed_text(data, key, TextType::Email), "Email", None)
}

/// The password `data[key]` holds, as text or a `HashedString`.
pub fn password<'a>(data: &'a Value, key: &str) -> Result<&'a str, AuthError> {
    present_password(typed_text(data, key, TextType::HashedString))
}

/// `password`, exactly as typed. Node asks only that there is one
/// (`CredentialGuard`), then verifies or hashes it untrimmed
/// (`HashedString.toString`): a password may begin or end with a space, and
/// one set through Node signs in through Rust only as it was set.
pub fn present_password(password: Option<&str>) -> Result<&str, AuthError> {
    password
        .filter(|text| CredentialGuard::is_present_str(Some(text)))
        .ok_or_else(|| AuthError::BadData("Password is required.".to_string()))
}
