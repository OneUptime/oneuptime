//! PostgreSQL and Redshift connection-string host parsing and server-mode safety validation,
//! shared by [`crate::engines::redshift`] and the server's Data Observability collector.

use ou_http_kit::Hosts;
use std::net::IpAddr;

/// Refusal when a connection string asks OneUptime's server to connect via a local Unix socket.
pub const SOCKET_PATH_REFUSAL: &str = "A database reached through a local socket cannot be connected from OneUptime's servers. Connect it through a probe.";

/// Query or libpq conninfo parameters that read local files on the connecting machine.
pub const POSTGRES_FILE_PARAMETERS: &[&str] = &[
    "sslrootcert",
    "ssl-root-cert",
    "ssl-ca",
    "sslcert",
    "ssl-cert",
    "sslkey",
    "ssl-key",
    "sslcrl",
    "sslcrldir",
    "sslpassword",
    "passfile",
    "pgpassfile",
    "service",
    "servicefile",
];

/// Refusal when a PostgreSQL/Redshift connection string names a local file parameter on the server.
pub const POSTGRES_FILE_REFUSAL: &str = "sslrootcert, sslcert and sslkey name files on the machine that connects, so OneUptime's servers cannot use them. Use sslmode=verify-full to check the server against public certificate authorities, or connect it through a probe.";

/// Refusal when a PostgreSQL/Redshift connection string sets unsafe `options` flags on the server.
pub const POSTGRES_OPTIONS_REFUSAL: &str = "The PostgreSQL options parameter cannot override server session settings on OneUptime's servers. Connect the database through a probe if custom startup options are required.";

/// Strictly parses libpq `key=value` / `key = 'escaped\'value'` conninfo strings, preserving
/// every occurrence of every key (lowercased) so repeated `host=`, `hostaddr=`, or file-reading
/// parameters cannot slip past validation.
pub fn parse_libpq_pairs(value: &str) -> Result<Vec<(String, String)>, String> {
    let chars: Vec<char> = value.chars().collect();
    let mut pairs = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let key_start = i;
        while i < chars.len() && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '-'))
        {
            i += 1;
        }
        if i == key_start {
            return Err("Malformed PostgreSQL connection string.".to_string());
        }
        let key: String = chars[key_start..i]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if chars.get(i) != Some(&'=') {
            return Err("Malformed PostgreSQL connection string.".to_string());
        }
        i += 1;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if chars.get(i) == Some(&'\'') {
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' {
                    if i + 1 >= chars.len() {
                        return Err(
                            "Malformed PostgreSQL connection string: unterminated escape."
                                .to_string(),
                        );
                    }
                    val.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == '\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                val.push(chars[i]);
                i += 1;
            }
            if !closed {
                return Err(
                    "Malformed PostgreSQL connection string: unterminated quoted value."
                        .to_string(),
                );
            }
        } else {
            while i < chars.len() && !chars[i].is_whitespace() {
                if chars[i] == '\\' {
                    if i + 1 >= chars.len() {
                        return Err(
                            "Malformed PostgreSQL connection string: unterminated escape."
                                .to_string(),
                        );
                    }
                    val.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                val.push(chars[i]);
                i += 1;
            }
        }
        pairs.push((key, val));
    }
    Ok(pairs)
}

/// Whether a PostgreSQL URL query parameter name uses sqlx's `options[NAME]=VALUE` shorthand
/// (case-insensitive).
pub fn is_postgres_options_bracket_param(key: &str) -> bool {
    key.get(..8)
        .is_some_and(|start| start.eq_ignore_ascii_case("options["))
}

/// Whether a PostgreSQL `options` parameter carries backend CLI/GUC flags (such as `-c`, `--`,
/// `-W`, or backslash-escaped variants `\-c` / `\--` that PostgreSQL's `pg_split_opts()`
/// unescapes at session startup), while still permitting benign router tags such as
/// `endpoint=ep-cool`.
pub fn has_unsafe_postgres_options(options_value: &str) -> bool {
    let mut chars = options_value.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none() {
            return false;
        }
        let mut token = String::new();
        while let Some(ch) = chars.next() {
            if ch.is_whitespace() {
                break;
            }
            if ch == '\\' {
                match chars.next() {
                    Some(escaped) => token.push(escaped),
                    None => return true,
                }
            } else {
                token.push(ch);
            }
        }
        if token.starts_with('-') {
            return true;
        }
    }
}

fn names_any(url: &url::Url, names: &[&str]) -> bool {
    url.query_pairs()
        .any(|(key, _)| names.iter().any(|name| key.eq_ignore_ascii_case(name)))
}

fn named_hosts(url: &url::Url, names: &[&str]) -> Vec<String> {
    url.query_pairs()
        .filter(|(key, _)| names.iter().any(|name| key.eq_ignore_ascii_case(name)))
        .map(|(_, host)| host.into_owned())
        .collect()
}

