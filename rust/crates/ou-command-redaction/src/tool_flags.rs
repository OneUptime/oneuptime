//! The flags in which a tool takes a password and whose letter means something else everywhere
//! else: `mysql -pX`, `sqlcmd -P X`, `curl -u user:X`. Such a flag is judged only where the
//! command names its tool: earlier in the line, or earlier in an argv list printed one element
//! per line.

use crate::generic::{
    inline_value_text, is_exempt_value, replace_inline_value, INLINE_FLAG_BOUNDARY_SOURCE,
    INLINE_FLAG_VALUE_SOURCE, REDACTED_MARKER,
};
use crate::js::{self, group, replace_all, Unreadable};
use crate::url_credentials::reads_like_a_token;
use fancy_regex::Regex;
use std::sync::LazyLock;

const ATTACHED_VALUE_SOURCE: &str =
    r#"([^\s"'[\-,;&|`\])}][^\s"',;&|`\])}]*(?:,[^\s"'\-,;&|`\])}][^\s"',;&|`\])}]*)*)"#;
const SEPARATOR_SOURCE: &str = r#"[ \t]+|"\s*,\s*"|\\"\s*,\s*\\"|'\s*,\s*'"#;

/// A flag that some tools take a password in.
pub(crate) struct PasswordFlag {
    tools: &'static [&'static str],
    /// What stands between a user and the password in the flag's value; none where the value is
    /// the password itself.
    after_user: Option<char>,
    /// `-pX`.
    attached: Option<Regex>,
    /// `-p X`, and `"-p","X"` in a list.
    separated: Option<Regex>,
    /// An element of an argv list that is the flag, with what is glued to it.
    element: Option<Regex>,
}

/// `flag` is the source of an expression. Letters in front of its last one are the tool's flags
/// without a value, which may be written together with it (`curl -sSu`).
fn password_flag(
    tools: &'static [&'static str],
    flag: &str,
    after_user: Option<char>,
) -> PasswordFlag {
    // `--user=name:X`. In `-p=X` the `=` is masked with the password, as Node masked it.
    let (equals, glued) = after_user.map_or(("", ""), |_| ("=|", "=?"));
    PasswordFlag {
        tools,
        after_user,
        attached: js::regex(
            &format!("{INLINE_FLAG_BOUNDARY_SOURCE}({flag}){ATTACHED_VALUE_SOURCE}"),
            "",
        ),
        separated: js::regex(
            &format!(
                "{INLINE_FLAG_BOUNDARY_SOURCE}({flag})({equals}{SEPARATOR_SOURCE}){INLINE_FLAG_VALUE_SOURCE}"
            ),
            "",
        ),
        element: js::regex(&format!(r"^({flag}{glued})([\s\S]*)$"), ""),
    }
}

static PASSWORD_FLAGS: LazyLock<[PasswordFlag; 8]> = LazyLock::new(|| {
    [
        password_flag(
            &[
                "mysql",
                "mysqladmin",
                "mysqldump",
                "mysqlcheck",
                "mysqlimport",
                "mysqlshow",
                "mysqlpump",
                "mysqlsh",
                "mariadb",
                "mariadb-admin",
                "mariadb-dump",
                "mariadb-check",
                "mariadb-import",
                "mongo",
                "mongosh",
                "mongodump",
                "mongorestore",
                "mongoexport",
                "mongoimport",
                "mongostat",
                "mongotop",
                "sshpass",
            ],
            "-p",
            None,
        ),
        password_flag(&["redis-cli", "keydb-cli", "valkey-cli"], "-a", None),
        password_flag(&["sqlcmd"], "-[PZz]", None),
        password_flag(&["osql", "bcp", "isql", "tsql"], "-P", None),
        password_flag(
            &[
                "ldapsearch",
                "ldapadd",
                "ldapmodify",
                "ldapdelete",
                "ldapmodrdn",
                "ldapcompare",
                "ldapwhoami",
                "ldapexop",
            ],
            "-[AcCLMnNtuvVxZ]*w",
            None,
        ),
        password_flag(&["ldappasswd"], "-[AcCnNuvVxZ]*[was]", None),
        password_flag(
            &["curl"],
            r"(?:-[aBfgGiIjJklLnNOpqRsSvZ0-9#]*[uU]|--(?:proxy-)?user(?![\w-]))",
            Some(':'),
        ),
        password_flag(
            &[
                "smbclient",
                "smbget",
                "smbcacls",
                "smbcquotas",
                "smbtree",
                "rpcclient",
            ],
            r"(?:-U|--user(?![\w-]))",
            Some('%'),
        ),
    ]
});

