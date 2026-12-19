//! Whose data an exposed store held, and the secrets to rotate (the "whose data" and "secrets"
//! sections of Node's `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`): its data
//! types and categories, special category data among them, about how many records, the
//! countries the data says its people are in and where a person said they live, and what the
//! breach laws are triggered by of what it holds. Pure.

use super::breach_laws::{
    breach_place_of_country, BreachDataElement, BreachPlace, ONLINE_ACCOUNT_TYPES, PASSWORD_TYPES,
    PERSON_NAME_TYPE,
};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_security::risk::is_personal_data_category;
use std::collections::{BTreeSet, HashMap};

/// `DataCategory.GovernmentId`.
const GOVERNMENT_ID: &str = "Government ID";
/// `DataCategory.Health`.
const HEALTH: &str = "Health";
/// `DataCategory.SpecialCategory`.
const SPECIAL_CATEGORY: &str = "Special category";

/// `CHILDREN_PEOPLE`: who a record of processing says children's data is about.
pub const CHILDREN_PEOPLE: &str = "Children";

/// The most secrets an assessment lists (`MAX_EXPOSURE_SECRETS`).
pub const MAX_EXPOSURE_SECRETS: usize = 50;

/// A data type the store holds, by the project's name for it (`ExposureDataType`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataType {
    /// Its id.
    pub id: String,
    /// The project's name for it.
    pub name: String,
    /// Its category.
    pub category: String,
}

/// Whose data a store held (`ExposureWhoseData`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhoseData {
    /// Its data types.
    pub data_types: Vec<DataType>,
    /// Their categories, each once, sorted.
    pub categories: Vec<String>,
    /// Some of it is about people.
    pub has_personal_data: bool,
    /// Health, or what GDPR Article 9 protects most.
    pub special_categories: Vec<String>,
    /// About how many records, rounded.
    pub records: Option<i64>,
    /// The countries the store's data types say its people are in (ISO 3166-1 alpha-2).
    pub countries_from_data: Vec<String>,
    /// Where a person said the people live, when one did.
    pub places_named: Option<Vec<BreachPlace>>,
    /// Every place known to hold some of the people: from the data, and as said.
    pub places: Vec<BreachPlace>,
    /// Where the data is kept: its region.
    pub region: Option<String>,
    /// That region's country.
    pub region_country: Option<String>,
    /// Whether that region is in the EEA.
    pub region_is_in_eea: Option<bool>,
    /// Who the record of processing says the data is about, as written or confirmed.
    pub people: Vec<String>,
    /// Children among them.
    pub includes_children: bool,
    /// What the breach laws are triggered by, of what it holds.
    pub elements: Vec<BreachDataElement>,
    /// It holds people's names.
    pub has_names: bool,
}

/// A built-in data type's category.
fn built_in_category(id: &str) -> Option<&'static str> {
    DATA_TYPE_CATALOG
        .iter()
        .find(|info| info.id == id)
        .map(|info| info.category)
}

/// `getBreachDataElements`: the breach laws' data elements a store's data types make - each
/// type's element by the catalog, any personal category as personal data, any other government
/// ID as one, and a login made of an email address or a username held with a password. Sorted,
/// as Node sorts them.
pub fn breach_data_elements(
    data_type_ids: &[String],
    category_of: &HashMap<String, String>,
) -> Vec<BreachDataElement> {
    let mut elements: BTreeSet<&'static str> = BTreeSet::new();
    let mut seen: Vec<&str> = Vec::new();
    for id in data_type_ids {
        if seen.contains(&id.as_str()) {
            continue;
        }
        seen.push(id.as_str());
        let built_in = built_in_category(id);
        let category = built_in
            .filter(|category| !category.is_empty())
            .or_else(|| category_of.get(id).map(String::as_str));
        if category.is_some_and(is_personal_data_category) {
            elements.insert(BreachDataElement::PersonalData.as_str());
        }
        let mut is_named_id = false;
        for element in BreachDataElement::ALL {
            if element.data_types().contains(&id.as_str()) {
                elements.insert(element.as_str());
                is_named_id = true;
            }
        }
        if !is_named_id && category == Some(GOVERNMENT_ID) && built_in.is_some() {
            elements.insert(BreachDataElement::OtherGovernmentId.as_str());
        }
    }
    let has = |types: &[&str]| types.iter().any(|id| seen.contains(id));
    if has(&ONLINE_ACCOUNT_TYPES) && has(&PASSWORD_TYPES) {
        elements.insert(BreachDataElement::OnlineCredentials.as_str());
    }
    // `[...elements].sort()`: by the text each is stored as.
    let mut sorted: Vec<&'static str> = elements.into_iter().collect();
    sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    sorted
        .into_iter()
        .filter_map(BreachDataElement::parse)
        .collect()
}