/// Extracts every host or `hostaddr` named by a PostgreSQL or Redshift connection string.
/// When `enforce_server_safety` is `true`, refuses local file parameters, Unix socket paths,
/// and unsafe `options=` session overrides.
pub fn extract_postgres_hosts(
    connection_string: &str,
    enforce_server_safety: bool,
) -> Result<Vec<String>, String> {
    let value = connection_string.trim();
    let hosts = if value.contains("://") {
        let url = url::Url::parse(value).map_err(|e| e.to_string())?;
        if enforce_server_safety {
            if names_any(&url, POSTGRES_FILE_PARAMETERS) {
                return Err(POSTGRES_FILE_REFUSAL.to_string());
            }
            if url.query_pairs().any(|(k, v)| {
                is_postgres_options_bracket_param(&k)
                    || (k.eq_ignore_ascii_case("options") && has_unsafe_postgres_options(&v))
            }) {
                return Err(POSTGRES_OPTIONS_REFUSAL.to_string());
            }
        }
        let mut out = Vec::new();
        if let Some(host) = url.host_str() {
            if !host.is_empty() {
                out.push(host.to_string());
            }
        }
        for raw in named_hosts(&url, &["host", "hostaddr"]) {
            for part in raw.split(',') {
                let p = part.trim();
                if p.is_empty() {
                    continue;
                }
                if enforce_server_safety && (p.starts_with('/') || p.starts_with('@')) {
                    return Err(SOCKET_PATH_REFUSAL.to_string());
                }
                out.push(p.to_string());
            }
        }
        out
    } else {
        let pairs = parse_libpq_pairs(value)?;
        let mut out = Vec::new();
        for (k, v) in pairs {
            if enforce_server_safety {
                if POSTGRES_FILE_PARAMETERS.contains(&k.as_str()) {
                    return Err(POSTGRES_FILE_REFUSAL.to_string());
                }
                if k == "options" && has_unsafe_postgres_options(&v) {
                    return Err(POSTGRES_OPTIONS_REFUSAL.to_string());
                }
            }
            if k == "host" || k == "hostaddr" {
                for part in v.split(',') {
                    let p = part.trim();
                    if p.is_empty() {
                        continue;
                    }
                    if enforce_server_safety && (p.starts_with('/') || p.starts_with('@')) {
                        return Err(SOCKET_PATH_REFUSAL.to_string());
                    }
                    out.push(p.to_string());
                }
            }
        }
        out
    };
    if hosts.is_empty() && enforce_server_safety {
        return Err(SOCKET_PATH_REFUSAL.to_string());
    }
    Ok(hosts)
}

/// Returns the effective (last) explicit `hostaddr` in a PostgreSQL/Redshift connection string.
pub fn last_postgres_hostaddr(connection_string: &str) -> Result<Option<String>, String> {
    let value = connection_string.trim();
    if value.contains("://") {
        let url = url::Url::parse(value).map_err(|e| e.to_string())?;
        Ok(named_hosts(&url, &["hostaddr"])
            .into_iter()
            .flat_map(|v| v.split(',').map(str::to_string).collect::<Vec<_>>())
            .rfind(|v| !v.is_empty()))
    } else {
        let pairs = parse_libpq_pairs(value)?;
        Ok(pairs
            .into_iter()
            .filter(|(k, _)| k == "hostaddr")
            .flat_map(|(_, v)| v.split(',').map(str::to_string).collect::<Vec<_>>())
            .rfind(|v| !v.is_empty()))
    }
}

/// Validates every host named in `connection_string` via `hosts` and returns the approved IPs
/// for the effective dial target of `options`.
pub async fn resolve_postgres_dial_addresses(
    connection_string: &str,
    options: &sqlx::postgres::PgConnectOptions,
    hosts: &dyn Hosts,
    enforce_server_safety: bool,
) -> Result<Vec<IpAddr>, String> {
    let port = options.get_port();
    for host in extract_postgres_hosts(connection_string, enforce_server_safety)? {
        let resolved = hosts.addresses(&host, port).await?;
        if resolved.is_empty() {
            return Err(format!("Database host {host} could not be reached."));
        }
    }
    if enforce_server_safety && options.get_socket().is_some() {
        return Err(SOCKET_PATH_REFUSAL.to_string());
    }
    let dial_host = if let Some(addr) = last_postgres_hostaddr(connection_string)? {
        addr
    } else {
        options.get_host().to_string()
    };
    let resolved = hosts.addresses(&dial_host, port).await?;
    if resolved.is_empty() {
        return Err(format!("Database host {dial_host} could not be reached."));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_options_refuses_backslash_escaped_flags_and_bracket_params() {
        for bad in [
            "-c role=admin",
            "--default_transaction_read_only=off",
            "-W 5",
            r"\-c role=admin",
            r"\--work_mem=2GB",
            r"endpoint=ep-cool \-c role=admin",
            r"endpoint=ep-cool\",
        ] {
            assert!(
                has_unsafe_postgres_options(bad),
                "must refuse options value: {bad}"
            );
        }
        assert!(!has_unsafe_postgres_options("endpoint=ep-cool"));
        assert!(!has_unsafe_postgres_options("   "));

        for bad_url in [
            "postgres://u:p@db.example.com/app?options=%5C-c%20role%3Dadmin",
            "postgres://u:p@db.example.com/app?options[role]=admin",
            "postgres://u:p@db.example.com/app?OPTIONS[work_mem]=2GB",
            r"host=db.example.com options='\\-c work_mem=2GB'",
        ] {
            assert_eq!(
                extract_postgres_hosts(bad_url, true),
                Err(POSTGRES_OPTIONS_REFUSAL.to_string()),
                "must refuse: {bad_url}"
            );
        }
        assert_eq!(
            extract_postgres_hosts(
                "postgres://u:p@ep-cool.us-east-2.aws.neon.tech/db?options=endpoint%3Dep-cool",
                true
            ),
            Ok(vec!["ep-cool.us-east-2.aws.neon.tech".to_string()])
        );
    }
}
