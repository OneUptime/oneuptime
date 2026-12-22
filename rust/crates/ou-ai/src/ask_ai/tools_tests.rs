use super::{ch, ch_gated, pg, pg_gated, AskAiGate};

#[test]
fn const_tool_builders_populate_flags_and_gates_at_runtime() {
    let tables: &'static [&'static str] = &["Service", "Incident"];
    let t_pg = pg("custom_pg", tables);
    assert_eq!(t_pg.name, "custom_pg");
    assert_eq!(t_pg.tables, tables);
    assert!(!t_pg.reads_clickhouse);
    assert!(!t_pg.reads_ai_runs);
    assert_eq!(t_pg.gate, AskAiGate::ViewerTables);

    let t_pg_gated = pg_gated("custom_pg_gated", tables, AskAiGate::AnyOfTables);
    assert_eq!(t_pg_gated.name, "custom_pg_gated");
    assert!(!t_pg_gated.reads_clickhouse);
    assert_eq!(t_pg_gated.gate, AskAiGate::AnyOfTables);

    let t_ch = ch("custom_ch", &["Log"]);
    assert_eq!(t_ch.name, "custom_ch");
    assert!(t_ch.reads_clickhouse);
    assert!(!t_ch.reads_ai_runs);
    assert_eq!(t_ch.gate, AskAiGate::ViewerTables);

    let t_ch_gated = ch_gated("custom_ch_gated", &["Span"], AskAiGate::Containers);
    assert_eq!(t_ch_gated.name, "custom_ch_gated");
    assert!(t_ch_gated.reads_clickhouse);
    assert_eq!(t_ch_gated.gate, AskAiGate::Containers);
}