/// `getPlacesOfCountries`: the places of a set of countries, each once, in the table's order.
pub fn places_of_countries(countries: &[String]) -> Vec<BreachPlace> {
    let places: Vec<BreachPlace> = countries
        .iter()
        .map(|country| breach_place_of_country(country))
        .collect();
    BreachPlace::ALL
        .into_iter()
        .filter(|place| places.contains(place))
        .collect()
}

/// `roundRecords`: about how many records, to two significant figures - no fact changes by a
/// record.
pub fn round_records(value: f64) -> i64 {
    if value < 100.0 {
        return js_round(value) as i64;
    }
    let exponent = value.log10().floor() as i32 - 1;
    let scale = 10f64.powi(exponent);
    (js_round(value / scale) * scale) as i64
}

/// `Math.round`: halves up, toward positive infinity.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// What whose data a store held is worked out from (the arguments of `getWhoseData`).
#[derive(Debug, Clone, Copy)]
pub struct WhoseFacts<'a> {
    /// Its data types, by the project's names.
    pub data_types: &'a [DataType],
    /// A custom data type's category, by its id.
    pub category_of: &'a HashMap<String, String>,
    /// About how many records it holds.
    pub estimated_records: Option<f64>,
    /// The countries its data types say its people are in.
    pub subject_countries: &'a [String],
    /// Where a person said the people live.
    pub places_named: Option<&'a [BreachPlace]>,
    /// Its region.
    pub region: Option<&'a str>,
    /// That region's country.
    pub region_country: Option<&'a str>,
    /// Whether that region is in the EEA.
    pub region_is_in_eea: Option<bool>,
    /// Who the record of processing says the data is about.
    pub people: &'a [String],
}

