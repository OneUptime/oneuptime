//! What a production review of a pull request reports (Node's `Types/CodeRepository/
//! ProductionReview`), the part the reads so far need: the report's sections.

use serde::{Deserialize, Serialize};

/// A part of a review's report, as a part that could not be read names it
/// (`ProductionReviewSection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewSection {
    Services,
    Exceptions,
    Operations,
    Profiles,
    Incidents,
    Deploys,
    /// The watched tables a migration or a dbt model changes (Data Observability).
    Data,
    /// What the change writes of sensitive data to telemetry, does to a store of it, or adds a
    /// column for (#10376): read from the diff itself.
    SensitiveData,
}

impl ProductionReviewSection {
    /// Its name, as Node's enum spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Exceptions => "Exceptions",
            Self::Operations => "Operations",
            Self::Profiles => "Profiles",
            Self::Incidents => "Incidents",
            Self::Deploys => "Deploys",
            Self::Data => "Data",
            Self::SensitiveData => "SensitiveData",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_is_written_as_nodes_enum_writes_it() {
        for section in [
            ProductionReviewSection::Services,
            ProductionReviewSection::Exceptions,
            ProductionReviewSection::Operations,
            ProductionReviewSection::Profiles,
            ProductionReviewSection::Incidents,
            ProductionReviewSection::Deploys,
            ProductionReviewSection::Data,
            ProductionReviewSection::SensitiveData,
        ] {
            assert_eq!(
                serde_json::to_value(section).ok(),
                Some(serde_json::json!(section.as_str()))
            );
        }
    }
}
