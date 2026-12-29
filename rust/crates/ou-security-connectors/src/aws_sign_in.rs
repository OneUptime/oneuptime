//! What a connection to AWS signs its requests with, besides an access key of its own: a role that
//! its key signs in to, or this server's own AWS identity, where the server's operator lets
//! connections use it, with or without a role.
//!
//! Asking AWS STS, and knowing who this server is there, is the platform's: a connector asks for
//! keys through [`AwsSignIn`], and says which step of a sign-in failed in the words it is given.

use async_trait::async_trait;
use ou_http_kit::aws_home_region;
use std::fmt;

/// AWS keys: an access key, with the token of a temporary one.
#[derive(Clone, PartialEq, Eq)]
pub struct AwsKeys {
    /// The access key's id.
    pub access_key_id: String,
    /// Its secret.
    pub secret_access_key: String,
    /// The token of a temporary one; empty for a long-lived one.
    pub session_token: String,
}

/// Which key it is, and nothing a request could be signed with.
impl fmt::Debug for AwsKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsKeys")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

/// Who a connection signs in to AWS as.
#[derive(Debug, Clone, Copy)]
pub struct AwsSignInRequest<'a> {
    /// The connection's own access key; `None` for this server's AWS identity.
    pub own_key: Option<&'a AwsKeys>,
    /// The IAM role it signs in to; `None` to ask as the server itself.
    pub role_arn: Option<&'a str>,
    /// The Region the connection reads.
    pub region: &'a str,
}

/// The keys a connection signed in with.
#[derive(Debug, Clone)]
pub struct AwsSignedIn {
    /// The keys.
    pub keys: AwsKeys,
    /// Whether they may be from an earlier sign-in, which AWS may have ended since.
    pub is_kept: bool,
}

/// The step of a sign-in that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwsSignInStep {
    /// The access key, or this server's identity, was not taken by AWS.
    Identity,
    /// It was, and the role did not let it in.
    Role,
}

/// Why a connection was not signed in, for the person who set it up: no secret is in it, and
/// nothing of the server's own account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsSignInFailure {
    /// Where it stopped.
    pub step: AwsSignInStep,
    /// What went wrong.
    pub message: String,
    /// What to change.
    pub remediation: String,
}

/// Signs one connection in to AWS: whose it is, and whether it may use the server's identity, is
/// the implementation's to know.
#[async_trait]
pub trait AwsSignIn: Send + Sync + fmt::Debug {
    /// The keys to sign requests to AWS with.
    ///
    /// # Errors
    ///
    /// The step that failed, and what to change.
    async fn sign_in(
        &self,
        request: &AwsSignInRequest<'_>,
    ) -> Result<AwsSignedIn, AwsSignInFailure>;

    /// Forgets `refused`, kept keys that AWS does not take any more, so that the next
    /// [`Self::sign_in`] gets others. Whether there can be any.
    fn forget(&self, request: &AwsSignInRequest<'_>, refused: &AwsKeys) -> bool;
}

/// Nothing to sign in with: what a connector has where only its settings are checked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NoAwsSignIn;

#[async_trait]
impl AwsSignIn for NoAwsSignIn {
    async fn sign_in(
        &self,
        _request: &AwsSignInRequest<'_>,
    ) -> Result<AwsSignedIn, AwsSignInFailure> {
        Err(AwsSignInFailure {
            step: AwsSignInStep::Identity,
            message: "OneUptime signs in to AWS here with an access key alone.".to_owned(),
            remediation: "Use an access key without an IAM role.".to_owned(),
        })
    }

    fn forget(&self, _request: &AwsSignInRequest<'_>, _refused: &AwsKeys) -> bool {
        false
    }
}

/// What to change when AWS STS did not answer a sign-in for a connection that reads `region`: it
/// is asked in the home Region of that Region's partition.
pub fn sts_unreached(region: &str) -> String {
    let home = aws_home_region(region);
    let china = if home.starts_with("cn-") { ".cn" } else { "" };
    format!("Check outbound HTTPS access (DNS, firewall, proxy) from the OneUptime app and worker processes to sts.{home}.amazonaws.com{china} and test again.")
}

/// What to change when AWS refused a request for its time.
pub const FIX_THE_CLOCK: &str = "AWS rejected the request time. The OneUptime server clock is more than five minutes off; fix NTP on the app and worker hosts and test again.";

/// What to change when AWS does not take a connection's own access key, by the error it gave.
pub fn fix_the_key(code: &str) -> &'static str {
    match code {
        "ExpiredTokenException" | "ExpiredToken" => "The temporary credentials have expired. Issue new credentials with STS and use Update credentials on the connection, or switch to a long-lived access key.",
        _ => "Open IAM > Users > the connector user > Security credentials and compare the Access key ID with the connection, then create a new access key and paste its Secret access key. For temporary credentials also paste the Session token (leave it empty for a long-lived AKIA key), and use the Region where Security Hub is enabled.",
    }
}

/// What AWS writes of a signature it refused for its time, under the code of a wrong secret too.
const CLOCK_WORDS: [&str; 3] = [
    "signature expired",
    "signature not yet current",
    "difference between the request time and the current time is too large",
];

/// Whether AWS refused a signature for its time, by the words of its answer: the server's clock
/// is wrong, and the key may be right.
pub fn is_of_the_clock(words: &str) -> bool {
    let words = words.to_lowercase();
    CLOCK_WORDS.iter().any(|said| words.contains(said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn without_a_sign_in_there_are_no_keys_and_none_are_printed() {
        let keys = AwsKeys {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".to_owned(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG".to_owned(),
            session_token: "FwoGZXIvYXdzEBYa".to_owned(),
        };
        let request = AwsSignInRequest {
            own_key: Some(&keys),
            role_arn: Some("arn:aws:iam::123456789012:role/OneUptime"),
            region: "us-east-1",
        };
        let refused = NoAwsSignIn.sign_in(&request).await.err();
        assert_eq!(
            refused.map(|refused| refused.step),
            Some(AwsSignInStep::Identity)
        );
        assert!(!NoAwsSignIn.forget(&request, &keys));
        let printed = format!("{request:?}");
        assert!(printed.contains("AKIAIOSFODNN7EXAMPLE"), "{printed}");
        for secret in ["wJalrXUtnFEMI", "FwoGZXIvYXdzEBYa"] {
            assert!(!printed.contains(secret), "{printed}");
        }
    }

    #[test]
    fn the_host_to_let_through_is_where_sts_is_asked() {
        for (region, host) in [
            ("eu-central-1", "sts.us-east-1.amazonaws.com and"),
            ("us-gov-east-1", "sts.us-gov-west-1.amazonaws.com and"),
            ("cn-northwest-1", "sts.cn-north-1.amazonaws.com.cn and"),
        ] {
            assert!(sts_unreached(region).contains(host), "{region}");
        }
    }

    #[test]
    fn a_signature_refused_for_its_time_is_of_the_clock() {
        assert!(is_of_the_clock(
            "Signature expired: 20260912T120000Z is now earlier than 20260912T121000Z"
        ));
        assert!(is_of_the_clock("Signature not yet current"));
        assert!(!is_of_the_clock(
            "The request signature we calculated does not match the signature you provided."
        ));
    }
}
