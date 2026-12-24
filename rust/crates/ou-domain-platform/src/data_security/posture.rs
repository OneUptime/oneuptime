//! What a store's configuration says about its safety, and how exposed that leaves it (Node's
//! `Types/DataSecurity/DataStorePosture.ts` at `9d77202ce4e`).
//!
//! Every fact is three-valued: `true` and `false` are what the cloud said, `null` that the
//! reader could not tell, and a fact that is absent does not apply to the store's kind. A list
//! is the same: what is on it, `null` when that could not be read, absent for a kind without it.

use super::kinds::{exposure_check_of, ExposureCheck};
use serde_json::{Map, Value};

/// The fact that lists a database's own manual snapshots, by id.
pub const SNAPSHOT_IDS_FACT: &str = "snapshotIds";

/// The facts the reader saw only a part of, by key: what they say is so, and there may be more.
pub const READ_IN_PART: &str = "factsReadInPart";

/// Named in [`READ_IN_PART`] when the grants read with the posture may not be all there are.
pub const ACCESS: &str = "access";

/// Named in [`READ_IN_PART`] when it could not be read when an identity of `principal_type` last
/// used its access.
pub fn access_uses_of(principal_type: &str) -> String {
    format!("accessUsesOf{principal_type}")
}

/// A fact of a store's posture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact {
    /// It does not apply to the store's kind.
    Absent,
    /// The reader could not tell.
    Unknown,
    /// What the cloud said.
    Is(bool),
}

/// A store's posture facts, read leniently: what a reader wrote, as it wrote it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Posture(pub Map<String, Value>);

impl Posture {
    /// The facts `value` holds; none of them when it is no object.
    pub fn of(value: Option<&Value>) -> Self {
        Self(
            value
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        )
    }

    /// The fact under `key`.
    pub fn fact(&self, key: &str) -> Fact {
        match self.0.get(key) {
            None => Fact::Absent,
            Some(Value::Bool(value)) => Fact::Is(*value),
            Some(_) => Fact::Unknown,
        }
    }

    /// The text under `key`, when there is one.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }

    /// The texts under `key`; none when the fact is absent, or could not be read.
    pub fn list(&self, key: &str) -> Option<Vec<String>> {
        self.0.get(key).and_then(Value::as_array).map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
    }

    /// Whether what the posture says of `key` is all there is: it was read, and not only in part.
    pub fn is_whole(&self, key: &str) -> bool {
        !self.is_null(key)
            && self
                .list(READ_IN_PART)
                .is_none_or(|keys| !keys.iter().any(|in_part| in_part == key))
    }

    /// The number under `key`, when there is one.
    pub fn number(&self, key: &str) -> Option<f64> {
        self.0.get(key).and_then(Value::as_f64)
    }

    /// Whether the fact under `key` is there and `null`.
    pub fn is_null(&self, key: &str) -> bool {
        self.0.get(key) == Some(&Value::Null)
    }

    /// `isPostureFromCloudApi`: whether the facts were read from a cloud's own API - its
    /// configuration and who can reach it - rather than from the store's own endpoint.
    pub fn is_from_cloud_api(&self) -> bool {
        self.text("readAt").is_some() && self.text("readFrom").is_none()
    }
}

/// Where a store sits relative to the internet and to other organizations
/// (`DataStoreExposure`).
pub mod exposure {
    /// Anyone on the internet can read it.
    pub const PUBLIC: &str = "Public";
    /// Accounts outside the connected ones can reach it.
    pub const OTHER_ACCOUNTS: &str = "Other accounts";
    /// Its endpoint accepts connections from the internet.
    pub const INTERNET_REACHABLE: &str = "Internet reachable";
    /// Only the project's own accounts and networks reach it.
    pub const PRIVATE: &str = "Private";
    /// OneUptime checked it, but could not tell.
    pub const UNKNOWN: &str = "Unknown";
    /// OneUptime has not checked it yet.
    pub const NOT_CHECKED: &str = "Not checked yet";
    /// OneUptime has no way to check this kind of store.
    pub const CANNOT_BE_CHECKED: &str = "Can't be checked";
}

