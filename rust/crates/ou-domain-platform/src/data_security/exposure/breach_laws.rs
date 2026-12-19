//! What is worked out of the breach law table (the functions of Node's
//! `Types/DataSecurity/BreachLaws.ts` at `9d77202ce4e`): which places it covers, the place a
//! country is, a row by its id, and which rows are a US state's own. The table itself is
//! [`super::breach_law_table`].

pub use super::breach_law_table::*;

impl BreachPlace {
    /// `isUsStatePlace`: a US state, the District of Columbia, a US territory, or the US state a
    /// person said before every state was named.
    pub fn is_us_state(self) -> bool {
        US_STATE_PLACES.contains(&self)
    }
}

impl BreachDeadlineUnit {
    /// `isDeadlineWithoutLength`: a deadline with no length of time sets no due moment.
    pub const fn is_without_length(self) -> bool {
        matches!(
            self,
            Self::WithoutUndueDelay
                | Self::WithoutUnreasonableDelay
                | Self::NoFixedTime
                | Self::Immediately
                | Self::AsSoonAsPracticable
        )
    }
}

/// `getBreachPlaceOfCountry`: the place a country is, as the table covers places - an ISO
/// 3166-1 alpha-2 code, as a store's `subjectCountries` hold it. A country the table does not
/// cover is Elsewhere. Puerto Rico, Guam and the US Virgin Islands have codes of their own, and
/// laws the table holds: data that places its people there places them in that territory.
pub fn breach_place_of_country(country: &str) -> BreachPlace {
    let code = ou_database_agent::js::js_trim(country).to_uppercase();
    if EEA_COUNTRY_CODES.contains(&code.as_str()) {
        return BreachPlace::Eea;
    }
    match code.as_str() {
        "GB" | "UK" => BreachPlace::UnitedKingdom,
        "US" => BreachPlace::UnitedStates,
        "PR" => BreachPlace::PuertoRico,
        "GU" => BreachPlace::Guam,
        "VI" => BreachPlace::UsVirginIslands,
        "BR" => BreachPlace::Brazil,
        "IN" => BreachPlace::India,
        _ => BreachPlace::Elsewhere,
    }
}

/// `getBreachLawRule`: a row, by its id. Every id has one (a test holds the table to it).
pub fn breach_law_rule(id: BreachLawId) -> Option<&'static BreachLawRule> {
    BREACH_LAW_RULES.iter().find(|rule| rule.id == id)
}

/// `COVERED_PLACES`: the places the table covers - each a place some row names - in the places'
/// order, for "what this does not cover".
pub fn covered_places() -> Vec<BreachPlace> {
    BreachPlace::ALL
        .into_iter()
        .filter(|place| {
            BREACH_LAW_RULES
                .iter()
                .any(|rule| rule.places.is_some_and(|places| places.contains(place)))
        })
        .collect()
}

/// `COVERED_US_STATES`: the US jurisdictions the table has rows for.
pub fn covered_us_states() -> Vec<BreachPlace> {
    let covered = covered_places();
    US_JURISDICTION_PLACES
        .into_iter()
        .filter(|place| covered.contains(place))
        .collect()
}

/// `UNCOVERED_US_STATES`: the US jurisdictions it has none for - a state whose statute could not
/// be read from an official source is left out, and the assessment names it.
pub fn uncovered_us_states() -> Vec<BreachPlace> {
    let covered = covered_places();
    US_JURISDICTION_PLACES
        .into_iter()
        .filter(|place| !covered.contains(place))
        .collect()
}

