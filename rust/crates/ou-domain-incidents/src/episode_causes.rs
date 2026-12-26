//! Why an episode, or an incident or alert in it, changed its state, as its State Timeline and its
//! feed say.
//!
//! The Dashboard says a cause in its reader's language when it knows the very text. These are the
//! texts it knows, under their names in `packages/Common/Utils/Monitor/StatusChangeNotes.ts`.

/// An incident or alert that moved along with its episode.
pub const STATE_CHANGED_BY_EPISODE: &str = "State changed by episode state cascade.";

/// An incident episode acknowledged by somebody who answered its page.
pub(crate) const EPISODE_ACKNOWLEDGED_BY_USER: &str = "Acknowledged by user.";

/// An episode acknowledged by OneUptime, because all of its records are.
pub(crate) const EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED: &str =
    "Acknowledged because every incident in it is acknowledged.";
pub(crate) const EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED: &str =
    "Acknowledged because every alert in it is acknowledged.";

/// An episode resolved by OneUptime, because all of its records are.
pub(crate) const EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED: &str =
    "Resolved because every incident in it is resolved.";
pub(crate) const EPISODE_RESOLVED_ALL_ALERTS_RESOLVED: &str =
    "Resolved because every alert in it is resolved.";

/// An episode resolved by OneUptime, because nothing new joined it for as long as its grouping
/// rule says.
pub(crate) const EPISODE_RESOLVED_NO_NEW_INCIDENT: &str =
    "Resolved because no new incident joined it within its inactivity timeout.";
pub(crate) const EPISODE_RESOLVED_NO_NEW_ALERT: &str =
    "Resolved because no new alert joined it within its inactivity timeout.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grouping::{EPISODE_REOPENED_BY_NEW_ALERT, EPISODE_REOPENED_BY_NEW_INCIDENT};
    use crate::hooks::STATE_CHANGED_WITH_EPISODE;

    const NOTES: &str =
        include_str!("../../../../packages/Common/Utils/Monitor/StatusChangeNotes.ts");

    /// The text that the Dashboard knows under `name`.
    fn in_the_dashboard(name: &str) -> Option<&'static str> {
        let (_, after) = NOTES.split_once(&format!("export const {name}: string ="))?;
        let (text, _) = after.split_once(';')?;
        text.split('"').nth(1)
    }

    macro_rules! assert_known {
        ($($cause:ident),+ $(,)?) => {
            $(assert_eq!(in_the_dashboard(stringify!($cause)), Some($cause));)+
        };
    }

    #[test]
    fn the_dashboard_knows_every_cause_of_an_episode() {
        assert_known!(
            STATE_CHANGED_BY_EPISODE,
            STATE_CHANGED_WITH_EPISODE,
            EPISODE_ACKNOWLEDGED_BY_USER,
            EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
            EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
            EPISODE_RESOLVED_ALL_INCIDENTS_RESOLVED,
            EPISODE_RESOLVED_ALL_ALERTS_RESOLVED,
            EPISODE_RESOLVED_NO_NEW_INCIDENT,
            EPISODE_RESOLVED_NO_NEW_ALERT,
            EPISODE_REOPENED_BY_NEW_INCIDENT,
            EPISODE_REOPENED_BY_NEW_ALERT,
        );
    }
}