/// `DATA_STORE_EXPOSURE_WEIGHT`: what exposure adds to an issue's risk.
pub fn exposure_weight(value: &str) -> f64 {
    match value {
        exposure::PUBLIC => 1.0,
        exposure::OTHER_ACCOUNTS => 0.8,
        exposure::INTERNET_REACHABLE => 0.6,
        exposure::PRIVATE => 0.0,
        _ => 0.3,
    }
}

/// `getDataStoreExposure`: a store's exposure from its facts - public beats shared, shared beats
/// reachable - or why it is not known.
pub fn exposure_of(posture: &Posture, kind: Option<&str>) -> &'static str {
    let check = kind.filter(|kind| !kind.is_empty()).map(exposure_check_of);
    if check == Some(ExposureCheck::HeldByOneUptime) {
        return exposure::PRIVATE;
    }
    if posture.text("readAt").is_none() {
        return if check == Some(ExposureCheck::None) {
            exposure::CANNOT_BE_CHECKED
        } else {
            exposure::NOT_CHECKED
        };
    }
    let is = |key: &str| posture.fact(key) == Fact::Is(true);
    if is("publicRead") || is("publicWrite") || is("snapshotPublic") {
        return exposure::PUBLIC;
    }
    let names = |key: &str| posture.list(key).is_some_and(|names| !names.is_empty());
    if names("sharedWithExternal") || names("snapshotSharedWith") {
        return exposure::OTHER_ACCOUNTS;
    }
    if is("publicNetworkAccess") || is("openToAllAddresses") {
        return exposure::INTERNET_REACHABLE;
    }
    // Private only when nothing that decides it is missing: whom it is shared with, the policy
    // side unless public access is blocked outright, the network side unless public network
    // access is off.
    let sharing_unknown = ["sharedWithExternal", "snapshotSharedWith", "snapshotPublic"]
        .iter()
        .any(|key| posture.is_null(key));
    let policy_unknown = (posture.is_null("publicRead") || posture.is_null("publicWrite"))
        && posture.fact("blockPublicAccess") != Fact::Is(true);
    let network_unknown = posture.fact("publicNetworkAccess") != Fact::Is(false)
        && (posture.is_null("publicNetworkAccess") || posture.is_null("openToAllAddresses"));
    if sharing_unknown || policy_unknown || network_unknown {
        exposure::UNKNOWN
    } else {
        exposure::PRIVATE
    }
}

/// `tlsVersionNumber`: "TLS1_2" and "1.2" as 1.2; 0 for text that names no version.
pub fn tls_version_number(version: &str) -> f64 {
    let bytes = version.as_bytes();
    bytes
        .windows(3)
        .find(|w| w[0].is_ascii_digit() && matches!(w[1], b'.' | b'_') && w[2].is_ascii_digit())
        .map_or(0.0, |w| {
            f64::from(w[0] - b'0') + f64::from(w[2] - b'0') / 10.0
        })
}

#[cfg(test)]
mod tests {
    use super::super::kinds::kind;
    use super::*;
    use serde_json::json;

