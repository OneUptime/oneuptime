//! Drawing more of a lineage diagram where it is (Node's `Types/DataObservability/
//! DataLineageExpansion.ts`, at `9d77202ce4e`): a request names what is drawn already, so nothing
//! is drawn twice - each table with its side and steps, and each dashboard. Nothing it names needs
//! trusting: every read is the project's own, and a table it names that is not the project's is
//! never drawn.

use crate::data_observability::lineage::types::{
    Side, MAX_DATA_LINEAGE_DASHBOARDS, MAX_DATA_LINEAGE_DRAWN_TABLES,
};
use ou_database_agent::js::is_js_uuid;
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// What a card is, by its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    /// `table:<id>`.
    Table,
    /// `pipeline:<id>`.
    Pipeline,
}

/// A card's id read apart (`readLineageCardId`): `table:<uuid>` or `pipeline:<uuid>`, anything
/// else none.
pub fn read_card_id(value: &str) -> Option<(CardKind, Uuid)> {
    let (kind, id) = if let Some(id) = value.strip_prefix("table:") {
        (CardKind::Table, id)
    } else if let Some(id) = value.strip_prefix("pipeline:") {
        (CardKind::Pipeline, id)
    } else {
        return None;
    };
    if !is_js_uuid(id) {
        return None;
    }
    Uuid::parse_str(id).ok().map(|id| (kind, id))
}

/// A table drawn already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawnTable {
    /// Its id.
    pub data_asset_id: Uuid,
    /// Its side.
    pub side: Side,
    /// Its steps from the drawing's own card: negative upstream.
    pub depth: i64,
}

/// A request to draw more (`DataLineageExpandRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandRequest {
    /// The card the drawing is about.
    pub focus_node_id: String,
    /// The card whose tables not drawn are asked for.
    pub node_id: String,
    /// Which of its ways: Upstream or Downstream.
    pub side: Side,
    /// Every table drawn, the card asked about among them.
    pub tables: Vec<DrawnTable>,
    /// Every dashboard drawn.
    pub data_dashboard_ids: Vec<Uuid>,
    /// Each new arrow between two tables with the columns it carries.
    pub with_columns: bool,
}

const TABLES_REFUSED: &str =
    "Name the tables drawn: tables, each with its dataAssetId, side and depth.";

fn read_drawn_table(value: &Value) -> Option<DrawnTable> {
    let item = value.as_object()?;
    let id = item
        .get("dataAssetId")?
        .as_str()
        .filter(|id| is_js_uuid(id))?;
    let side = Side::read(item.get("side")?)?;
    let depth = item.get("depth")?.as_f64()?;
    // A whole number within what a drawing holds.
    let limit = MAX_DATA_LINEAGE_DRAWN_TABLES as f64;
    if depth.fract() != 0.0 || depth.abs() > limit {
        return None;
    }
    Some(DrawnTable {
        data_asset_id: Uuid::parse_str(id).ok()?,
        side,
        // Whole and within a few hundred, so the cast is exact.
        depth: depth as i64,
    })
}

