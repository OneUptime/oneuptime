//! Which country a cloud region keeps its data in (Node's
//! `Types/DataSecurity/CloudRegionCountry.ts`, #10375, at `9d77202ce4e`).
//!
//! The record of processing says where each store's data goes (GDPR Article 30(1)(e)): a store
//! whose data is about people in Germany, kept in AWS us-east-1, is a transfer to the United
//! States. A cloud names a region its own way - `eu-central-1` (AWS), `germanywestcentral`
//! (Azure), `europe-west3` (Google Cloud) - so each is read here to the country its data centres
//! are in, by ISO 3166-1 alpha-2.
//!
//! A multi-region location (Google Cloud's `EU`, `US`) keeps its data in several countries of one
//! area: the EU's are all in the European Economic Area, so data there never leaves it, though
//! which country holds it is not known. A region this list does not know is not guessed: its
//! country is unknown, and the record says so.

/// Where a region keeps its data (`CloudRegionLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRegionLocation {
    /// The region as the store's cloud names it, in lower case.
    pub region: String,
    /// The country, ISO 3166-1 alpha-2; `None` for a multi-region location.
    pub country: Option<&'static str>,
    /// Whether every country it keeps data in is in the European Economic Area.
    pub is_in_eea: bool,
}

/// The European Economic Area (`EEA_COUNTRIES`): the 27 EU states with Iceland, Liechtenstein
/// and Norway. Personal data moves freely between them, so GDPR's Chapter V transfer rules start
/// at its edge.
pub const EEA_COUNTRIES: [&str; 30] = [
    "AT", "BE", "BG", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GR", "HR", "HU", "IE", "IS",
    "IT", "LI", "LT", "LU", "LV", "MT", "NL", "NO", "PL", "PT", "RO", "SE", "SI", "SK",
];

/// `isEeaCountry`.
pub fn is_eea_country(country: Option<&str>) -> bool {
    country.is_some_and(|country| {
        !country.is_empty() && EEA_COUNTRIES.contains(&country.to_uppercase().as_str())
    })
}

/// AWS regions, by their code (`AWS_REGION_COUNTRIES`).
const AWS_REGION_COUNTRIES: &[(&str, &str)] = &[
    ("us-east-1", "US"),
    ("us-east-2", "US"),
    ("us-west-1", "US"),
    ("us-west-2", "US"),
    ("us-gov-east-1", "US"),
    ("us-gov-west-1", "US"),
    ("ca-central-1", "CA"),
    ("ca-west-1", "CA"),
    ("mx-central-1", "MX"),
    ("sa-east-1", "BR"),
    ("eu-west-1", "IE"),
    ("eu-west-2", "GB"),
    ("eu-west-3", "FR"),
    ("eu-central-1", "DE"),
    ("eu-central-2", "CH"),
    ("eu-north-1", "SE"),
    ("eu-south-1", "IT"),
    ("eu-south-2", "ES"),
    ("il-central-1", "IL"),
    ("me-central-1", "AE"),
    ("me-south-1", "BH"),
    ("af-south-1", "ZA"),
    ("ap-south-1", "IN"),
    ("ap-south-2", "IN"),
    ("ap-east-1", "HK"),
    ("ap-east-2", "TW"),
    ("ap-northeast-1", "JP"),
    ("ap-northeast-2", "KR"),
    ("ap-northeast-3", "JP"),
    ("ap-southeast-1", "SG"),
    ("ap-southeast-2", "AU"),
    ("ap-southeast-3", "ID"),
    ("ap-southeast-4", "AU"),
    ("ap-southeast-5", "MY"),
    ("ap-southeast-6", "NZ"),
    ("ap-southeast-7", "TH"),
    ("cn-north-1", "CN"),
    ("cn-northwest-1", "CN"),
];

