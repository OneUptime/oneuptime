//! A Kubernetes minor version, as the compliance scoring reads one (#9627, Node's
//! `KubernetesVersion`). The Pod Security Standards change with Kubernetes, and Pod
//! Security Admission scores a pod against the standard of the cluster's own version,
//! so the cluster's Compliance page does the same: the version of its nodes' kubelets,
//! capped at the newest standard this release knows.

use crate::js_builtins::{number_to_string, trim};
use serde::{Deserialize, Serialize};

/// `KubernetesVersion`. The numbers are JavaScript's (`parseInt` of the digits).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct KubernetesVersion {
    /// `major`.
    pub major: f64,
    /// `minor`.
    pub minor: f64,
}

impl KubernetesVersion {
    /// 1.`minor`.
    pub const fn one(minor: u32) -> Self {
        Self {
            major: 1.0,
            minor: minor as f64,
        }
    }
}

/// `NEWEST_POD_SECURITY_STANDARD`: the published standard as of Kubernetes 1.37. A
/// newer cluster is scored with it.
pub const NEWEST_POD_SECURITY_STANDARD: KubernetesVersion = KubernetesVersion::one(37);

/// `parseKubernetesVersion`: "v1.31.4-eks-1a2b3c", "1.31", "v1.30.2+k3s1" read as 1.31,
/// 1.31, 1.30 (`/^v?(\d+)\.(\d+)(?:[.+-]|$)/`); `None` for what is not a version.
pub fn parse_kubernetes_version(text: Option<&str>) -> Option<KubernetesVersion> {
    let text = trim(text.unwrap_or(""));
    let rest = text.strip_prefix('v').unwrap_or(text);
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let major_length = digits(rest);
    if major_length == 0 {
        return None;
    }
    let (major, rest) = rest.split_at(major_length);
    let rest = rest.strip_prefix('.')?;
    let minor_length = digits(rest);
    if minor_length == 0 {
        return None;
    }
    let (minor, rest) = rest.split_at(minor_length);
    if !(rest.is_empty() || rest.starts_with(['.', '+', '-'])) {
        return None;
    }
    // parseInt of the digits: the nearest double, as JavaScript reads a long one.
    Some(KubernetesVersion {
        major: major.parse::<f64>().ok()?,
        minor: minor.parse::<f64>().ok()?,
    })
}

/// `compareKubernetesVersions`: negative, zero or positive, as `a` is older, the same
/// or newer.
pub fn compare_kubernetes_versions(a: &KubernetesVersion, b: &KubernetesVersion) -> f64 {
    if a.major != b.major {
        a.major - b.major
    } else {
        a.minor - b.minor
    }
}

/// `isAtLeastMinor`: whether the version is 1.`minor` or later.
pub fn is_at_least_minor(version: &KubernetesVersion, minor: f64) -> bool {
    compare_kubernetes_versions(version, &KubernetesVersion { major: 1.0, minor }) >= 0.0
}

/// `formatKubernetesVersion`: "1.31".
pub fn format_kubernetes_version(version: &KubernetesVersion) -> String {
    format!(
        "{}.{}",
        number_to_string(version.major),
        number_to_string(version.minor)
    )
}

/// `getNewestKubernetesVersion`: the newest of the versions given (the cluster's nodes'
/// kubelets); `None` for none.
pub fn get_newest_kubernetes_version<'a>(
    versions: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<KubernetesVersion> {
    let mut newest: Option<KubernetesVersion> = None;
    for text in versions {
        if let Some(version) = parse_kubernetes_version(text) {
            if newest.is_none_or(|newest| compare_kubernetes_versions(&version, &newest) > 0.0) {
                newest = Some(version);
            }
        }
    }
    newest
}

/// `getPodSecurityStandardVersion`: the standard a cluster of this version is scored
/// against - its own, or the newest this release knows for a newer or an unknown one.
pub fn get_pod_security_standard_version(
    cluster_version: Option<KubernetesVersion>,
) -> KubernetesVersion {
    match cluster_version {
        Some(version)
            if compare_kubernetes_versions(&version, &NEWEST_POD_SECURITY_STANDARD) <= 0.0 =>
        {
            version
        }
        _ => NEWEST_POD_SECURITY_STANDARD,
    }
}

#[cfg(test)]
mod tests;
