//! Printing a license, its inputs or the license server's record of it - as
//! `{:?}` in a log line, a panic or a failed assertion prints it - shows no
//! license key and no license token: whoever holds either activates the
//! license.

use std::collections::{BTreeMap, HashMap};

use chrono::{TimeZone, Utc};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseTokenClaims, ManagedLicenseRecord,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "never-print-this-license-secret-3c9d";

fn secret() -> String {
    SECRET.to_string()
}

#[test]
fn no_license_key_or_token_is_printed() -> TestResult {
    let claims = LicenseTokenClaims {
        iss: "https://oneuptime.com".to_string(),
        aud: "oneuptime-enterprise-license".to_string(),
        sub: "license-1".to_string(),
        license_key: secret(),
        company_name: "Acme".to_string(),
        user_limit: Some(10),
        is_evaluation: false,
        features: vec!["*".to_string()],
        exp: 1_900_000_000,
        iat: None,
        instance_id: None,
        environment: None,
        can_be_white_labelled: None,
    };
    let inputs = LicenseInputs {
        env_token: Some(secret()),
        db_token: Some(secret()),
        ..LicenseInputs::default()
    };
    let expires_at = Utc
        .timestamp_opt(1_900_000_000, 0)
        .single()
        .ok_or("no such time")?;
    let record = ManagedLicenseRecord {
        id: "license-1".to_string(),
        license_key: secret(),
        company_name: "Acme".to_string(),
        user_limit: None,
        is_evaluation: false,
        features: Vec::new(),
        expires_at,
        can_be_white_labelled: false,
        instances: BTreeMap::new(),
        portal_tokens: HashMap::from([(secret(), false)]),
        activity_log: Vec::new(),
    };

    let printed = [
        format!("{claims:?}"),
        format!("{inputs:?}"),
        format!("{record:?}"),
    ];
    for line in &printed {
        assert!(!line.contains(SECRET), "{line}");
        assert!(line.ends_with(", .. }"), "{line}");
    }
    // What is no secret still reads.
    assert!(
        printed[0].contains(r#"company_name: "Acme""#),
        "{}",
        printed[0]
    );
    assert!(
        printed[1].contains("has_env_token: true, has_db_token: true"),
        "{}",
        printed[1]
    );
    assert!(printed[2].contains("portal_tokens: 1"), "{}", printed[2]);

    // A loader prints the inputs it holds the same way.
    let loader = format!("{:?}", InMemoryLicenseInputsLoader::new(inputs));
    assert!(!loader.contains(SECRET), "{loader}");
    Ok(())
}
