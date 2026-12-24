//! The file `DATABASE_PASSWORD_FILE` names. Unlike the other settings read from files, it is read
//! again while OneUptime runs: the Helm chart mounts the Secret of PostgreSQL's password there, and
//! the kubelet keeps it current, so a password that is rotated needs no restart (#17484).

use crate::{secret_file_content, ConfigError, DATABASE_PASSWORD};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The file, and the last password read from it: while the file cannot be read, that one stays in
/// use. Every clone knows what any of them read last.
#[derive(Clone)]
pub struct PasswordFile {
    path: String,
    /// The password starts or ends with white space.
    keeps_white_space: bool,
    last: Arc<Mutex<String>>,
}

impl PasswordFile {
    /// The file at `path`, read once. `given` is `DATABASE_PASSWORD`, which the Helm chart sets
    /// from the same Secret: where both hold the same line break at the end, it is part of the
    /// password. In any other file it is what an editor left there.
    pub(crate) fn open(path: &str, given: Option<&str>) -> Result<Self, ConfigError> {
        let content = secret_file_content(DATABASE_PASSWORD, path)?;
        let file = Self {
            path: path.to_string(),
            keeps_white_space: given == Some(content.as_str()) && content != content.trim(),
            last: Arc::default(),
        };
        file.keep(&content);
        Ok(file)
    }

    /// Where the file is.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The password the file holds now, or why it cannot be read.
    pub fn read(&self) -> Result<String, ConfigError> {
        let content = secret_file_content(DATABASE_PASSWORD, &self.path)?;
        Ok(self.keep(&content))
    }

    /// The password to log in with now: what the file holds, or the last one read from it.
    pub fn password(&self) -> String {
        self.read().unwrap_or_else(|_| self.last())
    }

    /// The last password read from the file.
    pub(crate) fn last(&self) -> String {
        self.kept().clone()
    }

    fn kept(&self) -> MutexGuard<'_, String> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the password in `content` as the last one read, and answers it.
    fn keep(&self, content: &str) -> String {
        let password = if self.keeps_white_space {
            content
        } else {
            content.trim()
        };
        *self.kept() = password.to_string();
        password.to_string()
    }
}

impl fmt::Debug for PasswordFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordFile")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl PartialEq for PasswordFile {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Eq for PasswordFile {}

#[cfg(test)]
mod tests {
    use crate::{DatastoreConfig, EnvSource};
    use std::fs;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The settings of a server whose password is in a file with `content`, beside `given`.
    fn server(path: &std::path::Path, given: &str) -> Result<EnvSource, crate::ConfigError> {
        let mut env = EnvSource::from_pairs([
            ("DATABASE_PASSWORD", given),
            ("DATABASE_PASSWORD_FILE", &path.to_string_lossy()),
        ]);
        env.expand_secret_files()?;
        Ok(env)
    }

    fn password(env: &EnvSource) -> String {
        DatastoreConfig::from_env(env).postgres.password
    }

    #[test]
    fn the_settings_hold_the_password_the_file_holds_now_or_held_last() -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("password");
        fs::write(&path, "first")?;
        let env = server(&path, "first")?;
        let clone = env.clone();
        assert_eq!(password(&env), "first");

        fs::write(&path, "second\n")?;
        assert_eq!(password(&env), "second");

        // Missing, then empty: the last one read, by whichever of the clones.
        fs::remove_file(&path)?;
        assert_eq!(password(&clone), "second");
        fs::write(&path, " \n")?;
        assert_eq!(password(&clone), "second");
        let file = env.database_password_file().ok_or("the file")?;
        let why = file.read().err().ok_or("an empty file")?.to_string();
        assert!(why.contains("that file is empty"), "{why}");
        assert!(!format!("{file:?} {why}").contains("second"));

        fs::write(&path, "third")?;
        assert_eq!(password(&env), "third");
        Ok(())
    }

    /// The Helm chart hands the Secret over twice. A Secret made from a file with a line break at
    /// its end gave PostgreSQL that password, line break included.
    #[test]
    fn a_line_break_at_the_end_is_part_of_the_password_only_where_database_password_has_it_too(
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("password");
        fs::write(&path, "first\n")?;
        let env = server(&path, "first\n")?;
        assert_eq!(password(&env), "first\n");
        fs::write(&path, "second\n")?;
        assert_eq!(password(&env), "second\n");

        assert_eq!(password(&server(&path, "")?), "second");
        assert_eq!(password(&server(&path, "another")?), "second");
        Ok(())
    }
}
