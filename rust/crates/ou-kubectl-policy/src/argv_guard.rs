//! Node's `KubectlArgvGuard` (`Runner/Utils/KubectlArgvGuard.ts`): the flags
//! no kubectl argv OneUptime AI composes may carry, refused before the
//! kubectl policy reads the argv, in Node's words.

/// Long flags refused everywhere in kubectl argv.
pub const KUBECTL_DENIED_LONG_FLAGS: &[&str] = &[
    "kubeconfig",
    "kuberc",
    "token",
    "server",
    "as",
    "context",
    "cluster",
    "user",
    "username",
    "password",
    "client-certificate",
    "client-key",
    "certificate-authority",
    "insecure-skip-tls-verify",
    "tls-server-name",
    "raw",
    "filename",
    "kustomize",
    "recursive",
    "template",
    "patch-file",
    "from-file",
    "from-env-file",
    "cert",
    "key",
    "cache-dir",
    "profile",
    "profile-output",
    "log-file",
    "log-dir",
    "v",
    "vmodule",
    "overrides",
    "override-type",
];

const OBJECT_REPLACING_LONG_FLAGS: &[&str] = &["overrides", "override-type"];
const DENIED_SHORT_FLAGS: &[char] = &['s', 'f', 'k', 'R', 'v'];
const VALUE_TAKING_SHORT_FLAGS: &[char] = &['n', 'o', 'l', 'c', 'L', 'e', 's', 'f', 'k', 'v'];
const GLOBAL_VALUE_LONG_FLAGS: &[&str] = &["namespace", "request-timeout"];
const GLOBAL_BOOLEAN_LONG_FLAGS: &[&str] = &["match-server-version"];

/// Belt-and-braces argv inspector preventing file reads, credential switches,
/// impersonation, raw API calls, and object-replacing overrides on `kubectl`.
#[derive(Debug, Clone, Copy)]
pub struct KubectlArgvGuard;

impl KubectlArgvGuard {
    /// Returns a refusal reason if `args` contains any forbidden kubectl flag, or `None`.
    pub fn get_refusal_reason(args: &[String]) -> Option<String> {
        let verb = Self::get_certain_verb(args);

        for (i, token) in args.iter().enumerate() {
            let next = args.get(i + 1).map(String::as_str).unwrap_or("");
            if !token.starts_with('-')
                || token == "-"
                || token == "--"
                || is_negative_number_token(token)
            {
                continue;
            }
            if token.starts_with("--") {
                if let Some(reason) = Self::check_long_flag(token, next, verb.as_deref()) {
                    return Some(reason);
                }
            } else if let Some(reason) = Self::check_short_cluster(token, next, verb.as_deref()) {
                return Some(reason);
            }
        }
        None
    }

    /// Identifies the kubectl verb when unambiguous (only known global flags precede it).
    pub fn get_certain_verb(args: &[String]) -> Option<String> {
        let mut i = 0;
        while i < args.len() {
            let token = &args[i];
            if !token.starts_with('-') || token == "-" {
                return Some(token.clone());
            }
            if token == "--" {
                return None;
            }
            if let Some(stripped) = token.strip_prefix("--") {
                let eq = stripped.find('=');
                let raw_name = eq.map_or(stripped, |idx| &stripped[..idx]);
                let normalized = normalize_kubectl_long_flag(raw_name);
                if GLOBAL_VALUE_LONG_FLAGS.contains(&normalized.as_str()) {
                    if eq.is_none() {
                        i += 1;
                    }
                    i += 1;
                    continue;
                }
                if GLOBAL_BOOLEAN_LONG_FLAGS.contains(&normalized.as_str()) {
                    i += 1;
                    continue;
                }
                return None;
            }
            if token.starts_with("-n") {
                if token == "-n" {
                    i += 1;
                }
                i += 1;
                continue;
            }
            return None;
        }
        None
    }

    fn check_long_flag(token: &str, next: &str, verb: Option<&str>) -> Option<String> {
        let stripped = token.strip_prefix("--").unwrap_or(token);
        let eq = stripped.find('=');
        let name = eq.map_or(stripped, |idx| &stripped[..idx]);
        let normalized = normalize_kubectl_long_flag(name);

        if normalized == "recursive" && verb == Some("explain") {
            let val = eq.map_or("", |idx| &stripped[idx + 1..]);
            if matches!(val, "" | "true" | "false") {
                return None;
            }
        }

        if OBJECT_REPLACING_LONG_FLAGS.contains(&normalized.as_str()) {
            return Some(describe_object_replacing_flag(&format!("--{name}")));
        }

        if KUBECTL_DENIED_LONG_FLAGS.contains(&normalized.as_str()) || normalized.starts_with("as-")
        {
            return Some(describe_denied_flag(&format!("--{name}")));
        }

        if normalized == "output" {
            let value = eq.map_or(next, |idx| &stripped[idx + 1..]);
            if is_file_backed_output_format(value) {
                return Some(describe_file_backed_output(value));
            }
        }

        None
    }