/// Azure regions, by their name without spaces (`AZURE_REGION_COUNTRIES`).
const AZURE_REGION_COUNTRIES: &[(&str, &str)] = &[
    ("eastus", "US"),
    ("eastus2", "US"),
    ("centralus", "US"),
    ("northcentralus", "US"),
    ("southcentralus", "US"),
    ("westcentralus", "US"),
    ("westus", "US"),
    ("westus2", "US"),
    ("westus3", "US"),
    ("canadacentral", "CA"),
    ("canadaeast", "CA"),
    ("mexicocentral", "MX"),
    ("brazilsouth", "BR"),
    ("brazilsoutheast", "BR"),
    ("chilecentral", "CL"),
    ("northeurope", "IE"),
    ("westeurope", "NL"),
    ("uksouth", "GB"),
    ("ukwest", "GB"),
    ("francecentral", "FR"),
    ("francesouth", "FR"),
    ("germanywestcentral", "DE"),
    ("germanynorth", "DE"),
    ("switzerlandnorth", "CH"),
    ("switzerlandwest", "CH"),
    ("norwayeast", "NO"),
    ("norwaywest", "NO"),
    ("swedencentral", "SE"),
    ("swedensouth", "SE"),
    ("polandcentral", "PL"),
    ("italynorth", "IT"),
    ("spaincentral", "ES"),
    ("austriaeast", "AT"),
    ("belgiumcentral", "BE"),
    ("denmarkeast", "DK"),
    ("finlandcentral", "FI"),
    ("greececentral", "GR"),
    ("australiaeast", "AU"),
    ("australiasoutheast", "AU"),
    ("australiacentral", "AU"),
    ("australiacentral2", "AU"),
    ("newzealandnorth", "NZ"),
    ("japaneast", "JP"),
    ("japanwest", "JP"),
    ("koreacentral", "KR"),
    ("koreasouth", "KR"),
    ("southeastasia", "SG"),
    ("eastasia", "HK"),
    ("centralindia", "IN"),
    ("southindia", "IN"),
    ("westindia", "IN"),
    ("jioindiacentral", "IN"),
    ("jioindiawest", "IN"),
    ("indonesiacentral", "ID"),
    ("malaysiawest", "MY"),
    ("taiwannorth", "TW"),
    ("uaenorth", "AE"),
    ("uaecentral", "AE"),
    ("qatarcentral", "QA"),
    ("israelcentral", "IL"),
    ("saudiarabiaeast", "SA"),
    ("southafricanorth", "ZA"),
    ("southafricawest", "ZA"),
];

/// Google Cloud regions, by their name (`GCP_REGION_COUNTRIES`).
const GCP_REGION_COUNTRIES: &[(&str, &str)] = &[
    ("us-central1", "US"),
    ("us-east1", "US"),
    ("us-east4", "US"),
    ("us-east5", "US"),
    ("us-south1", "US"),
    ("us-west1", "US"),
    ("us-west2", "US"),
    ("us-west3", "US"),
    ("us-west4", "US"),
    ("northamerica-northeast1", "CA"),
    ("northamerica-northeast2", "CA"),
    ("northamerica-south1", "MX"),
    ("southamerica-east1", "BR"),
    ("southamerica-west1", "CL"),
    ("europe-west1", "BE"),
    ("europe-west2", "GB"),
    ("europe-west3", "DE"),
    ("europe-west4", "NL"),
    ("europe-west6", "CH"),
    ("europe-west8", "IT"),
    ("europe-west9", "FR"),
    ("europe-west10", "DE"),
    ("europe-west12", "IT"),
    ("europe-north1", "FI"),
    ("europe-north2", "SE"),
    ("europe-central2", "PL"),
    ("europe-southwest1", "ES"),
    ("me-west1", "IL"),
    ("me-central1", "QA"),
    ("me-central2", "SA"),
    ("africa-south1", "ZA"),
    ("asia-east1", "TW"),
    ("asia-east2", "HK"),
    ("asia-northeast1", "JP"),
    ("asia-northeast2", "JP"),
    ("asia-northeast3", "KR"),
    ("asia-south1", "IN"),
    ("asia-south2", "IN"),
    ("asia-southeast1", "SG"),
    ("asia-southeast2", "ID"),
    ("australia-southeast1", "AU"),
    ("australia-southeast2", "AU"),
];

/// Multi-region locations (Google Cloud Storage and BigQuery) that keep data inside the EEA
/// (`MULTI_REGION_IN_EEA`): an area, not a country.
const MULTI_REGION_IN_EEA: [&str; 2] = ["eu", "europe"];

/// Multi-region locations of one country (`MULTI_REGION_COUNTRIES`).
const MULTI_REGION_COUNTRIES: &[(&str, &str)] = &[("us", "US")];

fn country_in(table: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(region, _)| *region == name)
        .map(|(_, country)| *country)
}

