//! Pre-restore `ENCRYPTION_SECRET` check: ports `Scripts/Install/EncryptionKeyCheck.js`.
//!
//! Reads the `pg_restore --data-only` COPY script of `InstanceEncryptionKeyCheck`,
//! `EncryptionSecretPendingRehash`, and the legacy credential sample tables, and
//! reports whether `ENCRYPTION_SECRET` (and `ENCRYPTION_SECRET_PREVIOUS` during a
//! rotation) in `config.env` decrypts the backup.

use ou_crypto::{decrypt_strict, ENCRYPTED_VALUE_PREFIX};

use crate::settings::Environment;

/// Known plaintext encrypted inside `InstanceEncryptionKeyCheck.keyCheck` and `rotationKeyCheck`.
pub const ENCRYPTION_KEY_CHECK_TEXT: &str = "oneuptime-encryption-key-check";

/// Table storing the instance's encryption key check row.
pub const KEY_CHECK_TABLE: &str = "InstanceEncryptionKeyCheck";

/// Column storing the current key check ciphertext.
pub const KEY_CHECK_COLUMN: &str = "keyCheck";

/// Column storing the rotation target key check ciphertext.
pub const ROTATION_KEY_CHECK_COLUMN: &str = "rotationKeyCheck";

/// Table storing credentials still hashed under the previous encryption secret.
pub const PENDING_REHASH_TABLE: &str = "EncryptionSecretPendingRehash";

/// Small credential-holding tables inspected for backups created before `InstanceEncryptionKeyCheck`.
pub const SAMPLE_TABLES: [&str; 9] = [
    "GlobalConfig",
    "ProjectSMTPConfig",
    "ProjectCallSMSConfig",
    "Probe",
    "TelemetryIngestionKey",
    "ProjectOIDC",
    "GlobalOIDC",
    "WorkflowVariable",
    "MonitorSecret",
];

/// Maximum number of encrypted credential values sampled from `SAMPLE_TABLES`.
pub const MAX_SAMPLE: usize = 24;

/// Exit code when `config.env`'s keys match the backup.
pub const EXIT_MATCHES: i32 = 0;

/// Exit code when the backup cannot be verified (no check/sample, partial sample, or `*_FILE`).
pub const EXIT_CANNOT_TELL: i32 = 2;

/// Exit code when `config.env`'s key(s) do not decrypt the backup.
pub const EXIT_DOES_NOT_MATCH: i32 = 3;

/// Exit code when the backup was made mid-rotation and `config.env` holds only one of its two keys.
pub const EXIT_NEEDS_BOTH_KEYS: i32 = 4;

const SECRET_NAME: &str = "ENCRYPTION_SECRET";
const PREVIOUS_SECRET_NAME: &str = "ENCRYPTION_SECRET_PREVIOUS";

const KEEP_BOTH_KEYS: &str = "OneUptime reads the backup while both keys are set: keep both set, and once the restore is done, run npm run rotate-encryption-secret -- --apply, which encrypts again with ENCRYPTION_SECRET what the restored data holds under ENCRYPTION_SECRET_PREVIOUS.";

/// Parsed summary of `pg_restore --data-only` output for the key-check tables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyCheckDump {
    /// Ciphertext in `InstanceEncryptionKeyCheck.keyCheck`, if present.
    pub key_check: Option<String>,
    /// Ciphertext in `InstanceEncryptionKeyCheck.rotationKeyCheck`, if present.
    pub rotation_key_check: Option<String>,
    /// Whether `InstanceEncryptionKeyCheck` has the `rotationKeyCheck` column.
    pub has_rotation_column: bool,
    /// Number of rows in `EncryptionSecretPendingRehash`.
    pub pending_rehash: usize,
    /// Up to [`MAX_SAMPLE`] encrypted values from `SAMPLE_TABLES`.
    pub sample: Vec<String>,
}

/// Result of checking a backup dump against `config.env`'s encryption secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheckAnswer {
    /// Exit status matching `EncryptionKeyCheck.js` (0, 2, 3, or 4).
    pub exit_code: i32,
    /// Operator-facing explanation line (or two lines when `pending_rehash > 0`).
    pub line: String,
}

#[derive(Debug, Clone, Copy)]
struct NamedKey<'a> {
    name: &'static str,
    secret: &'a str,
}

fn unquote(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.len() > 1 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].replace("\"\"", "\"")
    } else {
        trimmed.to_string()
    }
}

