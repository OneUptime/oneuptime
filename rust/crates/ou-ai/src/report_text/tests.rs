use super::*;
use crate::investigation_report::{build_branded_report, InfrastructureCalls, ReportCitation};

/// An analysis as a model writes it in a language, and what the server reads of it.
struct Analysis {
    text: &'static str,
    summary: &'static str,
    /// The summary as plain text, without its citations.
    in_short: &'static str,
    root_cause: &'static str,
    ruled_out: [&'static str; 2],
    next_steps: &'static str,
}

const ENGLISH: Analysis = Analysis {
    text: "**Summary**
Checkout fails because the payments-db connection pool is exhausted [C1].

**Impact**
- **Users:** about 1,240 failed checkout requests since 14:02 [C2].
- **Services:** checkout-api, and cart-api, which calls it.
- **SLOs:** Checkout availability is At Risk, 38% of its error budget left [C1].

**Most likely root cause** (medium confidence)
Release 2026.09.14-2 set `DB_POOL_MAX` to 10 [C1].

**Evidence**
- pool waits rose from 0 to 1,900 [C1]
- **Note:** the pool still holds 10 after the restart [C3].

**Ruled out**
- **A traffic spike:** checkout requests were flat [C2].
- **A database fault:** payments-db CPU stayed under 20% [C3].

**Suggested next steps**
1. Roll checkout-api back.
2. Set `DB_POOL_MAX` back to 50.",
    summary: "Checkout fails because the payments-db connection pool is exhausted [C1].",
    in_short: "Checkout fails because the payments-db connection pool is exhausted.",
    root_cause: "Release 2026.09.14-2 set `DB_POOL_MAX` to 10 [C1].",
    ruled_out: [
        "**A traffic spike:** checkout requests were flat [C2].",
        "**A database fault:** payments-db CPU stayed under 20% [C3].",
    ],
    next_steps: "1. Roll checkout-api back.\n2. Set `DB_POOL_MAX` back to 50.",
};

const CHINESE: Analysis = Analysis {
    text: "**摘要**
结账服务因 payments-db 连接池耗尽而失败 [C1]。

**影响**
- **用户：** 自 14:02 起约 1,240 个失败的结账请求 [C2]。
- **服务：** checkout-api，以及调用它的 cart-api。
- **SLOs：** 结账可用性处于风险中，剩余 38% 的错误预算 [C1]。

**最可能的根本原因**（中等置信度）
版本 2026.09.14-2 将 `DB_POOL_MAX` 设为 10 [C1]。

**证据**
- 连接池等待从 0 升至 1,900 [C1]
- **注意：** 重启后连接池上限仍为 10 [C3]。

**已排除的原因**
- **流量激增：** 结账请求量保持平稳 [C2]。
- **数据库故障：** payments-db 的 CPU 低于 20% [C3]。

**建议的后续步骤**
1. 回滚 checkout-api。
2. 将 `DB_POOL_MAX` 恢复为 50。",
    summary: "结账服务因 payments-db 连接池耗尽而失败 [C1]。",
    in_short: "结账服务因 payments-db 连接池耗尽而失败。",
    root_cause: "版本 2026.09.14-2 将 `DB_POOL_MAX` 设为 10 [C1]。",
    ruled_out: [
        "**流量激增：** 结账请求量保持平稳 [C2]。",
        "**数据库故障：** payments-db 的 CPU 低于 20% [C3]。",
    ],
    next_steps: "1. 回滚 checkout-api。\n2. 将 `DB_POOL_MAX` 恢复为 50。",
};

const GERMAN: Analysis = Analysis {
    text: "## Zusammenfassung
Der Checkout schlägt fehl, weil der Verbindungspool von payments-db erschöpft ist [C1].

## Auswirkungen
- **Benutzer:** etwa 1.240 fehlgeschlagene Checkout-Anfragen seit 14:02 [C2].
- **Dienste:** checkout-api und cart-api, das es aufruft.
- **SLOs:** Die Verfügbarkeit ist gefährdet, 38 % des Fehlerbudgets übrig [C1].

## Wahrscheinlichste Grundursache (mittlere Sicherheit)
Release 2026.09.14-2 setzte `DB_POOL_MAX` auf 10 [C1].

## Belege
- Die Wartezeiten im Pool stiegen von 0 auf 1.900 [C1]

## Ausgeschlossene Ursachen
- **Eine Lastspitze:** Die Checkout-Anfragen blieben gleich [C2].
- **Ein Datenbankfehler:** Die CPU von payments-db blieb unter 20 % [C3].

## Vorgeschlagene nächste Schritte
1. checkout-api zurückrollen.",
    summary:
        "Der Checkout schlägt fehl, weil der Verbindungspool von payments-db erschöpft ist [C1].",
    in_short: "Der Checkout schlägt fehl, weil der Verbindungspool von payments-db erschöpft ist.",
    root_cause: "Release 2026.09.14-2 setzte `DB_POOL_MAX` auf 10 [C1].",
    ruled_out: [
        "**Eine Lastspitze:** Die Checkout-Anfragen blieben gleich [C2].",
        "**Ein Datenbankfehler:** Die CPU von payments-db blieb unter 20 % [C3].",
    ],
    next_steps: "1. checkout-api zurückrollen.",
};

const ARABIC: Analysis = Analysis {
    text: "**الملخص**
فشلت خدمة الدفع لأن مجمع اتصالات payments-db استُنفد [C1].

**التأثير**
- **المستخدمون:** نحو 1,240 طلب دفع فاشل منذ 14:02 [C2].
- **الخدمات:** checkout-api و cart-api التي تستدعيها.
- **أهداف SLO:** توفر الدفع معرض للخطر [C1].

**السبب الجذري الأكثر احتمالًا** (ثقة متوسطة)
ضبط الإصدار 2026.09.14-2 قيمة `DB_POOL_MAX` على 10 [C1].

**الأدلة**
- ارتفع انتظار المجمع من 0 إلى 1,900 [C1]

**الأسباب المستبعدة**
- **ارتفاع مفاجئ في الحركة:** ظل عدد طلبات الدفع ثابتًا [C2].
- **عطل في قاعدة البيانات:** بقي استخدام المعالج أقل من 20% [C3].

**الخطوات التالية المقترحة**
1. أرجع checkout-api إلى الإصدار السابق.",
    summary: "فشلت خدمة الدفع لأن مجمع اتصالات payments-db استُنفد [C1].",
    in_short: "فشلت خدمة الدفع لأن مجمع اتصالات payments-db استُنفد.",
    root_cause: "ضبط الإصدار 2026.09.14-2 قيمة `DB_POOL_MAX` على 10 [C1].",
    ruled_out: [
        "**ارتفاع مفاجئ في الحركة:** ظل عدد طلبات الدفع ثابتًا [C2].",
        "**عطل في قاعدة البيانات:** بقي استخدام المعالج أقل من 20% [C3].",
    ],
    next_steps: "1. أرجع checkout-api إلى الإصدار السابق.",
};

/// The report a run posts of an analysis, with all that OneUptime puts around it.
fn posted(analysis: &str) -> String {
    let citation = |id: &str, label: &str| ReportCitation {
        id: id.to_string(),
        tool_name: "query_logs".to_string(),
        label: label.to_string(),
        row_count: 12,
    };
    build_branded_report(
        analysis,
        Some("_This run stopped early: it kept repeating calls that showed it nothing new._"),
        &[
            citation("C1", "Logs of checkout-api"),
            citation("C2", "Traces of checkout-api"),
        ],
        2,
        InfrastructureCalls::default(),
        Some("lab-model"),
    )
}

#[test]
fn a_report_is_read_in_the_language_it_is_written_in() {
    for analysis in [ENGLISH, CHINESE, GERMAN, ARABIC] {
        let text = analysis.text;
        for report in [text.to_string(), text.replace('\n', "\r\n"), posted(text)] {
            let causes = extract_ruled_out_causes(&report, 5);
            assert_eq!(causes, analysis.ruled_out, "{report}");
            for (read, expected) in [
                (summary_section(&report), analysis.summary),
                (report_summary(&report), analysis.in_short),
                (extract_root_cause_section(&report), analysis.root_cause),
                (next_steps_section(&report), analysis.next_steps),
            ] {
                let expected = Some(expected.to_string());
                assert_eq!(read, expected, "{report}");
            }
        }
    }
}

#[test]
fn a_report_in_short_is_its_summary_else_its_cause_else_all_it_says() {
    for (report, expected) in [
        (
            "**Summary** — The deployment has 0 of 2 ready replicas [C1][C2], because its image cannot be pulled [C3].\n\n**Evidence** — x",
            Some("The deployment has 0 of 2 ready replicas, because its image cannot be pulled."),
        ),
        (
            "**Summary** — The **checkout** image comes from [the registry](https://registry.example.com) rejecting\nthe `v2.4.1` tag.",
            Some("The checkout image comes from the registry rejecting the v2.4.1 tag."),
        ),
        (
            "**Most likely root cause** (medium confidence)\nThe image tag v2.4.1 does not exist [C1].\n\n**Evidence** — x",
            Some("The image tag v2.4.1 does not exist."),
        ),
        (
            "**最可能的根本原因**（高置信度）\n镜像标签 v2.4.1 不存在，所以无法拉取 [C1]。",
            Some("镜像标签 v2.4.1 不存在，所以无法拉取。"),
        ),
        (
            "The pods are killed because the memory limit is 256Mi while the heap is 512Mi.",
            Some("The pods are killed because the memory limit is 256Mi while the heap is 512Mi."),
        ),
        (
            "**Evidence** — the checkout pods restart every 4 minutes with exit code 137 [C2].",
            Some("Evidence — the checkout pods restart every 4 minutes with exit code 137."),
        ),
        ("**Summary** — Unknown.\n\n**Evidence** — the pods restart every 4 minutes.", None),
        ("## Evidence\n- one", None),
        ("Too short.", None),
        ("  \n", None),
    ] {
        for report in [report.to_string(), posted(report)] {
            assert_eq!(report_summary(&report).as_deref(), expected, "{report}");
        }
    }
}

#[test]
fn the_causes_ruled_out_are_the_items_of_their_section() {
    let report = "**Evidence**\n- the pool is dry\n\n**Ruled out**\n\
        - **A deploy:** none since 09:00\n  and none before.\n\
        * the network\n\
        1. **DNS**: every name resolves\n\
        2) a quota\n\n\
        Nothing else was checked.\n\n\
        **Suggested next steps**\n- Roll back.";
    let causes = [
        "**A deploy:** none since 09:00 and none before.",
        "the network",
        "**DNS**: every name resolves",
        "a quota",
    ];
    assert_eq!(extract_ruled_out_causes(report, 5), causes);
    assert_eq!(extract_ruled_out_causes(report, 2), causes[..2]);
    // They may be a part of another section.
    for report in [
        "# Root cause\nThe pool is dry.\n\n## Ruled Out Causes\n- the network\n* a quota\n\n## Next Steps\n- Roll back.",
        "## 最可能的根本原因\n### 连接池耗尽\n一次发布改了上限。\n### 已排除的原因\n- the network\n- a quota\n\n## 证据\n- 无",
    ] {
        assert_eq!(
            extract_ruled_out_causes(report, 5),
            ["the network", "a quota"],
            "{report}"
        );
    }
    // A section in prose lists none, and neither does a report without one.
    assert!(extract_ruled_out_causes("**Ruled out**\nNothing was.", 5).is_empty());
    assert!(extract_ruled_out_causes("**Evidence**\n- the pool is dry", 5).is_empty());
}

#[test]
fn a_citation_is_left_out_with_the_space_before_it() {
    for (text, expected) in [
        ("The pool ran dry [C1].", "The pool ran dry."),
        ("dry [C1][C22] [C333], then empty", "dry, then empty"),
        ("连接池耗尽 [C1]，结账失败 [C2]。", "连接池耗尽，结账失败。"),
        // Other brackets are the text's own.
        (
            "orders[0] [C1234] [C] [c1] [Cx] [",
            "orders[0] [C1234] [C] [c1] [Cx] [",
        ),
        ("", ""),
    ] {
        assert_eq!(without_citations(text), expected);
    }
}

#[test]
fn the_first_next_step_is_read_by_itself() {
    let first = |steps: &str| {
        let analysis =
            format!("**Summary**\nCheckout is down.\n\n**Suggested next steps**\n{steps}");
        first_next_step(&posted(&analysis))
    };
    for (steps, step) in [
        (
            "- Roll back to v2.4.0.\n- Then check the registry.",
            "Roll back to v2.4.0.",
        ),
        (
            "1) Roll **checkout** back to `v2.4.0` [C1].\n2) Pin the tag [C2].",
            "Roll checkout back to v2.4.0.",
        ),
        // The lines an item goes on over, and a detail below it.
        (
            "- Raise the memory limit of deployment api\n  to 1Gi, then watch its heap.\n- Look.",
            "Raise the memory limit of deployment api to 1Gi, then watch its heap.",
        ),
        (
            "1. Restart the pod:\n    - kubectl delete pod api-0\n2. Watch it.",
            "Restart the pod: - kubectl delete pod api-0",
        ),
        (
            "Do these in this order.\n- Raise the memory limit.\n\nAnything else can wait.",
            "Raise the memory limit.",
        ),
        // No list: the first paragraph.
        (
            "\nRoll the deployment back to v2.4.0,\nthen pin the image tag.\n\nLater, add an alert.",
            "Roll the deployment back to v2.4.0, then pin the image tag.",
        ),
    ] {
        assert_eq!(first(steps).as_deref(), Some(step), "{steps}");
    }
    // Too short to say anything, and none suggested.
    assert_eq!(first("- Wait."), None);
    assert_eq!(
        first_next_step(&posted("**Summary**\nCheckout is down.")),
        None
    );
    assert_eq!(first_next_step(""), None);

    let in_chinese = "**摘要**\ncheckout 不可用。\n\n**建议的后续步骤**\n\
        1. 将部署回滚到 `v2.4.0` [C1]。\n2. 固定镜像标签。";
    assert_eq!(
        first_next_step(&posted(in_chinese)).as_deref(),
        Some("将部署回滚到 v2.4.0。")
    );
}