/// `getCloudRegionLocation`: where a region keeps its data, or `None` for a region this list
/// does not know - never a guess. An Azure region may be written with spaces or in capitals
/// (`West Europe`), as its portal shows it.
pub fn cloud_region_location(region: Option<&str>) -> Option<CloudRegionLocation> {
    let name = ou_database_agent::js::js_trim(region.unwrap_or_default()).to_lowercase();
    if name.is_empty() {
        return None;
    }
    let compact: String = name
        .chars()
        .filter(|c| !ou_database_agent::js::is_js_white_space(*c))
        .collect();
    let country = country_in(AWS_REGION_COUNTRIES, &name)
        .or_else(|| country_in(GCP_REGION_COUNTRIES, &name))
        .or_else(|| country_in(AZURE_REGION_COUNTRIES, &compact))
        .or_else(|| country_in(MULTI_REGION_COUNTRIES, &name));
    if let Some(country) = country {
        return Some(CloudRegionLocation {
            region: name,
            country: Some(country),
            is_in_eea: is_eea_country(Some(country)),
        });
    }
    if MULTI_REGION_IN_EEA.contains(&name.as_str()) {
        return Some(CloudRegionLocation {
            region: name,
            country: None,
            is_in_eea: true,
        });
    }
    None
}

/// One known cloud region, with its cloud family (`KnownCloudRegion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownCloudRegion {
    /// `"aws"`, `"azure"`, `"gcp"`, or `"multi-region"`.
    pub cloud: &'static str,
    /// The region code in lower case.
    pub region: &'static str,
    /// Country ISO 3166-1 alpha-2, or `None` for a multi-region area.
    pub country: Option<&'static str>,
    /// Whether all countries of this region are in the EEA.
    pub is_in_eea: bool,
}

/// Every region this list knows, cloud by cloud (`getKnownCloudRegions`):
/// what a residency rule drafted from a sentence is told it can name.
pub fn known_cloud_regions() -> Vec<KnownCloudRegion> {
    let mut regions = Vec::with_capacity(
        AWS_REGION_COUNTRIES.len()
            + AZURE_REGION_COUNTRIES.len()
            + GCP_REGION_COUNTRIES.len()
            + MULTI_REGION_COUNTRIES.len()
            + MULTI_REGION_IN_EEA.len(),
    );
    let mut add = |cloud: &'static str, table: &[(&'static str, &'static str)]| {
        for &(region, country) in table {
            regions.push(KnownCloudRegion {
                cloud,
                region,
                country: Some(country),
                is_in_eea: is_eea_country(Some(country)),
            });
        }
    };
    add("aws", AWS_REGION_COUNTRIES);
    add("azure", AZURE_REGION_COUNTRIES);
    add("gcp", GCP_REGION_COUNTRIES);
    add("multi-region", MULTI_REGION_COUNTRIES);
    for region in MULTI_REGION_IN_EEA {
        regions.push(KnownCloudRegion {
            cloud: "multi-region",
            region,
            country: None,
            is_in_eea: true,
        });
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_cloud_names_its_regions_its_own_way_and_each_is_read_to_its_country() {
        let location = |region: &str| cloud_region_location(Some(region));
        assert_eq!(
            location("eu-central-1"),
            Some(CloudRegionLocation {
                region: "eu-central-1".to_string(),
                country: Some("DE"),
                is_in_eea: true,
            })
        );
        assert_eq!(
            location("us-east-1").map(|at| (at.country, at.is_in_eea)),
            Some((Some("US"), false))
        );
        assert_eq!(
            location(" West Europe ").map(|at| (at.region, at.country)),
            Some(("west europe".to_string(), Some("NL")))
        );
        assert_eq!(
            location("europe-west3").map(|at| at.country),
            Some(Some("DE"))
        );
        // Switzerland and the United Kingdom are outside the EEA.
        assert_eq!(location("eu-central-2").map(|at| at.is_in_eea), Some(false));
        assert_eq!(location("uksouth").map(|at| at.is_in_eea), Some(false));
    }

    #[test]
    fn a_multi_region_is_an_area_and_a_region_nobody_knows_is_not_guessed() {
        assert_eq!(
            cloud_region_location(Some("EU")),
            Some(CloudRegionLocation {
                region: "eu".to_string(),
                country: None,
                is_in_eea: true,
            })
        );
        assert_eq!(
            cloud_region_location(Some("US")).map(|at| at.country),
            Some(Some("US"))
        );
        assert_eq!(cloud_region_location(Some("mars-north-1")), None);
        assert_eq!(cloud_region_location(Some("  ")), None);
        assert_eq!(cloud_region_location(None), None);
    }

    #[test]
    fn the_eea_is_the_union_with_iceland_liechtenstein_and_norway() {
        assert!(is_eea_country(Some("de")));
        assert!(is_eea_country(Some("NO")));
        assert!(!is_eea_country(Some("CH")));
        assert!(!is_eea_country(Some("GB")));
        assert!(!is_eea_country(Some("")));
        assert!(!is_eea_country(None));
    }
}
