//! What a person sent along with a state change that could not be saved. The change is kept, and
//! everything that follows it is done; then its request is answered with what is missing and why,
//! so that nobody believes that a note was posted, or status page subscribers told, who were not.

use ou_db_pg::DbError;

/// A part that a state change can come with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    RootCause,
    PublicNote,
    PrivateNote,
}

impl Part {
    fn noun(self) -> &'static str {
        match self {
            Self::RootCause => "root cause",
            Self::PublicNote => "public note",
            Self::PrivateNote => "private note",
        }
    }
}

/// The parts of a state change that were not saved, each with why.
#[derive(Debug, Default)]
pub(crate) struct Unsaved(Vec<(Part, DbError)>);

impl Unsaved {
    /// Notes why `part` was not saved, when it was not.
    pub(super) fn note(&mut self, part: Part, saved: Result<(), DbError>) {
        if let Err(error) = saved {
            self.0.push((part, error));
        }
    }

    pub(crate) fn has(&self, part: Part) -> bool {
        self.0.iter().any(|(unsaved, _)| *unsaved == part)
    }

    /// What the change is answered with; none when everything was saved.
    pub(crate) fn into_answer(self) -> Option<DbError> {
        let (what, again) = match self.0.as_slice() {
            [] => return None,
            [(part, error)] => {
                let (noun, why) = (part.noun(), reason(error));
                let what = format!("the {noun} sent with it was not saved. {why}");
                (what, "it again on its own")
            }
            parts => {
                let parts: Vec<String> = parts
                    .iter()
                    .map(|(part, error)| format!("The {}: {}", part.noun(), reason(error)))
                    .collect();
                let parts = parts.join(" ");
                let what = format!("not everything sent with it was saved. {parts}");
                (what, "them again on their own")
            }
        };
        let message = format!("The state was changed, but {what}");
        Some(if self.0.iter().any(|(_, error)| is_failure(error)) {
            DbError::Failed(format!("{message} Please send {again}."))
        } else {
            DbError::BadData(message)
        })
    }
}

/// Whether the server failed, rather than refused what was asked for.
fn is_failure(error: &DbError) -> bool {
    matches!(
        error,
        DbError::Database(_)
            | DbError::DatabaseRefusal(_)
            | DbError::Failed(_)
            | DbError::ServiceUnavailable(_)
            | DbError::QueryTimeout(_)
    )
}

/// Why, as a sentence. A failure of the database's is in its driver's words, which are for the log.
fn reason(error: &DbError) -> String {
    if matches!(
        error,
        DbError::Database(_) | DbError::DatabaseRefusal(_) | DbError::QueryTimeout(_)
    ) {
        return "OneUptime could not write it.".to_string();
    }
    let reason = error.to_string();
    let reason = reason.trim();
    if reason.ends_with(['.', '!', '?']) {
        reason.to_string()
    } else {
        format!("{reason}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(parts: Vec<(Part, DbError)>) -> Option<DbError> {
        let mut unsaved = Unsaved::default();
        for (part, error) in parts {
            unsaved.note(part, Err(error));
        }
        unsaved.into_answer()
    }

    #[test]
    fn a_change_whose_parts_were_all_saved_is_answered_as_ever() {
        let mut unsaved = Unsaved::default();
        unsaved.note(Part::PublicNote, Ok(()));
        assert!(!unsaved.has(Part::PublicNote));
        assert_eq!(unsaved.into_answer(), None);
    }

    #[test]
    fn the_answer_says_what_is_missing_and_why() {
        let driver = "error returned from database: canceling statement".to_string();
        assert_eq!(
            answer(vec![(Part::PrivateNote, DbError::Database(driver.clone()))]),
            Some(DbError::Failed("The state was changed, but the private note sent with it was not saved. OneUptime could not write it. Please send it again on its own.".to_string()))
        );
        let refused = DbError::BadData("The note is too long".to_string());
        assert_eq!(
            answer(vec![(Part::PublicNote, refused.clone())]),
            Some(DbError::BadData("The state was changed, but the public note sent with it was not saved. The note is too long.".to_string()))
        );
        assert_eq!(
            answer(vec![
                (Part::RootCause, DbError::QueryTimeout(driver)),
                (Part::PublicNote, refused),
            ]),
            Some(DbError::Failed("The state was changed, but not everything sent with it was saved. The root cause: OneUptime could not write it. The public note: The note is too long. Please send them again on their own.".to_string()))
        );
    }
}