/// `getWhoseData`.
pub fn whose_data(facts: &WhoseFacts<'_>) -> WhoseData {
    let mut categories: Vec<String> = facts
        .data_types
        .iter()
        .map(|data_type| data_type.category.clone())
        .filter(|category| !category.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    categories.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut countries: Vec<String> = facts
        .subject_countries
        .iter()
        .filter(|country| country.len() == 2 && country.chars().all(|c| c.is_ascii_alphabetic()))
        .map(|country| country.to_uppercase())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    countries.sort();
    let named: Option<Vec<BreachPlace>> = facts.places_named.map(|places| {
        let mut unique: Vec<BreachPlace> = Vec::new();
        for place in places {
            if !unique.contains(place) {
                unique.push(*place);
            }
        }
        unique
    });
    let mut known: Vec<BreachPlace> = places_of_countries(&countries);
    known.extend(named.iter().flatten().copied());
    let ids: Vec<String> = facts
        .data_types
        .iter()
        .map(|data_type| data_type.id.clone())
        .collect();
    WhoseData {
        data_types: facts.data_types.to_vec(),
        has_personal_data: categories
            .iter()
            .any(|category| is_personal_data_category(category)),
        special_categories: categories
            .iter()
            .filter(|category| *category == HEALTH || *category == SPECIAL_CATEGORY)
            .cloned()
            .collect(),
        categories,
        records: facts
            .estimated_records
            .filter(|records| records.is_finite() && *records >= 0.0)
            .map(round_records),
        countries_from_data: countries,
        places_named: named,
        places: BreachPlace::ALL
            .into_iter()
            .filter(|place| known.contains(place))
            .collect(),
        region: facts
            .region
            .filter(|region| !region.is_empty())
            .map(str::to_string),
        region_country: facts
            .region_country
            .filter(|country| !country.is_empty())
            .map(str::to_string),
        region_is_in_eea: facts.region_is_in_eea,
        people: facts.people.to_vec(),
        includes_children: facts.people.iter().any(|people| people == CHILDREN_PEOPLE),
        elements: breach_data_elements(&ids, facts.category_of),
        has_names: ids.iter().any(|id| id == PERSON_NAME_TYPE),
    }
}

/// A secret found in the store, by its type and where - never its value (`ExposureSecret`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Secret {
    /// Its data type.
    pub data_type_id: String,
    /// The project's name for it.
    pub data_type_name: String,
    /// Where it was found.
    pub location: String,
    /// What kind of place that is.
    pub location_kind: Option<String>,
    /// Whether the last scan still found it there.
    pub is_still_there: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_type(id: &str, category: &str) -> DataType {
        DataType {
            id: id.to_string(),
            name: id.to_string(),
            category: category.to_string(),
        }
    }

    #[test]
    fn records_are_rounded_to_two_significant_figures() {
        assert_eq!(round_records(0.0), 0);
        assert_eq!(round_records(42.5), 43);
        assert_eq!(round_records(99.0), 99);
        assert_eq!(round_records(150.5), 150);
        assert_eq!(round_records(12_345.0), 12_000);
        assert_eq!(round_records(1_250_000.0), 1_300_000);
    }

    #[test]
    fn a_login_is_an_email_or_a_username_held_with_a_password() {
        let ids: Vec<String> = ["email-address", "generic-secret"]
            .iter()
            .map(|id| (*id).to_string())
            .collect();
        let elements = breach_data_elements(&ids, &HashMap::new());
        assert!(
            elements.contains(&BreachDataElement::OnlineCredentials),
            "{elements:?}"
        );
        assert!(
            elements.contains(&BreachDataElement::PersonalData),
            "{elements:?}"
        );
        let sorted: Vec<&str> = elements.iter().map(|element| element.as_str()).collect();
        let mut again = sorted.clone();
        again.sort_unstable();
        assert_eq!(sorted, again);
        // A custom type of a personal category is personal data; one of no category is nothing.
        let custom: Vec<String> = vec!["custom:example".to_string(), "custom:other".to_string()];
        let category_of = HashMap::from([("custom:example".to_string(), "Health".to_string())]);
        assert_eq!(
            breach_data_elements(&custom, &category_of),
            vec![BreachDataElement::PersonalData]
        );
        assert!(breach_data_elements(&custom[1..], &category_of).is_empty());
    }

    #[test]
    fn whose_data_says_its_categories_places_people_and_elements() {
        let data_types = vec![
            data_type("email-address", "Contact and identity"),
            data_type("person-name", "Contact and identity"),
            data_type("custom:diagnosis", "Health"),
        ];
        let countries: Vec<String> = ["de", "FR", "US", "usa", "", "gb"]
            .iter()
            .map(|country| (*country).to_string())
            .collect();
        let people = vec!["Customers".to_string(), CHILDREN_PEOPLE.to_string()];
        let category_of = HashMap::new();
        let named = [
            BreachPlace::California,
            BreachPlace::California,
            BreachPlace::Eea,
        ];
        let whose = whose_data(&WhoseFacts {
            data_types: &data_types,
            category_of: &category_of,
            estimated_records: Some(12_345.0),
            subject_countries: &countries,
            places_named: Some(&named),
            region: Some("eu-west-1"),
            region_country: Some(""),
            region_is_in_eea: Some(true),
            people: &people,
        });
        assert_eq!(whose.categories, vec!["Contact and identity", "Health"]);
        assert!(whose.has_personal_data);
        assert_eq!(whose.special_categories, vec!["Health"]);
        assert_eq!(whose.records, Some(12_000));
        assert_eq!(whose.countries_from_data, vec!["DE", "FR", "GB", "US"]);
        assert_eq!(
            whose.places_named,
            Some(vec![BreachPlace::California, BreachPlace::Eea])
        );
        assert_eq!(
            whose.places,
            vec![
                BreachPlace::Eea,
                BreachPlace::UnitedKingdom,
                BreachPlace::UnitedStates,
                BreachPlace::California
            ]
        );
        assert_eq!(whose.region.as_deref(), Some("eu-west-1"));
        assert_eq!(whose.region_country, None);
        assert!(whose.includes_children);
        assert!(whose.has_names);
        assert!(whose.elements.contains(&BreachDataElement::PersonalData));
        assert_eq!(
            whose_data(&WhoseFacts {
                estimated_records: Some(-1.0),
                ..WhoseFacts {
                    data_types: &[],
                    category_of: &category_of,
                    estimated_records: None,
                    subject_countries: &[],
                    places_named: None,
                    region: None,
                    region_country: None,
                    region_is_in_eea: None,
                    people: &[],
                }
            })
            .records,
            None
        );
    }
}
