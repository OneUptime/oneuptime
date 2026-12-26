//! What a one-time code secret is saved with: a setup key or a link that a probe can make codes
//! from (#17537).

use crate::support::{refusal, TestResult, World};
use ou_db_pg::metadata::find_table;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use uuid::Uuid;

const TABLE: &str = "MonitorSecret";
const KEY: &str = "JBSWY3DPEHPK3PXP";
/// The key as it is stored, with what an app takes when a site says no more.
const STORED: &str =
    "otpauth://totp/OneUptime?secret=JBSWY3DPEHPK3PXP&algorithm=SHA1&digits=6&period=30";

fn secret(name: &str, secret_type: &str, value: &str) -> Value {
    json!({
        "name": name,
        "secretType": secret_type,
        "secretValue": value,
        "monitorAccess": "All Monitors",
    })
}

/// The type and the value of a secret, as the check of a monitor reads them.
async fn held(world: &World, id: Uuid) -> TestResult<[Value; 2]> {
    let table = find_table(TABLE).ok_or(TABLE)?;
    let columns = ["secretType", "secretValue"];
    let select: Map<String, Value> =
        Map::from_iter(columns.map(|column| (column.to_string(), json!(true))));
    let root = InteractionProps::root_no_hooks();
    let row = world
        .svc
        .find_one_by_id(table, id, Some(&select), &root)
        .await?;
    let row = row.ok_or("the secret is gone")?;
    Ok(columns.map(|column| row[column].clone()))
}

#[tokio::test]
async fn a_setup_key_is_one_that_makes_codes_or_is_refused_with_the_reason() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let typed = "OTPAUTH://TOTP/ACME:jane?secret=jbsw%20y3dp%20ehpk%203pxp&issuer=ACME";
    let created = world.create(TABLE, secret("Sign-in", "TOTP", typed), &owner);
    let id = created.await?;
    assert_eq!(held(&world, id).await?, [json!("TOTP"), json!(STORED)]);

    for (value, reason) in [
        (
            "JBSWY3DPEHPK",
            "This setup key is too short: a setup key has at least 16 characters. Check that you copied all of it.",
        ),
        (
            "otpauth://totp/ACME?secret=JBSWY3DPEHPK3PXP&digits=7",
            "This link asks for codes of 7 digits. A monitor can make codes of 6 or 8 digits.",
        ),
    ] {
        let another = secret("Another", "TOTP", value);
        let refused = world.create(TABLE, another, &owner).await;
        assert_eq!(refusal(refused), reason);
        let changed = json!({ "secretValue": value });
        let refused = world.update(TABLE, &[id], changed, &owner).await;
        assert_eq!(refusal(refused), reason);
    }

    let link = "otpauth://totp/ACME?secret=JBSWY3DPEHPK3PXP&algorithm=SHA-256&digits=8&period=60";
    let changed = json!({ "secretValue": link });
    assert_eq!(world.update(TABLE, &[id], changed, &owner).await?, 1);
    let stored =
        "otpauth://totp/OneUptime?secret=JBSWY3DPEHPK3PXP&algorithm=SHA256&digits=8&period=60";
    assert_eq!(held(&world, id).await?, [json!("TOTP"), json!(stored)]);
    Ok(())
}

/// A Text secret is sent as it is: the key that makes the codes must not get there by itself.
#[tokio::test]
async fn a_setup_key_does_not_become_the_text_of_its_secret() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let code = secret("Code", "TOTP", KEY);
    let code = world.create(TABLE, code, &owner).await?;
    let password = secret("Password", "Text", "correct horse");
    let password = world.create(TABLE, password, &owner).await?;

    let as_text = |value: &str| json!({ "secretType": "Text", "secretValue": value });
    for (ids, data, reason) in [
        (
            vec![code, password],
            json!({ "secretValue": KEY }),
            "This update gives one value to one-time code (TOTP) secrets and other secrets together. Update the one-time code secrets on their own.",
        ),
        (
            vec![code],
            as_text("jbsw y3dp ehpk 3pxp"),
            "This is the setup key the secret holds now. A Text secret is sent as written, so the key itself would be sent where the one-time code went. Enter the new text value, or keep the type One-time code (TOTP).",
        ),
        (
            vec![code],
            as_text("  "),
            "A secret's type changes only together with a new value, because the value it holds means something else in the other type. Enter the new value along with the type.",
        ),
    ] {
        let changed = world.update(TABLE, &ids, data, &owner).await;
        assert_eq!(refusal(changed), reason);
    }
    assert_eq!(held(&world, code).await?, [json!("TOTP"), json!(STORED)]);

    let text = as_text("battery staple");
    assert_eq!(world.update(TABLE, &[code], text, &owner).await?, 1);
    let as_code = json!({ "secretType": "TOTP", "secretValue": KEY });
    assert_eq!(world.update(TABLE, &[password], as_code, &owner).await?, 1);
    assert_eq!(
        held(&world, code).await?,
        [json!("Text"), json!("battery staple")]
    );
    assert_eq!(
        held(&world, password).await?,
        [json!("TOTP"), json!(STORED)]
    );
    Ok(())
}