/// One of those tools named inside a line, a path in front of it allowed.
static TOOL_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let names: Vec<&str> = PASSWORD_FLAGS
        .iter()
        .flat_map(|flag| flag.tools)
        .copied()
        .collect();
    js::regex(
        &format!(
            r#"(^|[\s/"'[(,;&|=`])({})(?=$|[\s"'\]),;&|`\\])"#,
            names.join("|")
        ),
        "",
    )
});

fn flag_of(tool: &str) -> Option<&'static PasswordFlag> {
    PASSWORD_FLAGS
        .iter()
        .find(|flag| flag.tools.contains(&tool))
}

/// The flag of the tool that an argv element names, with or without a path.
pub(crate) fn flag_of_element(element: &str) -> Option<&'static PasswordFlag> {
    flag_of(element.rsplit('/').next().unwrap_or(element))
}

impl PasswordFlag {
    /// The flag's value `value`, without its quotes, with the password in it masked; `None`
    /// where it holds none. A user that reads like a token is masked with it (`curl -u TOKEN:`).
    pub(crate) fn mask(&self, value: &str) -> Option<String> {
        let marked = |is_secret: bool, text: &str| {
            let shown = if is_secret { REDACTED_MARKER } else { text };
            shown.to_string()
        };
        let Some(separator) = self.after_user else {
            return (!is_exempt_value(value)).then(|| marked(true, value));
        };
        let (user, password) = value.split_once(separator)?;
        let hides_user = reads_like_a_token(user);
        let hides_password = !is_exempt_value(password);
        (hides_user || hides_password).then(|| {
            let user = marked(hides_user, user);
            format!("{user}{separator}{}", marked(hides_password, password))
        })
    }

    /// An argv element that is this flag, in two: the flag, and what is glued to it.
    pub(crate) fn split<'e>(
        &self,
        element: &'e str,
    ) -> Result<Option<(&'e str, &'e str)>, Unreadable> {
        let regex = self.element.as_ref().ok_or(Unreadable)?;
        let captures = regex.captures(element).map_err(|_| Unreadable)?;
        Ok(captures.map(|captures| (group(&captures, 1), group(&captures, 2))))
    }

    /// The flag within the stretch of a line that is its tool's command.
    fn mask_in(&self, text: &str) -> Result<(String, usize), Unreadable> {
        let mut count = 0;
        let result = replace_all(&self.separated, text, |c| {
            let value = group(c, 4);
            let masked = self.mask_inline(value)?;
            count += 1;
            Some(format!(
                "{}{}{}{masked}",
                group(c, 1),
                group(c, 2),
                group(c, 3)
            ))
        })?;
        let result = replace_all(&self.attached, &result, |c| {
            let value = group(c, 3);
            let masked = if self.after_user.is_some() {
                self.mask_inline(value)?
            } else {
                replace_inline_value(value, REDACTED_MARKER)
            };
            count += 1;
            Some(format!("{}{}{masked}", group(c, 1), group(c, 2)))
        })?;
        Ok((result, count))
    }

    /// The flag's value as it stands in a line, quotes and all.
    fn mask_inline(&self, value: &str) -> Option<String> {
        let mut text = inline_value_text(value);
        if text.starts_with('-') {
            return None;
        }
        if self.after_user.is_some() && text.len() == value.len() {
            // It belongs to the escaped quote behind the value.
            text = text.strip_suffix('\\').unwrap_or(text);
        }
        Some(replace_inline_value(value, &self.mask(text)?))
    }
}

