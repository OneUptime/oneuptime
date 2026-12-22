//! A pull request's state, as OneUptime records it (Node's
//! `Types/CodeRepository/PullRequestState`).

/// A pull request's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PullRequestState {
    /// Open.
    Open,
    /// Closed without being merged.
    Closed,
    /// Merged.
    Merged,
}

impl PullRequestState {
    /// Every state, in Node's order.
    pub const ALL: [Self; 3] = [Self::Open, Self::Closed, Self::Merged];

    /// Its stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Merged => "merged",
        }
    }

    /// The state a stored value names exactly, if any.
    pub fn from_known(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_is_read_by_its_stored_value() {
        let values: Vec<&str> = PullRequestState::ALL
            .iter()
            .map(|state| state.as_str())
            .collect();
        assert_eq!(values, vec!["open", "closed", "merged"]);
        for state in PullRequestState::ALL {
            assert_eq!(PullRequestState::from_known(state.as_str()), Some(state));
        }
        assert_eq!(PullRequestState::from_known("Open"), None);
    }
}
