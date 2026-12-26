//! Which pools a probe's XCP-ng connection may write
//! (`Common/Server/Utils/XcpNg/XcpNgPoolAssignment.ts` at `9d77202ce4e`).

/// One pool that a probe's collection names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedXcpNgPool {
    pub pool_identifier: String,
    pub reported_name: Option<String>,
}

/// Pool ownership decision for a probe connection (`XcpNgPoolAssignmentDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XcpNgPoolAssignmentDecision {
    Create,
    Keep,
    TakeOver,
    LeaveToAgent,
    LeaveToOtherConnection,
}

/// Existing pool ownership fields consulted by [`decide_pool_assignment`].
#[derive(Debug, Clone, Copy)]
pub struct XcpNgPoolReadBy<'a> {
    pub collection_method: Option<&'a str>,
    pub xcp_ng_connection_id: Option<&'a str>,
}

/// Decides whether a probe connection may write a pool's data (`decideXcpNgPoolAssignment`).
pub fn decide_pool_assignment(
    pool: Option<XcpNgPoolReadBy<'_>>,
    connection_id: &str,
) -> XcpNgPoolAssignmentDecision {
    let Some(pool) = pool else {
        return XcpNgPoolAssignmentDecision::Create;
    };
    let conn_id = connection_id.trim().to_ascii_lowercase();
    let pool_conn_id = pool
        .xcp_ng_connection_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let is_probe = pool.collection_method == Some("Probe");

    if is_probe {
        match pool_conn_id {
            None => XcpNgPoolAssignmentDecision::TakeOver,
            Some(existing) if existing == conn_id => XcpNgPoolAssignmentDecision::Keep,
            Some(_) => XcpNgPoolAssignmentDecision::LeaveToOtherConnection,
        }
    } else if pool_conn_id.is_none() {
        XcpNgPoolAssignmentDecision::TakeOver
    } else {
        XcpNgPoolAssignmentDecision::LeaveToAgent
    }
}

/// Returns `true` when the connection keeps and stores data for the pool (`isXcpNgPoolKept`).
pub const fn is_pool_kept(decision: XcpNgPoolAssignmentDecision) -> bool {
    matches!(
        decision,
        XcpNgPoolAssignmentDecision::Create
            | XcpNgPoolAssignmentDecision::Keep
            | XcpNgPoolAssignmentDecision::TakeOver
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_given_back_to_the_agent_or_read_by_another_connection_is_left() {
        let d_create = decide_pool_assignment(None, "conn-1");
        assert_eq!(d_create, XcpNgPoolAssignmentDecision::Create);
        assert!(is_pool_kept(d_create));

        let d_takeover_probe = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Probe"),
                xcp_ng_connection_id: None,
            }),
            "conn-1",
        );
        assert_eq!(d_takeover_probe, XcpNgPoolAssignmentDecision::TakeOver);
        assert!(is_pool_kept(d_takeover_probe));

        let d_keep = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Probe"),
                xcp_ng_connection_id: Some("CONN-1"),
            }),
            "conn-1",
        );
        assert_eq!(d_keep, XcpNgPoolAssignmentDecision::Keep);
        assert!(is_pool_kept(d_keep));

        let d_other = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Probe"),
                xcp_ng_connection_id: Some("conn-2"),
            }),
            "conn-1",
        );
        assert_eq!(d_other, XcpNgPoolAssignmentDecision::LeaveToOtherConnection);
        assert!(!is_pool_kept(d_other));

        let d_takeover_agent = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Agent"),
                xcp_ng_connection_id: None,
            }),
            "conn-1",
        );
        assert_eq!(d_takeover_agent, XcpNgPoolAssignmentDecision::TakeOver);

        let d_agent = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Agent"),
                xcp_ng_connection_id: Some("agent-1"),
            }),
            "conn-1",
        );
        assert_eq!(d_agent, XcpNgPoolAssignmentDecision::LeaveToAgent);
        assert!(!is_pool_kept(d_agent));
    }
}