    fn exposed(facts: Value, kind: &str) -> &'static str {
        exposure_of(&Posture::of(Some(&facts)), Some(kind))
    }

    #[test]
    fn exposure_is_worked_out_from_the_facts_or_says_why_it_is_not_known() {
        let at = "2026-01-01T00:00:00.000Z";
        assert_eq!(
            exposed(
                json!({ "readAt": at, "publicRead": true, "sharedWithExternal": ["1"] }),
                kind::AWS_S3_BUCKET
            ),
            exposure::PUBLIC
        );
        assert_eq!(
            exposed(
                json!({ "readAt": at, "publicRead": false, "sharedWithExternal": ["1"] }),
                kind::AWS_S3_BUCKET
            ),
            exposure::OTHER_ACCOUNTS
        );
        assert_eq!(
            exposed(
                json!({ "readAt": at, "publicNetworkAccess": true }),
                kind::AWS_RDS_INSTANCE
            ),
            exposure::INTERNET_REACHABLE
        );
        assert_eq!(
            exposed(
                json!({ "readAt": at, "publicRead": null, "blockPublicAccess": true }),
                kind::AWS_S3_BUCKET
            ),
            exposure::PRIVATE
        );
        assert_eq!(
            exposed(
                json!({ "readAt": at, "publicRead": null }),
                kind::AWS_S3_BUCKET
            ),
            exposure::UNKNOWN
        );
        assert_eq!(
            exposed(
                json!({ "readAt": at, "publicNetworkAccess": false, "openToAllAddresses": null }),
                kind::AWS_RDS_INSTANCE
            ),
            exposure::PRIVATE
        );
        // Whom it is shared with could not be read: not private, even with public access blocked.
        for unread in ["sharedWithExternal", "snapshotSharedWith", "snapshotPublic"] {
            let mut facts = json!({
                "readAt": at, "publicRead": false, "publicWrite": false, "blockPublicAccess": true
            });
            assert_eq!(
                exposed(facts.clone(), kind::AWS_S3_BUCKET),
                exposure::PRIVATE
            );
            facts[unread] = json!(null);
            assert_eq!(
                exposed(facts, kind::AWS_S3_BUCKET),
                exposure::UNKNOWN,
                "{unread}"
            );
        }
        assert_eq!(
            exposed(json!({}), kind::AWS_S3_BUCKET),
            exposure::NOT_CHECKED
        );
        assert_eq!(
            exposed(json!({}), kind::POSTGRESQL),
            exposure::CANNOT_BE_CHECKED
        );
        assert_eq!(exposed(json!({}), kind::TELEMETRY_LOGS), exposure::PRIVATE);
        assert_eq!(
            exposure_of(&Posture::default(), None),
            exposure::NOT_CHECKED
        );
    }

    #[test]
    fn tls_versions_compare_as_people_mean_them() {
        assert!((tls_version_number("TLS1_2") - 1.2).abs() < 1e-9);
        assert!((tls_version_number("1.0") - 1.0).abs() < 1e-9);
        assert!(tls_version_number("tls") < 1e-9);
    }

    #[test]
    fn a_list_is_three_valued_and_may_be_read_in_part() {
        let posture = Posture::of(Some(&json!({
            "none": [], "unread": null, "some": ["eu-west-1"], "factsReadInPart": ["some", ACCESS]
        })));
        assert_eq!(posture.list("none"), Some(Vec::new()));
        assert_eq!(posture.list("unread"), None);
        assert_eq!(posture.fact("unread"), Fact::Unknown);
        assert_eq!(posture.list("absent"), None);
        assert_eq!(posture.fact("absent"), Fact::Absent);
        for whole in ["none", "absent", access_uses_of("User").as_str()] {
            assert!(posture.is_whole(whole), "{whole}");
        }
        for not_whole in ["unread", "some", ACCESS] {
            assert!(!posture.is_whole(not_whole), "{not_whole}");
        }
    }

    #[test]
    fn a_fact_is_three_valued() {
        let posture = Posture::of(Some(&json!({ "a": true, "b": null })));
        assert_eq!(posture.fact("a"), Fact::Is(true));
        assert_eq!(posture.fact("b"), Fact::Unknown);
        assert_eq!(posture.fact("c"), Fact::Absent);
        assert!(!posture.is_from_cloud_api());
        assert!(Posture::of(Some(&json!({ "readAt": "x" }))).is_from_cloud_api());
        assert!(
            !Posture::of(Some(&json!({ "readAt": "x", "readFrom": "network" })))
                .is_from_cloud_api()
        );
    }
}