fn parse_copy_header(line: &str) -> Option<(String, Vec<String>)> {
    let rest = line.strip_prefix("COPY")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let before_stdin = rest.trim_end().strip_suffix("stdin;")?;
    let before_from = before_stdin.trim_end().strip_suffix("FROM")?;
    if !before_from.ends_with(char::is_whitespace) {
        return None;
    }
    let before_from = before_from.trim();
    let close_paren = before_from.rfind(')')?;
    if close_paren + 1 != before_from.len() {
        return None;
    }
    let open_paren = before_from[..close_paren].find('(')?;
    let table_part = before_from[..open_paren].trim();
    if table_part.is_empty() {
        return None;
    }
    let cols_part = &before_from[open_paren + 1..close_paren];
    let table = table_part
        .split('.')
        .next_back()
        .map(unquote)
        .unwrap_or_default();
    let columns = cols_part.split(',').map(unquote).collect();
    Some((table, columns))
}

fn is_value<'a>(field: Option<&&'a str>) -> Option<&'a str> {
    field
        .copied()
        .filter(|value| !value.is_empty() && *value != "\\N")
}

/// Parses `pg_restore --data-only` stdout for the key-check and sample tables.
pub fn read_dump(script: &str) -> KeyCheckDump {
    let mut dump = KeyCheckDump::default();
    let mut table: Option<String> = None;
    let mut columns: Vec<String> = Vec::new();

    for raw_line in script.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if table.is_none() {
            if let Some((parsed_table, parsed_columns)) = parse_copy_header(line) {
                if parsed_table == KEY_CHECK_TABLE {
                    dump.has_rotation_column = parsed_columns
                        .iter()
                        .any(|col| col == ROTATION_KEY_CHECK_COLUMN);
                }
                table = Some(parsed_table);
                columns = parsed_columns;
            }
            continue;
        }

        if line == "\\." {
            table = None;
            continue;
        }

        let current_table = table.as_deref().unwrap_or_default();
        if current_table == KEY_CHECK_TABLE {
            let fields: Vec<&str> = line.split('\t').collect();
            let key_idx = columns.iter().position(|col| col == KEY_CHECK_COLUMN);
            if dump.key_check.is_none() {
                if let Some(field) = key_idx.and_then(|idx| is_value(fields.get(idx))) {
                    let rotation_idx = columns
                        .iter()
                        .position(|col| col == ROTATION_KEY_CHECK_COLUMN);
                    dump.key_check = Some(field.to_string());
                    dump.rotation_key_check = rotation_idx
                        .and_then(|idx| is_value(fields.get(idx)))
                        .map(str::to_string);
                }
            }
            continue;
        }

        if current_table == PENDING_REHASH_TABLE {
            if !line.is_empty() {
                dump.pending_rehash += 1;
            }
            continue;
        }

        for field in line.split('\t') {
            if dump.sample.len() < MAX_SAMPLE && field.starts_with(ENCRYPTED_VALUE_PREFIX) {
                dump.sample.push(field.to_string());
            }
        }
    }

    dump
}

fn keys_of<'a>(secret: Option<&'a str>, previous_secret: Option<&'a str>) -> Vec<NamedKey<'a>> {
    let effective_secret = secret.filter(|s| !s.is_empty()).unwrap_or("secret");
    let mut keys = vec![NamedKey {
        name: SECRET_NAME,
        secret: effective_secret,
    }];
    if let Some(previous) = previous_secret.filter(|p| !p.is_empty() && *p != effective_secret) {
        keys.push(NamedKey {
            name: PREVIOUS_SECRET_NAME,
            secret: previous,
        });
    }
    keys
}

