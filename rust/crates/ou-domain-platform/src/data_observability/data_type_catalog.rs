//! Every kind of sensitive data Data Security knows, shared from
//! [`ou_data_classifier::data_type_catalog`].

pub use ou_data_classifier::data_type_catalog::{DataTypeInfo, DATA_TYPE_CATALOG};

/// The country whose people a data type is about - a national ID number, a social security
/// number - as its ISO code (`DataTypeInfo.country`); none for one about anybody's.
pub fn country_of_data_type(id: &str) -> Option<&'static str> {
    ou_data_classifier::data_type_catalog::built_in_data_type(id).and_then(|info| info.country)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_of_data_type_maps_every_national_identifier_and_returns_none_for_global_types() {
        let expected = [
            ("us-ssn", "US"),
            ("us-itin", "US"),
            ("us-ein", "US"),
            ("us-passport", "US"),
            ("us-drivers-license", "US"),
            ("us-bank-routing-number", "US"),
            ("us-medicare-mbi", "US"),
            ("us-dea-number", "US"),
            ("us-npi", "US"),
            ("uk-nino", "GB"),
            ("uk-passport", "GB"),
            ("uk-driving-licence", "GB"),
            ("uk-sort-code", "GB"),
            ("uk-nhs-number", "GB"),
            ("ca-sin", "CA"),
            ("mx-curp", "MX"),
            ("mx-rfc", "MX"),
            ("br-cpf", "BR"),
            ("br-cnpj", "BR"),
            ("ar-cuit", "AR"),
            ("cl-rut", "CL"),
            ("es-dni", "ES"),
            ("es-nie", "ES"),
            ("pt-nif", "PT"),
            ("fr-nir", "FR"),
            ("de-tax-id", "DE"),
            ("de-health-insurance-number", "DE"),
            ("it-codice-fiscale", "IT"),
            ("nl-bsn", "NL"),
            ("be-national-number", "BE"),
            ("pl-pesel", "PL"),
            ("se-personnummer", "SE"),
            ("no-fodselsnummer", "NO"),
            ("dk-cpr", "DK"),
            ("fi-hetu", "FI"),
            ("ie-ppsn", "IE"),
            ("ch-ahv", "CH"),
            ("ro-cnp", "RO"),
            ("bg-egn", "BG"),
            ("hr-oib", "HR"),
            ("gr-amka", "GR"),
            ("tr-tckn", "TR"),
            ("il-teudat-zehut", "IL"),
            ("za-id", "ZA"),
            ("ae-emirates-id", "AE"),
            ("sa-national-id", "SA"),
            ("in-aadhaar", "IN"),
            ("in-pan", "IN"),
            ("in-ifsc", "IN"),
            ("cn-resident-id", "CN"),
            ("jp-my-number", "JP"),
            ("kr-rrn", "KR"),
            ("sg-nric", "SG"),
            ("hk-hkid", "HK"),
            ("tw-national-id", "TW"),
            ("th-national-id", "TH"),
            ("my-mykad", "MY"),
            ("id-nik", "ID"),
            ("au-tfn", "AU"),
            ("au-bsb", "AU"),
            ("au-medicare-number", "AU"),
            ("nz-ird", "NZ"),
            ("ru-snils", "RU"),
            ("ru-inn", "RU"),
        ];
        assert_eq!(
            DATA_TYPE_CATALOG.len(),
            ou_data_classifier::data_type_catalog::DATA_TYPE_CATALOG.len()
        );
        for (id, country) in expected {
            assert_eq!(country_of_data_type(id), Some(country), "id={id}");
        }
        assert_eq!(country_of_data_type("email-address"), None);
        assert_eq!(country_of_data_type("internal-document"), None);
        assert_eq!(country_of_data_type("unknown-type"), None);
    }
}