    fn check_short_cluster(token: &str, next: &str, verb: Option<&str>) -> Option<String> {
        let body = token.strip_prefix('-').unwrap_or(token);
        for (byte_idx, ch) in body.char_indices() {
            if ch == '=' {
                break;
            }
            if DENIED_SHORT_FLAGS.contains(&ch) {
                return Some(describe_denied_flag(&format!("-{ch}")));
            }
            if ch == 'p' && verb == Some("patch") {
                break;
            }
            if VALUE_TAKING_SHORT_FLAGS.contains(&ch) {
                let tail_start = byte_idx + ch.len_utf8();
                let mut value = &body[tail_start..];
                if let Some(after_eq) = value.strip_prefix('=') {
                    value = after_eq;
                }
                // Node reads the next token whenever the flag holds no
                // value itself, `-o=` as much as a trailing `-o`.
                if value.is_empty() {
                    value = next;
                }
                if ch == 'o' && is_file_backed_output_format(value) {
                    return Some(describe_file_backed_output(value));
                }
                break;
            }
        }
        None
    }
}

/// Node's `describeDeniedFlag` (Runner/Utils/KubectlArgvGuard.ts).
fn describe_denied_flag(flag: &str) -> String {
    format!(
        "the {flag} flag is not allowed on this Runner (OneUptime AI may only use the cluster access this Runner was given, and kubectl may never read or write files on the Runner's host, use another identity, or issue raw API requests)"
    )
}

/// Node's `describeObjectReplacingFlag`.
fn describe_object_replacing_flag(flag: &str) -> String {
    format!(
        "the {flag} flag is not allowed on this Runner (it replaces the object kubectl creates with whatever its value describes — any kind, in any namespace — so what the command changes cannot be known before it runs)"
    )
}

/// Node's `describeFileBackedOutput`.
fn describe_file_backed_output(value: &str) -> String {
    format!(
        "the output format \"{value}\" reads a template file from the Runner's host and echoes its contents; only inline output formats (json, yaml, wide, name, jsonpath=..., custom-columns=..., go-template=...) are allowed"
    )
}

/// Node's `normalizeLongFlagName`: JavaScript's lower case, `_` as `-`.
fn normalize_kubectl_long_flag(name: &str) -> String {
    name.to_lowercase().replace('_', "-")
}

fn is_negative_number_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 2 && bytes[0] == b'-' && bytes[1].is_ascii_digit()
}

/// Node's `isFileBackedOutputFormat`.
fn is_file_backed_output_format(value: &str) -> bool {
    let format = value.split('=').next().unwrap_or_default().to_lowercase();
    format.contains("file")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn guards_denied_long_short_output_and_override_flags() {
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&args(&[
                "--namespace",
                "shop",
                "--match-server-version",
                "-n",
                "prod",
                "-nshop",
                "get",
                "pods"
            ]))
            .as_deref(),
            Some("get")
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&args(&["--", "get", "pods"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&args(&["--unknown", "get"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&args(&["-x", "get"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&args(&["--namespace=shop"])),
            None
        );

        // Allowed normal commands, explain --recursive, patch -p, negative numbers, `-` and `--`.
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&args(&[
                "get", "pods", "-n", "shop", "-o", "json", "--", "-5", "-"
            ])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&args(&["explain", "pods", "--recursive=true"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&args(&[
                "patch",
                "deploy/web",
                "-p",
                r#"{"spec":{"replicas":2}}"#
            ])),
            None
        );

        // Denied flags: kubeconfig, as-group, overrides, file-backed output, short -f/-o=file.
        for bad in [
            args(&["get", "pods", "--kubeconfig=/etc/kc"]),
            args(&["get", "pods", "--as-group=system:masters"]),
            args(&["run", "x", "--overrides={}"]),
            args(&["get", "pods", "--output=go-template-file=/etc/passwd"]),
            args(&["get", "pods", "--output", "jsonpath-file=/etc/passwd"]),
            args(&["get", "pods", "-f", "/etc/passwd"]),
            args(&["get", "pods", "-o=go-template-file=/etc/passwd"]),
            args(&["get", "pods", "-o=", "go-template-file=/etc/passwd"]),
            args(&["get", "pods", "--recursive"]),
        ] {
            assert!(
                KubectlArgvGuard::get_refusal_reason(&bad).is_some(),
                "expected refusal for {bad:?}"
            );
        }
    }
}