/// `mysql -pX`, `mongosh -p X`, `redis-cli -a X`, `curl -u user:X`: a flag is looked for from
/// its tool's name to the next tool or the end of the command.
pub(crate) fn mask_tool_password_flags(text: &str) -> Result<(String, usize), Unreadable> {
    let tool_name = TOOL_NAME.as_ref().ok_or(Unreadable)?;
    let mut tools: Vec<(usize, usize, &'static PasswordFlag)> = Vec::new();
    for captures in tool_name.captures_iter(text) {
        let captures = captures.map_err(|_| Unreadable)?;
        let Some(name) = captures.get(2) else {
            continue;
        };
        let flag = flag_of(name.as_str()).ok_or(Unreadable)?;
        tools.push((name.start(), name.end(), flag));
    }
    if tools.is_empty() {
        return Ok((text.to_string(), 0));
    }
    let mut result = String::with_capacity(text.len());
    let mut count = 0;
    let mut cursor = 0;
    for (tool_index, (_, end, flag)) in tools.iter().enumerate() {
        let stretch_end = tools
            .get(tool_index + 1)
            .map_or(text.len(), |(start, _, _)| *start);
        let stretch = text.get(*end..stretch_end).unwrap_or_default();
        let command_end = stretch
            .find([']', ';', '|', '&', ')', '`'])
            .unwrap_or(stretch.len());
        let command = stretch.get(..command_end).unwrap_or_default();
        result.push_str(text.get(cursor..*end).unwrap_or_default());
        let (masked, masked_count) = flag.mask_in(command)?;
        result.push_str(&masked);
        count += masked_count;
        cursor = end + command.len();
    }
    result.push_str(text.get(cursor..).unwrap_or_default());
    Ok((result, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flag_compiles() {
        assert!(TOOL_NAME.is_some());
        for flag in PASSWORD_FLAGS.iter() {
            let all = [&flag.attached, &flag.separated, &flag.element];
            assert!(all.iter().all(|regex| regex.is_some()), "{:?}", flag.tools);
        }
    }

    #[test]
    fn a_tools_flag_loses_its_password_and_keeps_its_user() -> Result<(), Unreadable> {
        for (command, masked, count) in [
            ("mysql -pa1 shop", "mysql -p[redacted] shop", 1),
            ("mongosh -p a1", "mongosh -p [redacted]", 1),
            ("mysql -pa1,b2 shop", "mysql -p[redacted] shop", 1),
            ("curl -u app:a1,b2 x", "curl -u app:[redacted] x", 1),
            (
                "sqlcmd -S db -U sa -P a1 -Q x",
                "sqlcmd -S db -U sa -P [redacted] -Q x",
                1,
            ),
            (
                "/opt/tools/bcp t out f -Pa1",
                "/opt/tools/bcp t out f -P[redacted]",
                1,
            ),
            (
                "ldapsearch -x -D cn=app -w a1 -b dc=x",
                "ldapsearch -x -D cn=app -w [redacted] -b dc=x",
                1,
            ),
            (
                "ldapsearch -xLLLwa1 -b x",
                "ldapsearch -xLLLw[redacted] -b x",
                1,
            ),
            (
                "ldappasswd -a a1 -s b2 u",
                "ldappasswd -a [redacted] -s [redacted] u",
                2,
            ),
            ("curl -uapp:a1 x", "curl -uapp:[redacted] x", 1),
            ("curl -sSu app:a1 x", "curl -sSu app:[redacted] x", 1),
            ("curl --user=app:a1 x", "curl --user=app:[redacted] x", 1),
            (
                "curl --proxy-user 'app:a 1' x",
                "curl --proxy-user 'app:[redacted]' x",
                1,
            ),
            (
                r#""Cmd":"curl -u \"app:a 1\" x""#,
                r#""Cmd":"curl -u \"app:[redacted]\" x""#,
                1,
            ),
            (
                r#"["curl","-u","app:a1","x"]"#,
                r#"["curl","-u","app:[redacted]","x"]"#,
                1,
            ),
            (r#"\"curl -u app:a1\""#, r#"\"curl -u app:[redacted]\""#, 1),
            (
                "smbclient //files/share -U app%a1 -c ls",
                "smbclient //files/share -U app%[redacted] -c ls",
                1,
            ),
            ("smbget -UX/app%a1 f", "smbget -UX/app%[redacted] f", 1),
        ] {
            assert_eq!(
                mask_tool_password_flags(command)?,
                (masked.to_string(), count),
                "{command}"
            );
        }
        for command in [
            "ssh -p 22 host",
            "sqlcmd -E -Q x",
            "ldapsearch -W -s base",
            "curl -u app x",
            "curl --user-agent a:b -o user:file x",
            "curl/8.5.0 -u a:b",
            "smbclient -U app -c ls",
            "curl -s x; id -u a:b",
        ] {
            assert_eq!(
                mask_tool_password_flags(command)?,
                (command.to_string(), 0),
                "{command}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_token_in_place_of_a_user_is_masked() -> Result<(), Unreadable> {
        let token = "a1B2c3D4e5F6".repeat(2);
        assert_eq!(
            mask_tool_password_flags(&format!("curl -u {token}: x"))?,
            ("curl -u [redacted]: x".to_string(), 1)
        );
        Ok(())
    }
}