impl BreachLawRule {
    /// `isUsStateRule`: a US state's own law - every place it applies in is a state.
    pub fn is_us_state_rule(&self) -> bool {
        self.places.is_some_and(|places| {
            !places.is_empty() && places.iter().all(|place| place.is_us_state())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_id_has_one_row_and_every_row_its_own_id() {
        assert_eq!(BREACH_LAW_RULES.len(), BreachLawId::ALL.len());
        let ids: HashSet<BreachLawId> = BREACH_LAW_RULES.iter().map(|rule| rule.id).collect();
        assert_eq!(ids.len(), BREACH_LAW_RULES.len());
        for id in BreachLawId::ALL {
            assert_eq!(breach_law_rule(id).map(|rule| rule.id), Some(id), "{id:?}");
            assert_eq!(BreachLawId::parse(id.as_str()), Some(id));
        }
        // A row that follows another's notice names a row the table has.
        for rule in &BREACH_LAW_RULES {
            if let Some(after) = rule.deadline.after_rule {
                assert!(breach_law_rule(after).is_some(), "{:?}", rule.id);
                assert_eq!(
                    rule.deadline.start,
                    BreachDeadlineStart::PeopleNotified,
                    "{:?}",
                    rule.id
                );
            }
            // A deadline with a length says how long; one without says nothing.
            assert_eq!(
                rule.deadline.amount.is_none(),
                rule.deadline.unit.is_without_length(),
                "{:?}",
                rule.id
            );
        }
        assert_eq!(BreachLawId::parse("no-such-row"), None);
    }

    #[test]
    fn the_places_the_table_covers_are_those_its_rows_name() {
        let covered = covered_places();
        assert_eq!(covered.len(), 57);
        let not_covered: Vec<BreachPlace> = BreachPlace::ALL
            .into_iter()
            .filter(|place| !covered.contains(place))
            .collect();
        assert_eq!(
            not_covered,
            vec![
                BreachPlace::UnitedStates,
                BreachPlace::WestVirginia,
                BreachPlace::OtherUsState,
                BreachPlace::Elsewhere
            ]
        );
        assert_eq!(covered_us_states().len(), 53);
        assert_eq!(uncovered_us_states(), vec![BreachPlace::WestVirginia]);
        assert_eq!(US_JURISDICTION_PLACES.len() + 1, US_STATE_PLACES.len());
        assert!(BreachPlace::OtherUsState.is_us_state());
        assert!(!BreachPlace::UnitedStates.is_us_state());
        assert_eq!(BreachPlace::parse("US-CA"), Some(BreachPlace::California));
        assert_eq!(BreachPlace::California.words(), "California");
        assert_eq!(BreachPlace::Eea.words(), "the EU or EEA");
    }

    #[test]
    fn a_country_is_the_place_the_table_covers_it_as() {
        assert_eq!(breach_place_of_country(" de "), BreachPlace::Eea);
        assert_eq!(breach_place_of_country("no"), BreachPlace::Eea);
        assert_eq!(breach_place_of_country("UK"), BreachPlace::UnitedKingdom);
        assert_eq!(breach_place_of_country("gb"), BreachPlace::UnitedKingdom);
        assert_eq!(breach_place_of_country("US"), BreachPlace::UnitedStates);
        assert_eq!(breach_place_of_country("PR"), BreachPlace::PuertoRico);
        assert_eq!(breach_place_of_country("GU"), BreachPlace::Guam);
        assert_eq!(breach_place_of_country("VI"), BreachPlace::UsVirginIslands);
        assert_eq!(breach_place_of_country("BR"), BreachPlace::Brazil);
        assert_eq!(breach_place_of_country("IN"), BreachPlace::India);
        assert_eq!(breach_place_of_country("JP"), BreachPlace::Elsewhere);
        assert_eq!(EEA_COUNTRY_CODES.len(), 30);
    }

    #[test]
    fn rows_say_what_node_s_rows_say() {
        let gdpr = breach_law_rule(BreachLawId::GdprAuthority);
        assert_eq!(
            gdpr.map(|rule| (rule.law, rule.provision)),
            Some(("GDPR", "Article 33"))
        );
        assert_eq!(
            gdpr.map(|rule| rule.deadline),
            Some(BreachDeadline {
                unit: BreachDeadlineUnit::Hours,
                amount: Some(72),
                start: BreachDeadlineStart::Found,
                after_rule: None
            })
        );
        assert_eq!(
            gdpr.and_then(|rule| rule.places),
            Some(&[BreachPlace::Eea][..])
        );
        assert_eq!(
            gdpr.map(|rule| rule.conditions),
            Some(&[BreachCondition::RiskToPeople][..])
        );
        assert_eq!(
            gdpr.map(|rule| rule.checked_on),
            Some(BREACH_LAWS_CHECKED_ON)
        );
        let hipaa = breach_law_rule(BreachLawId::HipaaSecretaryLarge);
        assert_eq!(hipaa.and_then(|rule| rule.places), None);
        assert_eq!(
            hipaa.and_then(|rule| rule.minimum_people),
            Some(BreachPeopleThreshold {
                count: 500,
                is_more_than: false
            })
        );
        assert!(!hipaa.is_some_and(BreachLawRule::is_us_state_rule));
        // Vermont's text in force from 1 January 2027 replaces the one before it, row for row.
        let vermont: Vec<&BreachLawRule> = BREACH_LAW_RULES
            .iter()
            .filter(|rule| rule.family == BreachLawFamily::Vermont)
            .collect();
        assert_eq!(vermont.len(), 8);
        assert_eq!(
            vermont
                .iter()
                .filter(|rule| rule.in_force_until == Some("2027-01-01"))
                .count(),
            4
        );
        assert_eq!(
            vermont
                .iter()
                .filter(|rule| rule.in_force_from == Some("2027-01-01"))
                .count(),
            4
        );
        assert!(vermont.iter().all(|rule| rule.is_us_state_rule()));
        assert_eq!(
            BREACH_LAW_RULES
                .iter()
                .filter(|rule| rule.for_data_holders)
                .count(),
            55
        );
        assert_eq!(CARD_BRAND_RULE_IDS.len(), 3);
        assert!(BreachDataElement::CardData
            .data_types()
            .iter()
            .any(|id| id.contains("card")));
    }
}
