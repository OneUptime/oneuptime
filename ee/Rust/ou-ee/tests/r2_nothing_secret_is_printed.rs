//! Printing a license or its inputs - as `{:?}` in a log line, a panic or a failed
//! assertion prints it - shows no license key and no license token: whoever holds
//! either activates the license.

use ou_ee::license::{InMemoryLicenseInputsLoader, LicenseInputs, LicenseTokenClaims};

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

    let printed = [format!("{claims:?}"), format!("{inputs:?}")];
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

    // A loader prints the inputs it holds the same way.
    let loader = format!("{:?}", InMemoryLicenseInputsLoader::new(inputs));
    assert!(!loader.contains(SECRET), "{loader}");
    Ok(())
}
