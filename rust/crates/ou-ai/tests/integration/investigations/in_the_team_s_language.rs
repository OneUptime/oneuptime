//! A report in the language that a team's notes ask for: the run is told the words its headings
//! are read by, and what it wrote is read as an English report is.

use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{Failure, ScriptedModel, Step, TestResult, World};

/// A report as a model writes it by the words it is told.
const REPORT: &str = "**摘要**\n结账服务因连接池耗尽而失败 [C1]。\n\n**最可能的根本原因**（中等置信度）\n版本 2026.09.14-2 将连接池上限设为 10 [C1]。\n\n**已排除的原因**\n- **流量激增：** 结账请求量保持平稳 [C1]。\n- **数据库故障：** CPU 低于 20% [C1]。\n\n**建议的后续步骤**\n1. 回滚 checkout-api。";

/// A model that reads something and writes [`REPORT`], and says `in_short` of it.
fn writing_chinese(in_short: &'static str) -> Arc<ScriptedModel> {
    let script = [
        Step::Tool("query_incidents", json!({})),
        Step::Report(REPORT),
    ];
    Arc::new(ScriptedModel {
        script: Mutex::new(VecDeque::from(script)),
        verdict: "NO_CODE_FIX",
        in_short,
        asked: Mutex::default(),
        offered: Mutex::default(),
    })
}

/// What the run was told before it was asked anything.
fn instructions_of(model: &ScriptedModel) -> String {
    let asked = model.asked.lock();
    let first = asked.first().and_then(|messages| messages.first());
    first.map_or_else(String::new, |message| message.content.clone())
}

/// What the run kept of its report: in short, and the causes it ruled out.
async fn concluded(world: &World, run: Uuid) -> Result<(Option<String>, Value), Failure> {
    Ok(sqlx::query_as(
        r#"SELECT run."analysisTldr", event."resultSummary" -> 'ruledOutCauses'
             FROM "AIRun" run JOIN "AIRunEvent" event ON event."aiRunId" = run."_id"
            WHERE run."_id" = $1 AND event."eventType" = 'RunCompleted'"#,
    )
    .bind(run)
    .fetch_one(&world.pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_in_the_language_of_the_team_s_notes_is_read_as_an_english_one() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    sqlx::query(r#"UPDATE "Project" SET "aiContext" = '用中文回复' WHERE "_id" = $1"#)
        .bind(world.project)
        .execute(&world.pool)
        .await?;
    let incident = world.incident("Checkout is down", false).await?;
    for (in_short, kept) in [
        ("摘要：连接池耗尽，结账失败。", "连接池耗尽，结账失败。"),
        // One that says nothing: the summary of the report stands in for it.
        ("摘要：无。", "结账服务因连接池耗尽而失败。"),
    ] {
        let model = writing_chinese(in_short);
        let run = world.investigate(&incident, &model).await?;

        let instructions = instructions_of(&model);
        for told in [
            "用中文回复",
            "| Language | Summary | Impact | Most likely root cause | Evidence | Ruled out | Suggested next steps | Users | Services | SLOs |",
            "| Chinese (Simplified), 简体中文 | 摘要 | 影响 | 最可能的根本原因 | 证据 | 已排除的原因 | 建议的后续步骤 | 用户 | 服务 | SLOs |",
        ] {
            assert!(instructions.contains(told), "no {told:?} in {instructions}");
        }
        let (summary, ruled_out) = concluded(&world, run).await?;
        assert_eq!(summary.as_deref(), Some(kept));
        assert_eq!(
            ruled_out,
            json!([
                "**流量激增：** 结账请求量保持平稳 [C1]。",
                "**数据库故障：** CPU 低于 20% [C1]。"
            ])
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_without_notes_is_told_of_no_other_language() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let incident = world.incident("Checkout is down", false).await?;
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    let run = world.investigate(&incident, &model).await?;
    let instructions = instructions_of(&model);
    assert!(
        instructions.contains("**Suggested next steps**"),
        "{instructions}"
    );
    assert!(!instructions.contains("| Language |"), "{instructions}");
    let (summary, _) = concluded(&world, run).await?;
    assert_eq!(
        summary.as_deref(),
        Some("Checkout's connection pool is exhausted.")
    );
    Ok(())
}
