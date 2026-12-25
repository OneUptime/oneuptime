//! The analysis of an incident or alert in its chat channels (#17973): in every product, as the
//! update "OneUptime AI" of the notification rules, once, and only when it has something to say.

use super::chat_products::{ChatProducts, Posted, PRODUCTS};
use super::{ScriptedModel, TestResult, World};
use ou_ai::remediation::installed_record_feeds;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::record_entries::RecordEntry;
use std::sync::Arc;

/// Where messages went: product and channel, sorted.
fn places(posted: &[Posted]) -> Vec<(&'static str, &str)> {
    let mut places: Vec<_> = posted
        .iter()
        .map(|message| (message.product, message.channel.as_str()))
        .collect();
    places.sort_unstable();
    places
}

/// The channel `name`, in every product.
fn in_every_product(name: &str) -> Vec<(&'static str, &str)> {
    let mut places: Vec<_> = PRODUCTS.iter().map(|product| (*product, name)).collect();
    places.sort_unstable();
    places
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_analysis_of_an_incident_and_of_an_alert_arrives_in_all_four_chat_products(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let chat = ChatProducts::connect(&world).await?;
    let incident = world.incident("Checkout is down", false).await?;
    let alert = world.alert("Checkout answers slowly").await?;
    for record in [&incident, &alert] {
        // One channel whose rule posts what OneUptime AI finds, and one whose rule does not.
        chat.give_channels(&[record], &PRODUCTS, "findings", "AI")
            .await?;
        chat.give_channels(&[record], &PRODUCTS, "states", "StateChanges")
            .await?;

        let run = world
            .investigate(record, &ScriptedModel::that_reads("NO_CODE_FIX"))
            .await?;
        let posted = chat.take();
        assert_eq!(places(&posted), in_every_product("findings"), "{posted:#?}");
        for message in &posted {
            for said in ["Automated Root Cause Analysis", "A leak in the pool"] {
                assert!(message.body.contains(said), "no {said:?} in {message:?}");
            }
        }
        // On its timeline too, linked to its run, by which the card finds its report.
        let analyses = world.analyses_of(record).await?;
        assert_eq!(analyses.len(), 1);
        assert!(analyses[0].0.contains("A leak in the pool"));
        assert_eq!(analyses[0].1, Some(run));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_analysis_without_a_cause_is_on_the_timeline_and_calls_nobody() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let chat = ChatProducts::connect(&world).await?;
    let incident = world.incident("Checkout is down", false).await?;
    let alert = world.alert("Checkout answers slowly").await?;
    for record in [&incident, &alert] {
        chat.give_channels(&[record], &PRODUCTS, "findings", "AI")
            .await?;
        // It says so itself; or it read nothing, whatever it says.
        for model in [
            ScriptedModel::that_reads("INCONCLUSIVE"),
            ScriptedModel::following([], "CODE_FIX"),
        ] {
            let before = world.analyses_of(record).await?.len();
            world.investigate(record, &model).await?;
            assert_eq!(world.analyses_of(record).await?.len(), before + 1);
            let posted = chat.take();
            assert!(posted.is_empty(), "{posted:#?}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_analysis_nobody_could_judge_is_told() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let chat = ChatProducts::connect(&world).await?;
    let incident = world.incident("Checkout is down", false).await?;
    chat.give_channels(&[&incident], &["Slack"], "findings", "AI")
        .await?;
    world
        .investigate(&incident, &ScriptedModel::that_reads("I cannot say."))
        .await?;
    assert_eq!(places(&chat.take()), [("Slack", "findings")]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_incident_s_analysis_goes_where_its_other_entries_go() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let chat = ChatProducts::connect(&world).await?;
    let private = world.incident("Payroll data was read", true).await?;
    chat.give_channels(&[&private], &["Slack"], "private-findings", "AI")
        .await?;
    // Another incident's channel, which hears of nothing here.
    let public = world.incident("Checkout is down", false).await?;
    chat.give_channels(&[&public], &["Slack"], "public-findings", "AI")
        .await?;

    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(world.pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let fix = RecordEntry::new("AutoRemediation", "A fix of it was proposed.").posted();
    assert!(installed_record_feeds().write(&db, &private, fix).await);
    let of_a_fix = chat.take();
    assert_eq!(places(&of_a_fix), [("Slack", "private-findings")]);

    world
        .investigate(&private, &ScriptedModel::that_reads("NO_CODE_FIX"))
        .await?;
    assert_eq!(places(&chat.take()), places(&of_a_fix));
    Ok(())
}