/// A request to draw more, read strictly (`readDataLineageExpandRequest`): the request, or why it
/// is refused, in words to send back. The drawing's own table is in the middle whatever the
/// request says of it, and a table named twice is read once.
pub fn read_expand_request(body: &Value) -> Result<ExpandRequest, String> {
    let empty = serde_json::Map::new();
    let data = body.as_object().unwrap_or(&empty);
    let text = |key: &str| data.get(key).and_then(Value::as_str);
    let Some((focus_kind, focus_id)) = text("focusNodeId").and_then(read_card_id) else {
        return Err("Name the card the drawing is about: focusNodeId, as table:<table ID> or pipeline:<pipeline ID>.".to_string());
    };
    let Some((node_kind, node_id)) = text("nodeId").and_then(read_card_id) else {
        return Err(
            "Name the card to draw more of: nodeId, as table:<table ID> or pipeline:<pipeline ID>."
                .to_string(),
        );
    };
    let focus_node_id = text("focusNodeId").unwrap_or_default().to_string();
    let node_text = text("nodeId").unwrap_or_default().to_string();
    if node_kind == CardKind::Pipeline && node_text != focus_node_id {
        return Err("A pipeline's card counts the tables it does not draw only on its own drawing: name a table's card, or that pipeline's.".to_string());
    }
    let side = data.get("side").and_then(Side::read);
    let Some(side) = side.filter(|side| matches!(side, Side::Upstream | Side::Downstream)) else {
        return Err("Say which way to draw more: side, Upstream or Downstream.".to_string());
    };
    let Some(given) = data.get("tables").and_then(Value::as_array) else {
        return Err(TABLES_REFUSED.to_string());
    };
    if given.len() > MAX_DATA_LINEAGE_DRAWN_TABLES {
        return Err(format!(
            "Name at most {MAX_DATA_LINEAGE_DRAWN_TABLES} drawn tables: no drawing holds more."
        ));
    }
    let focus_table = (focus_kind == CardKind::Table).then_some(focus_id);
    let mut tables: Vec<DrawnTable> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for entry in given {
        let Some(table) = read_drawn_table(entry) else {
            return Err(TABLES_REFUSED.to_string());
        };
        let is_focus = focus_table == Some(table.data_asset_id);
        // Only the drawing's own table is in the middle, and it always is.
        if !is_focus && table.side == Side::Focus {
            return Err("Only the table the drawing is about is in its middle: give every other table's side as Upstream or Downstream.".to_string());
        }
        if seen.insert(table.data_asset_id) {
            tables.push(if is_focus {
                DrawnTable {
                    data_asset_id: table.data_asset_id,
                    side: Side::Focus,
                    depth: 0,
                }
            } else {
                table
            });
        }
    }
    if let Some(focus) = focus_table.filter(|focus| !seen.contains(focus)) {
        seen.insert(focus);
        tables.push(DrawnTable {
            data_asset_id: focus,
            side: Side::Focus,
            depth: 0,
        });
    }
    if node_kind == CardKind::Table {
        let Some(drawn) = tables.iter().find(|table| table.data_asset_id == node_id) else {
            return Err(
                "The card to draw more of is not on the drawing: name it among the tables drawn."
                    .to_string(),
            );
        };
        if drawn.side != Side::Focus && drawn.side != side {
            return Err(
                "A table upstream has more drawn upstream, and a table downstream downstream."
                    .to_string(),
            );
        }
    }
    let dashboards_refused =
        || "Name the dashboards drawn by their IDs: dataDashboardIds.".to_string();
    let dashboards = match data.get("dataDashboardIds") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(ids)) => ids.clone(),
        Some(_) => return Err(dashboards_refused()),
    };
    let mut data_dashboard_ids: Vec<Uuid> = Vec::new();
    for id in &dashboards {
        let Some(id) = id
            .as_str()
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Err(dashboards_refused());
        };
        if !data_dashboard_ids.contains(&id) {
            data_dashboard_ids.push(id);
        }
    }
    if data_dashboard_ids.len() > MAX_DATA_LINEAGE_DASHBOARDS {
        return Err(format!(
            "Name at most {MAX_DATA_LINEAGE_DASHBOARDS} drawn dashboards: no drawing holds more."
        ));
    }
    Ok(ExpandRequest {
        focus_node_id,
        node_id: node_text,
        side,
        tables,
        data_dashboard_ids,
        with_columns: data.get("withColumns") == Some(&Value::Bool(true)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const T1: &str = "00000001-0000-4000-8000-000000000001";
    const T2: &str = "00000001-0000-4000-8000-000000000002";
    const P1: &str = "00000002-0000-4000-8000-000000000001";
    const D1: &str = "00000003-0000-4000-8000-000000000001";

    fn id(text: &str) -> Uuid {
        Uuid::parse_str(text).unwrap_or_default()
    }

    #[test]
    fn a_cards_id_is_a_table_or_a_pipeline_and_its_uuid() {
        assert_eq!(
            read_card_id(&format!("table:{T1}")),
            Some((CardKind::Table, id(T1)))
        );
        assert_eq!(
            read_card_id(&format!("pipeline:{P1}")),
            Some((CardKind::Pipeline, id(P1)))
        );
        for refused in [
            format!("dashboard:{D1}"),
            "table:nope".to_string(),
            T1.to_string(),
        ] {
            assert_eq!(read_card_id(&refused), None, "{refused}");
        }
    }

    #[test]
    fn a_request_is_read_as_it_was_asked_its_own_table_in_the_middle() -> Result<(), String> {
        let request = read_expand_request(&json!({
            "focusNodeId": format!("table:{T1}"),
            "nodeId": format!("table:{T2}"),
            "side": "Upstream",
            "tables": [
                { "dataAssetId": T2, "side": "Upstream", "depth": -1 },
                { "dataAssetId": T2, "side": "Downstream", "depth": 3 },
            ],
            "dataDashboardIds": [D1, D1],
            "withColumns": true,
        }))?;
        assert_eq!(request.side, Side::Upstream);
        assert_eq!(
            request.tables,
            vec![
                DrawnTable {
                    data_asset_id: id(T2),
                    side: Side::Upstream,
                    depth: -1
                },
                DrawnTable {
                    data_asset_id: id(T1),
                    side: Side::Focus,
                    depth: 0
                },
            ]
        );
        assert_eq!(request.data_dashboard_ids, vec![id(D1)]);
        assert!(request.with_columns);
        Ok(())
    }

    #[test]
    fn a_request_is_refused_in_words_to_send_back() {
        let focus = format!("table:{T1}");
        for (body, why) in [
            (json!({}), "Name the card the drawing is about"),
            (
                json!({ "focusNodeId": focus }),
                "Name the card to draw more of",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": format!("pipeline:{P1}") }),
                "A pipeline's card counts",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": focus, "side": "Focus" }),
                "Say which way to draw more",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": focus, "side": "Upstream" }),
                "Name the tables drawn",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": focus, "side": "Upstream",
                        "tables": [{ "dataAssetId": T2, "side": "Focus", "depth": 0 }] }),
                "Only the table the drawing is about",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": format!("table:{T2}"), "side": "Upstream",
                        "tables": [] }),
                "The card to draw more of is not on the drawing",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": format!("table:{T2}"), "side": "Upstream",
                        "tables": [{ "dataAssetId": T2, "side": "Downstream", "depth": 1 }] }),
                "A table upstream has more drawn upstream",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": focus, "side": "Upstream", "tables": [],
                        "dataDashboardIds": ["nope"] }),
                "Name the dashboards drawn by their IDs",
            ),
            (
                json!({ "focusNodeId": focus, "nodeId": focus, "side": "Upstream",
                        "tables": [{ "dataAssetId": T2, "side": "Upstream", "depth": 1.5 }] }),
                "Name the tables drawn",
            ),
        ] {
            let read = read_expand_request(&body);
            assert!(
                read.as_ref().is_err_and(|refused| refused.starts_with(why)),
                "{read:?} for {body}"
            );
        }
        let too_many: Vec<Value> = (0..=MAX_DATA_LINEAGE_DRAWN_TABLES)
            .map(|_| json!({ "dataAssetId": T2, "side": "Upstream", "depth": -1 }))
            .collect();
        assert_eq!(
            read_expand_request(&json!({ "focusNodeId": focus, "nodeId": focus,
                                         "side": "Upstream", "tables": too_many })),
            Err("Name at most 241 drawn tables: no drawing holds more.".to_string())
        );
    }
}