fn key_of_check(check_value: &str, keys: &[NamedKey<'_>]) -> Option<&'static str> {
    keys.iter()
        .find(|key| {
            decrypt_strict(check_value, key.secret).as_deref() == Some(ENCRYPTION_KEY_CHECK_TEXT)
        })
        .map(|key| key.name)
}

fn key_names_of(keys: &[NamedKey<'_>]) -> String {
    keys.iter()
        .map(|key| key.name)
        .collect::<Vec<_>>()
        .join(" or ")
}

fn judge_key_check(dump: &KeyCheckDump, keys: &[NamedKey<'_>]) -> KeyCheckAnswer {
    let key_check = dump.key_check.as_deref().unwrap_or_default();
    let rotation_key_check = dump.rotation_key_check.as_deref();
    let check_key = key_of_check(key_check, keys);
    let rotation_key = rotation_key_check.and_then(|value| key_of_check(value, keys));

    if check_key.is_none() {
        if let Some(rot_key) = rotation_key {
            return KeyCheckAnswer {
                exit_code: EXIT_NEEDS_BOTH_KEYS,
                line: format!(
                    "This backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold the key the rotation replaced: the rotation's key check decrypts with {rot_key} in config.env, the key it went to, and its key check with no key in config.env. What the rotation had not encrypted again yet would read as empty."
                ),
            };
        }

        let base = if keys.len() > 1 {
            "This backup's key check decrypts with neither ENCRYPTION_SECRET nor ENCRYPTION_SECRET_PREVIOUS in config.env."
        } else {
            "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env."
        };
        let line = if rotation_key_check.is_some() {
            format!(
                "{base} The installation that made it had begun a rotation of ENCRYPTION_SECRET: if the rotation had not finished, the backup needs ENCRYPTION_SECRET_PREVIOUS too, as that installation had it."
            )
        } else {
            base.to_string()
        };
        return KeyCheckAnswer {
            exit_code: EXIT_DOES_NOT_MATCH,
            line,
        };
    }

    let matched_check_key = check_key.unwrap_or(SECRET_NAME);
    if rotation_key_check.is_some() && rotation_key.is_none() {
        return KeyCheckAnswer {
            exit_code: EXIT_NEEDS_BOTH_KEYS,
            line: format!(
                "This backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold the key the rotation went to: its key check decrypts with {matched_check_key} in config.env, the key the rotation replaced, and the rotation's key check with no key in config.env. What the rotation had already encrypted again would read as empty."
            ),
        };
    }

    if let Some(rot_key) = rotation_key.filter(|rot| *rot != matched_check_key) {
        return KeyCheckAnswer {
            exit_code: EXIT_MATCHES,
            line: format!(
                "This backup was made during a rotation of ENCRYPTION_SECRET, and config.env holds both of its keys: its key check decrypts with {matched_check_key}, the key the rotation replaced, and the rotation's key check with {rot_key}, the key it went to. {KEEP_BOTH_KEYS}"
            ),
        };
    }

    if matched_check_key == SECRET_NAME {
        KeyCheckAnswer {
            exit_code: EXIT_MATCHES,
            line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.".to_string(),
        }
    } else {
        KeyCheckAnswer {
            exit_code: EXIT_MATCHES,
            line: format!(
                "ENCRYPTION_SECRET_PREVIOUS in config.env is the key this backup was encrypted with: its key check decrypts with it. {KEEP_BOTH_KEYS}"
            ),
        }
    }
}

fn judge_sample(dump: &KeyCheckDump, keys: &[NamedKey<'_>]) -> KeyCheckAnswer {
    let named = key_names_of(keys);
    let count = dump.sample.len();
    if count == 0 {
        return KeyCheckAnswer {
            exit_code: EXIT_CANNOT_TELL,
            line: format!(
                "This backup holds no key check and no stored credential to read, so it cannot say whether {named} in config.env is its key."
            ),
        };
    }

    let mut unread = 0usize;
    let mut only_previous = 0usize;
    for ciphertext in &dump.sample {
        if let Some(primary) = keys.first() {
            if decrypt_strict(ciphertext, primary.secret).is_some_and(|plain| !plain.is_empty()) {
                continue;
            }
        }
        if let Some(previous) = keys.get(1) {
            if decrypt_strict(ciphertext, previous.secret).is_some_and(|plain| !plain.is_empty()) {
                only_previous += 1;
                continue;
            }
        }
        unread += 1;
    }

    if unread == 0 {
        let line = if only_previous == 0 {
            format!(
                "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: the {count} stored credentials read decrypt with it."
            )
        } else {
            format!(
                "The {count} stored credentials read from this backup decrypt with the keys in config.env, {only_previous} of them only with ENCRYPTION_SECRET_PREVIOUS. {KEEP_BOTH_KEYS}"
            )
        };
        return KeyCheckAnswer {
            exit_code: EXIT_MATCHES,
            line,
        };
    }

    if unread == count {
        KeyCheckAnswer {
            exit_code: EXIT_DOES_NOT_MATCH,
            line: format!(
                "None of the {count} stored credentials read from this backup decrypt with {named} in config.env."
            ),
        }
    } else {
        KeyCheckAnswer {
            exit_code: EXIT_CANNOT_TELL,
            line: format!(
                "{unread} of the {count} stored credentials read from this backup do not decrypt with {named} in config.env, and the others do: they will read as empty after the restore."
            ),
        }
    }
}

fn pending_rehash_line(count: usize, keys: &[NamedKey<'_>]) -> String {
    let noun = if count == 1 {
        "password, API key or token"
    } else {
        "passwords, API keys or tokens"
    };
    let listed = format!(
        "This backup lists {count} {noun} not presented since its rotation of ENCRYPTION_SECRET began, which may still be hashed with the key that rotation replaced:"
    );
    if keys.len() > 1 {
        format!(
            "{listed} keep ENCRYPTION_SECRET_PREVIOUS set to that key after the restore, until npm run rotate-encryption-secret lists nothing left to hash again (or you have reissued what it lists)."
        )
    } else {
        format!(
            "{listed} each is refused, and a user signs in only after resetting their password, unless ENCRYPTION_SECRET_PREVIOUS in config.env is set to that key before the restore, and kept until npm run rotate-encryption-secret lists nothing left to hash again. OneUptime, started on the backup without it, ends the rotation and empties the list."
        )
    }
}

/// Evaluates a parsed dump against `ENCRYPTION_SECRET` and `ENCRYPTION_SECRET_PREVIOUS`.
pub fn judge(
    dump: &KeyCheckDump,
    secret: Option<&str>,
    previous_secret: Option<&str>,
    rollback: bool,
) -> KeyCheckAnswer {
    let ignores_previous =
        rollback && !dump.has_rotation_column && keys_of(secret, previous_secret).len() > 1;
    let keys = keys_of(
        secret,
        if ignores_previous {
            None
        } else {
            previous_secret
        },
    );
    let answer = if dump.key_check.is_some() {
        judge_key_check(dump, &keys)
    } else {
        judge_sample(dump, &keys)
    };

    if ignores_previous && answer.exit_code != EXIT_MATCHES {
        return KeyCheckAnswer {
            exit_code: answer.exit_code,
            line: format!(
                "{} The release this rollback goes back to is from before rotations of ENCRYPTION_SECRET, and reads ENCRYPTION_SECRET only: ENCRYPTION_SECRET_PREVIOUS was not tried.",
                answer.line
            ),
        };
    }

    if answer.exit_code != EXIT_MATCHES || dump.pending_rehash == 0 {
        return answer;
    }

    KeyCheckAnswer {
        exit_code: answer.exit_code,
        line: format!(
            "{}\n{}",
            answer.line,
            pending_rehash_line(dump.pending_rehash, &keys)
        ),
    }
}

/// Returns [`EXIT_CANNOT_TELL`] when `ENCRYPTION_SECRET_FILE` or `ENCRYPTION_SECRET_PREVIOUS_FILE` is set.
pub fn key_file_answer(env: &Environment) -> Option<KeyCheckAnswer> {
    let file = env.get("ENCRYPTION_SECRET_FILE").unwrap_or_default().trim();
    let previous_file = env
        .get("ENCRYPTION_SECRET_PREVIOUS_FILE")
        .unwrap_or_default()
        .trim();

    if file.is_empty() && previous_file.is_empty() {
        return None;
    }

    if !file.is_empty() && !previous_file.is_empty() {
        return Some(KeyCheckAnswer {
            exit_code: EXIT_CANNOT_TELL,
            line: format!(
                "ENCRYPTION_SECRET is read from {file} (ENCRYPTION_SECRET_FILE) and ENCRYPTION_SECRET_PREVIOUS from {previous_file} (ENCRYPTION_SECRET_PREVIOUS_FILE) inside OneUptime's containers, so this backup's keys were not checked: make sure those files hold the keys of the installation that made this backup."
            ),
        });
    }

    if !previous_file.is_empty() {
        return Some(KeyCheckAnswer {
            exit_code: EXIT_CANNOT_TELL,
            line: format!(
                "ENCRYPTION_SECRET_PREVIOUS is read from {previous_file}, the file ENCRYPTION_SECRET_PREVIOUS_FILE in config.env names, inside OneUptime's containers, so this backup's keys were not checked: make sure ENCRYPTION_SECRET and that file hold the keys of the installation that made this backup."
            ),
        });
    }

    Some(KeyCheckAnswer {
        exit_code: EXIT_CANNOT_TELL,
        line: format!(
            "ENCRYPTION_SECRET is read from {file}, the file ENCRYPTION_SECRET_FILE in config.env names, inside OneUptime's containers, so this backup's key was not checked: make sure that file holds the key of the installation that made this backup."
        ),
    })
}

/// Checks a `pg_restore --data-only` script against `env`, respecting `*_FILE` overrides.
pub fn check_dump_script(script: &str, env: &Environment, rollback: bool) -> KeyCheckAnswer {
    if let Some(answer) = key_file_answer(env) {
        return answer;
    }
    judge(
        &read_dump(script),
        env.get(SECRET_NAME),
        env.get(PREVIOUS_SECRET_NAME),
        rollback,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use ou_crypto::encrypt;

    use super::*;
    use crate::settings::Settings;

    fn env_of(pairs: &[(&str, &str)]) -> Environment {
        let config = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect::<String>();
        Environment::new(Settings::parse(&config), HashMap::new())
    }

    #[test]
    fn key_check_matches_current_previous_and_rotation_states() {
        let check_old = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "old-secret");
        let check_new = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "new-secret");

        // Single key matches
        let script = format!(
            "COPY public.\"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\", \"rotationKeyCheck\") FROM stdin;\n1\t{check_new}\t\\N\n\\.\n"
        );
        let ans = check_dump_script(
            &script,
            &env_of(&[("ENCRYPTION_SECRET", "new-secret")]),
            false,
        );
        assert_eq!(ans.exit_code, EXIT_MATCHES);
        assert!(ans
            .line
            .contains("ENCRYPTION_SECRET in config.env is the key this backup was encrypted with"));

        // Wrong key -> exit 3
        let ans = check_dump_script(&script, &env_of(&[("ENCRYPTION_SECRET", "wrong")]), false);
        assert_eq!(ans.exit_code, EXIT_DOES_NOT_MATCH);
        assert!(ans.line.contains("does not decrypt with ENCRYPTION_SECRET"));

        // Previous key matches -> exit 0 with keep both keys guidance
        let ans = check_dump_script(
            &script,
            &env_of(&[
                ("ENCRYPTION_SECRET", "other"),
                ("ENCRYPTION_SECRET_PREVIOUS", "new-secret"),
            ]),
            false,
        );
        assert_eq!(ans.exit_code, EXIT_MATCHES);
        assert!(ans
            .line
            .contains("ENCRYPTION_SECRET_PREVIOUS in config.env is the key"));

        // Mid-rotation dump (keyCheck=old, rotationKeyCheck=new)
        let mid_rotation = format!(
            "COPY public.\"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\", \"rotationKeyCheck\") FROM stdin;\n1\t{check_old}\t{check_new}\n\\.\nCOPY public.\"EncryptionSecretPendingRehash\" (\"_id\") FROM stdin;\na\nb\n\\.\n"
        );
        // Only new key -> exit 4
        let ans = check_dump_script(
            &mid_rotation,
            &env_of(&[("ENCRYPTION_SECRET", "new-secret")]),
            false,
        );
        assert_eq!(ans.exit_code, EXIT_NEEDS_BOTH_KEYS);
        assert!(ans
            .line
            .contains("does not hold the key the rotation replaced"));

        // Only old key -> exit 4
        let ans = check_dump_script(
            &mid_rotation,
            &env_of(&[("ENCRYPTION_SECRET", "old-secret")]),
            false,
        );
        assert_eq!(ans.exit_code, EXIT_NEEDS_BOTH_KEYS);
        assert!(ans
            .line
            .contains("does not hold the key the rotation went to"));

        // Neither key -> exit 3 mentioning begun rotation
        let ans = check_dump_script(
            &mid_rotation,
            &env_of(&[
                ("ENCRYPTION_SECRET", "wrong-a"),
                ("ENCRYPTION_SECRET_PREVIOUS", "wrong-b"),
            ]),
            false,
        );
        assert_eq!(ans.exit_code, EXIT_DOES_NOT_MATCH);
        assert!(ans
            .line
            .contains("neither ENCRYPTION_SECRET nor ENCRYPTION_SECRET_PREVIOUS"));
        assert!(ans
            .line
            .contains("had begun a rotation of ENCRYPTION_SECRET"));

        // Both keys -> exit 0 + pending rehash count (2)
        let ans = check_dump_script(
            &mid_rotation,
            &env_of(&[
                ("ENCRYPTION_SECRET", "new-secret"),
                ("ENCRYPTION_SECRET_PREVIOUS", "old-secret"),
            ]),
            false,
        );
        assert_eq!(ans.exit_code, EXIT_MATCHES);
        assert!(ans.line.contains("holds both of its keys"));
        assert!(ans
            .line
            .contains("This backup lists 2 passwords, API keys or tokens"));
        assert!(ans
            .line
            .contains("keep ENCRYPTION_SECRET_PREVIOUS set to that key"));
    }

    #[test]
    fn rollback_pre_rotation_dump_ignores_previous_secret() {
        let check_old = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "old-secret");
        let legacy = format!(
            "COPY public.\"InstanceEncryptionKeyCheck\" (\"_id\", \"keyCheck\") FROM stdin;\n1\t{check_old}\n\\.\n"
        );
        let env = env_of(&[
            ("ENCRYPTION_SECRET", "new-secret"),
            ("ENCRYPTION_SECRET_PREVIOUS", "old-secret"),
        ]);
        let normal = check_dump_script(&legacy, &env, false);
        assert_eq!(normal.exit_code, EXIT_MATCHES);

        let rollback = check_dump_script(&legacy, &env, true);
        assert_eq!(rollback.exit_code, EXIT_DOES_NOT_MATCH);
        assert!(rollback
            .line
            .contains("ENCRYPTION_SECRET_PREVIOUS was not tried"));
    }

    #[test]
    fn sample_tables_and_key_file_answers_match_js() {
        let c1 = encrypt("smtp-password-1", "key-a");
        let c2 = encrypt("smtp-password-2", "key-b");

        let only_a = format!(
            "COPY public.\"ProjectSMTPConfig\" (\"_id\", \"password\") FROM stdin;\n1\t{c1}\n\\.\n"
        );
        let ok = check_dump_script(&only_a, &env_of(&[("ENCRYPTION_SECRET", "key-a")]), false);
        assert_eq!(ok.exit_code, EXIT_MATCHES);
        assert!(ok
            .line
            .contains("the 1 stored credentials read decrypt with it"));

        let bad = check_dump_script(&only_a, &env_of(&[("ENCRYPTION_SECRET", "wrong")]), false);
        assert_eq!(bad.exit_code, EXIT_DOES_NOT_MATCH);
        assert!(bad.line.contains("None of the 1 stored credentials"));

        let mixed = format!(
            "COPY public.\"ProjectSMTPConfig\" (\"_id\", \"password\") FROM stdin;\n1\t{c1}\n2\t{c2}\n\\.\n"
        );
        let partial = check_dump_script(&mixed, &env_of(&[("ENCRYPTION_SECRET", "key-a")]), false);
        assert_eq!(partial.exit_code, EXIT_CANNOT_TELL);
        assert!(partial.line.contains("1 of the 2 stored credentials"));

        let both = check_dump_script(
            &mixed,
            &env_of(&[
                ("ENCRYPTION_SECRET", "key-a"),
                ("ENCRYPTION_SECRET_PREVIOUS", "key-b"),
            ]),
            false,
        );
        assert_eq!(both.exit_code, EXIT_MATCHES);
        assert!(both
            .line
            .contains("1 of them only with ENCRYPTION_SECRET_PREVIOUS"));

        let empty = check_dump_script("", &env_of(&[]), false);
        assert_eq!(empty.exit_code, EXIT_CANNOT_TELL);
        assert!(empty
            .line
            .contains("holds no key check and no stored credential"));

        let file_only = check_dump_script(
            &only_a,
            &env_of(&[("ENCRYPTION_SECRET_FILE", "/run/secrets/enc")]),
            false,
        );
        assert_eq!(file_only.exit_code, EXIT_CANNOT_TELL);
        assert!(file_only.line.contains("ENCRYPTION_SECRET_FILE"));

        let prev_file = check_dump_script(
            &only_a,
            &env_of(&[("ENCRYPTION_SECRET_PREVIOUS_FILE", "/run/secrets/prev")]),
            false,
        );
        assert_eq!(prev_file.exit_code, EXIT_CANNOT_TELL);
        assert!(prev_file.line.contains("ENCRYPTION_SECRET_PREVIOUS_FILE"));

        let both_files = check_dump_script(
            &only_a,
            &env_of(&[
                ("ENCRYPTION_SECRET_FILE", "/run/secrets/enc"),
                ("ENCRYPTION_SECRET_PREVIOUS_FILE", "/run/secrets/prev"),
            ]),
            false,
        );
        assert_eq!(both_files.exit_code, EXIT_CANNOT_TELL);
        assert!(
            both_files.line.contains("ENCRYPTION_SECRET_FILE")
                && both_files.line.contains("ENCRYPTION_SECRET_PREVIOUS_FILE")
        );
    }
}
