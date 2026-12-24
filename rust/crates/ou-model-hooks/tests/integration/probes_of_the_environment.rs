//! Global probes that register themselves (`"Probe"."setByItsEnvironment"`): their own
//! environment sets their name, their description or both each time they start, so these are
//! changed there alone. The rest of them, and every other probe, is the administrators'.

use crate::support::{refusal, TestResult, World};
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};

const REFUSAL: &str = "The name or description of this global probe cannot be changed here: set by GLOBAL_PROBE_* in config.env (probes in the Helm chart's values). Change it there and restart OneUptime.";

#[tokio::test]
async fn what_a_probes_own_environment_sets_is_changed_there_alone() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let admin = InteractionProps::master_admin(Some(world.owner.to_string()));
    let mut probes = Vec::new();
    for (name, set) in [
        ("frankfurt", Some(vec!["name", "description"])),
        ("tokyo", Some(vec!["name"])),
        ("added-by-hand", None),
    ] {
        let row = json!({
            "name": name, "slug": name, "key": name, "probeVersion": "1.0.0",
            "projectId": Value::Null, "isGlobalProbe": true,
        });
        let id = world.insert("Probe", row).await?;
        sqlx::query(r#"UPDATE "Probe" SET "setByItsEnvironment" = $2 WHERE "_id" = $1"#)
            .bind(id)
            .bind(set)
            .execute(&world.pool)
            .await?;
        probes.push(id);
    }
    let [frankfurt, tokyo, added] = probes[..] else {
        return Err("three probes are there".into());
    };

    let named = json!({"name": "Office"});
    let described = json!({"description": "In the office"});
    for (probe, change, is_refused) in [
        (frankfurt, &named, true),
        (frankfurt, &described, true),
        (tokyo, &named, true),
        (tokyo, &described, false),
        (added, &named, false),
        (added, &described, false),
    ] {
        let written = world
            .update("Probe", &[probe], change.clone(), &admin)
            .await;
        if is_refused {
            assert_eq!(refusal(written), REFUSAL, "{change}");
        } else {
            assert_eq!(written?, 1, "{change}");
        }
    }
    // One of several is enough, and none of them is changed then.
    let all = world.update("Probe", &probes, named, &admin).await;
    assert_eq!(refusal(all), REFUSAL);
    assert_eq!(
        world.stored("Probe", "name", &probes).await?,
        [json!("frankfurt"), json!("tokyo"), json!("Office")]
    );

    // What no environment sets of them stays the administrators', and so does taking one away.
    let on_new_monitors = json!({"shouldAutoEnableProbeOnNewMonitors": false});
    let written = world.update("Probe", &probes, on_new_monitors, &admin);
    assert_eq!(written.await?, 3);
    // The probe itself, as it starts under another name.
    let itself = InteractionProps::root();
    let renamed = json!({"name": "berlin"});
    let written = world.update("Probe", &[frankfurt], renamed, &itself).await;
    assert_eq!(written?, 1);
    assert_eq!(world.delete("Probe", &probes, &admin).await?, 3);
    Ok(())
}
