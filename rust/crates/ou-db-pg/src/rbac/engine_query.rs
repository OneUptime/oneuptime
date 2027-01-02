//! `RbacEngine` table, billing, edition, query-permission, and record-scope methods.

use super::*;

pub(super) struct SingleTenantQueryCheck<'a> {
    pub(super) table: &'a PgTableDescriptor,
    pub(super) raw_query: &'a Map<String, Value>,
    pub(super) raw_select: Option<&'a Map<String, Value>>,
    pub(super) raw_sort: Option<&'a Map<String, Value>>,
    pub(super) props: &'a InteractionProps,
    pub(super) op: DatabaseRequestType,
    pub(super) update_data: Option<&'a Map<String, Value>>,
}

/// Why a change that names no project, or asks across projects, is refused, and what to do
/// instead (Node's `TenantPermission.getWriteAcrossProjectsMessage`).
fn write_across_projects_refusal(table: &PgTableDescriptor) -> DbError {
    DbError::BadData(format!(
        "Changes to {} are made in one project at a time. Please pass the project ID in the 'tenantid' header.",
        table.plural_name.to_lowercase()
    ))
}

impl RbacEngine {
    /// Creates an `RbacEngine` with default OneUptime billing gates.
    pub fn new() -> Self {
        Self::default()
    }

    /// The engine of an install that bills its projects (`BILLING_ENABLED`), or not.
    pub fn with_billing_enabled(mut self, is_billing_enabled: bool) -> Self {
        self.is_billing_enabled = is_billing_enabled;
        self
    }

    /// Attaches the live Enterprise Edition / license write gate (`EditionPermissions`).
    pub fn with_edition_gate(mut self, gate: Arc<dyn EditionWriteGate>) -> Self {
        self.edition_gate = Some(gate);
        self
    }

    /// Attaches live server-wide product switches (`ServerProducts`, #7479).
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }

    /// Returns the attached [`ServerProducts`] switches, if configured.
    pub fn server_products(&self) -> Option<&ServerProducts> {
        self.server_products.as_ref()
    }

    /// Converts an authorization refusal into `401 NotAuthenticated` for anonymous callers.
    pub(super) fn deny(&self, props: &InteractionProps, message: String) -> DbError {
        if props.is_anonymous() {
            DbError::NotAuthenticated(message)
        } else {
            DbError::NotAuthorized(message)
        }
    }

    /// Returns the accepted table-level permissions for `(table, op)`.
    pub fn table_permissions(
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
    ) -> &'static [&'static str] {
        match op {
            DatabaseRequestType::Create => table.create_permissions(),
            DatabaseRequestType::Read => table.read_permissions(),
            DatabaseRequestType::Update => table.update_permissions(),
            DatabaseRequestType::Delete => table.delete_permissions(),
        }
    }

    /// Checks `EditionPermissions` (`@TableEditionAccessControl` and enterprise-gated columns).
    /// Enforced even for `is_master_admin` (bypassed only by `is_root`, or when billing is
    /// enabled where plan gates apply instead).
    pub fn check_edition_permissions(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        write_data: Option<&Map<String, Value>>,
    ) -> Result<(), DbError> {
        if props.is_root || !op.is_write() || op == DatabaseRequestType::Delete {
            return Ok(());
        }
        // On OneUptime Cloud / billing-enabled deployments, plan gates enforce these
        // features instead (matching Node's `EditionPermission.ts`).
        if self.is_billing_enabled && self.edition_gate.is_some() {
            return Ok(());
        }

        if table.requires_enterprise {
            let is_tighten_only =
                op == DatabaseRequestType::Update
                    && matches!(table.table_name, "ProjectSCIM" | "StatusPageSCIM")
                    && write_data.is_some_and(|data| {
                        data.len() == 1
                            && data.get("bearerToken").and_then(Value::as_str).is_some_and(
                                |token| token.trim().len() >= MIN_ROTATED_SCIM_BEARER_TOKEN_LENGTH,
                            )
                    });
            if !is_tighten_only {
                if let Some(gate) = &self.edition_gate {
                    gate.check_table_write(table.table_name)?;
                } else if !props.is_enterprise_edition {
                    return Err(DbError::PaymentRequired(format!(
                        "{} requires an active OneUptime Enterprise Edition license to {}.",
                        table.singular_name,
                        op.verb()
                    )));
                }
            }
        }

        if let (Some(gate), Some(data)) = (&self.edition_gate, write_data) {
            gate.check_column_writes(table.table_name, data)?;
        }

        Ok(())
    }

    /// Checks `BillingPermission` (unpaid subscription + plan tier gate + downgrade-leftovers rule),
    /// refusing in Node's words.
    pub fn check_billing_permissions(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        update_data: Option<&Map<String, Value>>,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        if props.is_subscription_unpaid && !table.allow_access_if_subscription_is_unpaid {
            return Err(DbError::PaymentRequired(
                SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
            ));
        }
        let Some(gate) = self.billing_gates.get(table.table_name) else {
            return Ok(());
        };
        let Some(required_plan) = gate.required_for(op) else {
            return Ok(());
        };
        let allowed_below_plan = match op {
            DatabaseRequestType::Read => {
                self.billing_gates.is_readable_below_plan(table.table_name)
            }
            DatabaseRequestType::Delete => !self.billing_gates.delete_stays_gated(table.table_name),
            DatabaseRequestType::Update => is_disable_only_update(update_data),
            DatabaseRequestType::Create => false,
        };
        let Some(current_plan) = props.current_plan else {
            // Fail closed when billing is enabled for a tenant write/read reaching a non-Free plan
            // gate without plan metadata (Node's `CallerPlan.assertPlanKnown`, #14072).
            if self.is_billing_enabled
                && props.normalized_tenant_id().is_some()
                && !PlanType::Free.satisfies(required_plan)
                && !allowed_below_plan
            {
                return Err(DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
            }
            // Self-hosted / billing-disabled installations without plan metadata pass through.
            return Ok(());
        };
        if current_plan.satisfies(required_plan) {
            return Ok(());
        }
        // Downgrade leftovers (`PlanGatedTable.ts`): allow reading `readableBelowPlan` tables,
        // deleting unless `deleteStaysGated`, and disable-only updates (`isEnabled = false`).
        if allowed_below_plan {
            return Ok(());
        }
        Err(DbError::PaymentRequired(plan_required_message(
            required_plan,
        )))
    }

    /// Checks `@ColumnBillingAccessControl` on a written column, honoring
    /// `PlanGatedColumnDefault` (writing a column's default value switches a
    /// paid feature off and needs no plan).
    pub fn check_column_billing_permission(
        &self,
        table: &PgTableDescriptor,
        col: &PgColumnDescriptor,
        val: &Value,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        let Some(gate) = self.billing_gates.get_column(table.table_name, col.name) else {
            return Ok(());
        };
        let Some(required_plan) = gate.required_for(op) else {
            return Ok(());
        };
        if matches!(
            op,
            DatabaseRequestType::Create | DatabaseRequestType::Update
        ) && is_plan_gated_column_default(col, val)
        {
            return Ok(());
        }
        let Some(current_plan) = props.current_plan else {
            if self.is_billing_enabled
                && props.normalized_tenant_id().is_some()
                && !PlanType::Free.satisfies(required_plan)
            {
                return Err(DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
            }
            return Ok(());
        };
        if current_plan.satisfies(required_plan) {
            return Ok(());
        }
        Err(DbError::PaymentRequired(plan_required_message(
            required_plan,
        )))
    }

    /// Enforces `DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite`: a read-only
    /// credential can never write, even for a master admin (bypassed only by `is_root`).
    pub(crate) fn assert_credential_can_write(
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if op.is_write() {
            props.assert_credential_can_write()?;
        }
        Ok(())
    }

    /// Checks `PublicPermission` (anonymous login gate & read-only credential write block).
    pub fn check_public_and_credential_rules(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        Self::assert_credential_can_write(props, op)?;
        if props.is_root || props.is_master_admin {
            return Ok(());
        }
        // Node's condition (PublicPermission.isRefusedAsNotSignedIn): no
        // person (no userId), and no project principal without one either:
        // an API key or a workflow step is signed in though not as a person,
        // and its permission rows decide the rest.
        let is_project_principal_without_person =
            matches!(props.user_type, UserType::Api | UserType::Workflow);
        if props.user_id.is_none() && !is_project_principal_without_person {
            let table_perms = Self::table_permissions(table, op);
            if !table_perms.contains(&"Public") {
                // Node's words (PublicPermission.checkIfUserIsLoggedIn), which
                // name an API key as well as a session.
                return Err(DbError::NotAuthenticated(format!(
                    "Authenticated user or a valid API key is needed to {} record of {}.",
                    op.verb(),
                    table.singular_name
                )));
            }
        }
        Ok(())
    }

    /// Builds `HeldPermissions` for `props` in `tenant_id` (combining global + tenant rows).
    pub fn held_permissions_for(
        props: &InteractionProps,
        tenant_id: Option<&str>,
    ) -> HeldPermissions {
        let mut globals = props
            .user_global_access_permission
            .as_ref()
            .map(|g| g.global_permissions.clone())
            .unwrap_or_default();

        if props.is_anonymous() {
            globals.push("Public".to_string());
        } else {
            // Authenticated users always hold CurrentUser / Public / User baseline markers when applicable
            if !globals.iter().any(|g| g == "Public") {
                globals.push("Public".to_string());
            }
            if props.user_id.is_some() && !globals.iter().any(|g| g == "CurrentUser") {
                globals.push("CurrentUser".to_string());
            }
        }

        let rows: Vec<UserPermission> = tenant_id
            .and_then(|tid| props.tenant_access(tid))
            .map(|t| t.permissions.clone())
            .unwrap_or_default();

        HeldPermissions::of_rows(rows, &globals)
    }

    /// Checks table-level Allow permission (`TablePermission.checkTableLevelPermissions`).
    pub(super) fn check_table_allow_permission(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let accepted = Self::table_permissions(table, op);
        let wildcard = operational_wildcard_for(table, op);
        if !held.is_granted_any(accepted, wildcard) {
            return Err(self.deny(
                props,
                missing_table_permission_refusal(table, op, accepted, None),
            ));
        }
        Ok(())
    }

    /// Checks table-level unlabelled Block permissions (`TablePermission.checkTableLevelBlockPermissions`).
    pub(super) fn check_table_block_permission(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        let accepted = Self::table_permissions(table, op);
        if let Some(clause) = held.block_clause(accepted) {
            let (verb, record) = (op.verb(), table.singular_name);
            return Err(self.deny(
                props,
                format!("You are not authorized to {verb} {record} because {clause}."),
            ));
        }
        Ok(())
    }

    /// Checks Read-for-Write on Update and Delete (`TablePermission.checkTableLevelReadForWrite`).
    pub(super) fn check_table_read_for_write(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        if !matches!(
            op,
            DatabaseRequestType::Update | DatabaseRequestType::Delete
        ) {
            return Ok(());
        }
        let read_accepted = table.read_permissions();
        let read_wc = operational_wildcard_for(table, DatabaseRequestType::Read);
        if let Some(clause) = held.block_clause(read_accepted) {
            let (verb, record) = (op.verb(), table.singular_name);
            return Err(self.deny(
                props,
                format!("You are not authorized to {verb} {record} because you may not read it: {clause}."),
            ));
        }
        if !held.is_granted_any(read_accepted, read_wc) {
            return Err(self.deny(
                props,
                missing_table_permission_refusal(
                    table,
                    op,
                    read_accepted,
                    Some("changing or deleting a record needs permission to read it too"),
                ),
            ));
        }
        Ok(())
    }

    /// Checks table-level Allow/Block permissions, including operational wildcard and Read-for-Write,
    /// refusing in Node's exact `PermissionRefusalUtil` sentences (#13941, #14173).
    pub fn check_table_permission(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<(), DbError> {
        if op == DatabaseRequestType::Create {
            self.check_table_block_permission(table, props, op, held)?;
            return self.check_table_allow_permission(table, props, op, held);
        }
        self.check_table_allow_permission(table, props, op, held)?;
        self.check_table_block_permission(table, props, op, held)?;
        self.check_table_read_for_write(table, props, op, held)
    }

    /// Evaluates full Read / Update / Delete permissions, tenant pinning, multi-tenant fan-out,
    /// label/owned record scope, `@CanAccessIfCanReadOn` parent inheritance, query/select/sort checks,
    /// and per-record column withholding.
    #[allow(clippy::too_many_arguments)]
    pub fn check_query_permissions(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
        op: DatabaseRequestType,
        update_data: Option<&Map<String, Value>>,
    ) -> Result<RbacQueryResult, DbError> {
        // Read-only credential gate applies ahead of every other check, including master admin
        // (bypassed only by internal root).
        Self::assert_credential_can_write(props, op)?;

        // Edition gate applies to master admin too (bypassed only by root).
        self.check_edition_permissions(table, props, op, update_data)?;

        // Root & Master Admin bypass RBAC, keeping to the project the request names, whatever
        // project the query names (Node's PermissionUtil.addTenantScopeToQueryAsRoot).
        // For a multi-tenant request by a master admin (not internal root), scope strictly to
        // the caller's own member projects (`user_global_access_permission.project_ids`) — or
        // their own user column on `@AllowUserQueryWithoutTenant` tables like `TeamMember` for
        // pending project invitations — so cross-project Dashboard reads (bell, Active Incidents,
        // project picker) never leak records from projects the master admin does not belong to
        // (#14496). Admin Dashboard requests omit `is-multi-tenant-query` and remain instance-wide.
        if props.is_root || props.is_master_admin {
            if props.is_master_admin && !props.is_root {
                self.check_privileged_read_guards(table, raw_query, raw_select, raw_sort, props)?;
            }
            if props.is_master_admin && !props.is_root && props.is_multi_tenant_request {
                if table.allow_user_query_without_tenant {
                    if let (Some(user_col), Some(uid)) = (
                        current_user_column(table.table_name),
                        props.user_id.as_deref(),
                    ) {
                        let mut q = raw_query.clone();
                        q.insert(user_col.to_string(), Value::String(uid.to_string()));
                        return Ok(RbacQueryResult {
                            branches: vec![ScopedQueryBranch {
                                query: q,
                                scope_predicates: Vec::new(),
                            }],
                            withholding: ColumnWithholdingPlan::default(),
                        });
                    }
                }
                if let Some(tc) = table.tenant_column {
                    let mut q = raw_query.clone();
                    let kept = match q.remove(tc) {
                        Some(filter) => Some(projects_the_filter_keeps(table, &filter)?),
                        None => None,
                    };
                    let mut member_projects = master_admin_member_project_ids(table, props);
                    if let Some(ref kept) = kept {
                        member_projects.retain(|pid| kept.keeps(pid));
                    }
                    if member_projects.is_empty() {
                        return Ok(RbacQueryResult::of_none(q));
                    }
                    check_asked_of_projects(member_projects.len(), &q, [raw_select, raw_sort])?;
                    let branches = member_projects
                        .into_iter()
                        .map(|pid| {
                            let mut branch_q = q.clone();
                            branch_q.insert(tc.to_string(), Value::String(pid));
                            ScopedQueryBranch {
                                query: branch_q,
                                scope_predicates: Vec::new(),
                            }
                        })
                        .collect();
                    return Ok(RbacQueryResult {
                        branches,
                        withholding: ColumnWithholdingPlan::default(),
                    });
                }
            }
            let mut q = raw_query.clone();
            let named = props
                .normalized_tenant_id()
                .filter(|_| !props.is_multi_tenant_request);
            if let Some(tid) = named {
                if !hold_to_project(table, &mut q, tid)? {
                    return Ok(RbacQueryResult::of_none(q));
                }
            }
            // A run of OneUptime's own whose writing everyone who may see its subject reads - a
            // security case's triage - reads only what every one of them may read
            // (Node's BasePermission, #9576).
            let for_audience = match props.audience() {
                Some(audience) if op == DatabaseRequestType::Read => audience.conditions(table),
                _ => Vec::new(),
            };
            return Ok(RbacQueryResult {
                branches: vec![ScopedQueryBranch {
                    query: q,
                    scope_predicates: for_audience,
                }],
                withholding: ColumnWithholdingPlan::default(),
            });
        }

        // 1. Public & read-only credential gate
        self.check_public_and_credential_rules(table, props, op)?;

        // Who is in no project and asks for their projects has none, which is no refusal. Whoever
        // names a project is held to it below, in none or not.
        if table.table_name == "Project"
            && op == DatabaseRequestType::Read
            && props.normalized_tenant_id().is_none()
            && is_in_no_project(props)
        {
            return Ok(RbacQueryResult::of_none(raw_query.clone()));
        }

        // 2. A request across projects of what belongs to the person rather than to a project
        // (`@AllowUserQueryWithoutTenant`: their memberships, an invitation to accept or decline
        // among them) reads and changes what is theirs, whatever a project's grants let them read
        // there. It asks no project, as in Node's `TenantPermission.addTenantScopeToQuery`: the
        // caller holds their global permissions alone, which pin the query to `props.user_id`.
        // Any other write across projects is refused.
        if props.is_multi_tenant_request {
            if table.is_multi_tenant_query_allowed
                && table.allow_user_query_without_tenant
                && props.user_id.is_some()
                && current_user_column(table.table_name).is_some()
            {
                let mut tenantless = props.clone();
                tenantless.is_multi_tenant_request = false;
                tenantless.tenant_id = None;
                return self.check_single_tenant_query(SingleTenantQueryCheck {
                    table,
                    raw_query,
                    raw_select,
                    raw_sort,
                    props: &tenantless,
                    op,
                    update_data,
                });
            }
            if op.is_write() {
                return Err(write_across_projects_refusal(table));
            }
        }

        // 3. A read across the caller's projects: one that asks for it, and a person's of what is
        // theirs in each of them, which names no project.
        let is_across_projects = props.is_multi_tenant_request
            || (op == DatabaseRequestType::Read && Self::reads_as_oneself(table, props));
        if is_across_projects {
            return self.check_read_across_projects(table, raw_query, raw_select, raw_sort, props);
        }

        // 4. Single-tenant / tenantless check
        self.check_single_tenant_query(SingleTenantQueryCheck {
            table,
            raw_query,
            raw_select,
            raw_sort,
            props,
            op,
            update_data,
        })
    }

    pub(super) fn check_read_across_projects(
        &self,
        table: &PgTableDescriptor,
        raw_query: &Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        props: &InteractionProps,
    ) -> Result<RbacQueryResult, DbError> {
        if props.is_multi_tenant_request && !table.is_multi_tenant_query_allowed {
            return Err(DbError::BadData(format!(
                "Multi-tenant queries are not allowed on {}.",
                table.singular_name
            )));
        }

        // The read's own filter on the tenant column chooses among the caller's projects, and is
        // then left to each project's query, which names its project in that column (Node's
        // `TenantPermission.getProjectsTheFilterKeeps`).
        let mut query = raw_query.clone();
        let kept = match table.tenant_column.and_then(|tc| query.remove(tc)) {
            Some(filter) => Some(projects_the_filter_keeps(table, &filter)?),
            None => None,
        };
        // Whatever roles they have in a project: an owner asks for their own here too. Each
        // project's query below names its project, and no longer says that this one named none.
        if !props.is_multi_tenant_request
            && Self::reads_as_oneself(table, props)
            && current_user_column(table.table_name).is_some()
        {
            Self::keep_to_current_user(table, props, DatabaseRequestType::Read, &mut query)?;
        }

        let mut projects = projects_read_across(props);
        if let Some(kept) = kept {
            projects.retain(|tid| kept.keeps(tid));
        }
        check_asked_of_projects(projects.len(), &query, [raw_select, raw_sort])?;
        // A filter that cannot be asked at all is refused once, before the check of each project
        // goes through it.
        let asked = ScopedQueryBranch {
            query,
            scope_predicates: Vec::new(),
        };
        let asks = std::slice::from_ref(&asked);
        compile_branches_where(table, "t0", asks, props, false, &mut ParamBinder::new())?;
        let mut branches = Vec::new();
        let mut withholding = Vec::new();
        let mut last_refusal = None;
        let mut pinned = props.clone();
        for tid in projects {
            // Skip projects awaiting SSO sign-in or missing resolved tenant standing (blocked
            // or unverified projects fail closed), except on the Project table itself so UI can
            // display the SSO prompt / project picker.
            let is_allowed_tenant = props
                .tenant_access(tid)
                .is_some_and(|access| !access.is_sso_sign_in_awaited);
            if !is_allowed_tenant && table.table_name != "Project" {
                continue;
            }
            if self.is_held_to_a_plan(table, DatabaseRequestType::Read)
                && !props
                    .project_plans
                    .contains_key(&tid.trim().to_ascii_lowercase())
            {
                last_refusal = Some(DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
                continue;
            }
            pinned.pin_to_tenant(tid, props);
            match self.check_single_tenant_query(SingleTenantQueryCheck {
                table,
                raw_query: &asked.query,
                raw_select,
                raw_sort,
                props: &pinned,
                op: DatabaseRequestType::Read,
                update_data: None,
            }) {
                Ok(res) => {
                    branches.extend(res.branches);
                    withholding.push(res.withholding);
                }
                // A project whose grants refuse the read is left out, as one the caller may not
                // reach is.
                Err(refusal) => last_refusal = Some(refusal),
            }
        }

        // No project lets the read through: refused with the last project's reason, as Node's
        // `TenantPermission.addTenantScopeToQuery` refuses it, never answered with nothing.
        if branches.is_empty() {
            return Err(DbError::NotAuthorized(match last_refusal {
                Some(refusal) => refusal.to_string(),
                None => format!("Does not have permission to read {}", table.singular_name),
            }));
        }

        Ok(RbacQueryResult {
            branches,
            withholding: ColumnWithholdingPlan::of_all(withholding),
        })
    }

    pub(super) fn check_single_tenant_query(
        &self,
        check: SingleTenantQueryCheck<'_>,
    ) -> Result<RbacQueryResult, DbError> {
        let SingleTenantQueryCheck {
            table,
            raw_query,
            raw_select,
            raw_sort,
            props,
            op,
            update_data,
        } = check;
        let mut query = raw_query.clone();
        let mut scope_predicates = Vec::new();
        let tenant_id = props.normalized_tenant_id();

        // Billing checks (unpaid + plan gate)
        self.check_billing_permissions(table, props, op, update_data)?;

        // The request's project is what a read or a write reaches. A query that keeps none goes
        // through every check below all the same, so who may not ask is still refused (#16131).
        let mut keeps_no_project = false;
        if table.tenant_column.is_some() {
            if let Some(ref tid) = tenant_id {
                let tid = validate_uuid(tid)?.to_string();
                keeps_no_project = !hold_to_project(table, &mut query, tid)?;
            } else if !table.allow_user_query_without_tenant
                && !Self::table_permissions(table, op).contains(&"Public")
            {
                if op.is_write() {
                    return Err(write_across_projects_refusal(table));
                }
                return Err(self.deny(
                    props,
                    format!(
                        "A tenant/project ID is required to {} {}.",
                        op.verb(),
                        table.singular_name
                    ),
                ));
            }
        }

        let held = Self::held_permissions_for(props, tenant_id.as_deref());

        // 1. The table: a permission for `op`.
        self.check_table_allow_permission(table, props, op, &held)?;

        // 2. UserPermission self-scope (CurrentUser). It comes before the read that a change
        //    needs: an API key is told that only a person can, which no permission changes.
        self.apply_current_user_scope(table, props, op, &held, &mut query)?;

        // 3. The table again: no block of a permission, and for a change or a delete a read of
        //    the records too. It comes before the columns of the query: whoever a block keeps
        //    from the records may not read their `projectId` either, and a refusal of that
        //    column would not say which team's block it is.
        self.check_table_block_permission(table, props, op, &held)?;
        self.check_table_read_for_write(table, props, op, &held)?;

        let is_read_pinned_to_caller = is_held_to_caller(table, &query, props);

        // 4. QueryPermission (a person's contact details only in their own rows; every queried
        //    column/relation, including tenant `projectId`, must be readable and unblocked)
        self.check_query_columns_permission_inner(
            table,
            &query,
            props,
            &held,
            is_read_pinned_to_caller,
            false,
        )?;

        // Record Scope: Labelled Blocks + (Label Grants OR Owned Grants) + @CanAccessIfCanReadOn parent scope
        let record_preds = self.build_record_scope_predicates(table, props, op, &held)?;
        scope_predicates.extend(record_preds);
        // A filter on a column the caller reads on fewer of the records reaches only those.
        for pred in kept_columns::query_narrowing(table, &query, props, &held, op) {
            if !scope_predicates.contains(&pred) {
                scope_predicates.push(pred);
            }
        }
        // A write needs a read (Node's `ReadPermission.getNarrowingOperations`): an update's or a
        // delete's records are narrowed by the read's grants and blocks as well as by its own.
        if matches!(
            op,
            DatabaseRequestType::Update | DatabaseRequestType::Delete
        ) {
            let read = DatabaseRequestType::Read;
            for pred in self.build_record_scope_predicates(table, props, read, &held)? {
                if !scope_predicates.contains(&pred) {
                    scope_predicates.push(pred);
                }
            }
        }

        // SelectPermission & per-record column withholding
        let withholding = match raw_select {
            Some(select) => self.check_select_permission_inner(
                table,
                select,
                props,
                &held,
                is_read_pinned_to_caller,
            )?,
            None => ColumnWithholdingPlan::default(),
        };

        // SortValidator, and no order by a column the caller reads on fewer of the records than
        // the read reaches (Node's `checkSortOnColumnsKeptToOwners` and
        // `checkSortOnColumnsKeptToLabels`).
        if let Some(sort) = raw_sort {
            self.check_sort_permission_inner(table, sort, props, &held, is_read_pinned_to_caller)?;
            if op == DatabaseRequestType::Read {
                if let Some(refusal) = kept_columns::sort_refusal(table, sort, props, &held) {
                    return Err(self.deny(props, refusal));
                }
            }
        }

        if keeps_no_project {
            scope_predicates = vec![ScopePredicate::False];
        }

        Ok(RbacQueryResult {
            branches: vec![ScopedQueryBranch {
                query,
                scope_predicates,
            }],
            withholding,
        })
    }

    /// Whether a read of `table` that names no project is a person's, of a kind everybody reads
    /// as themselves: their notification methods and rules, their on-call log. It reads what is
    /// theirs in each of their projects (Node's `TenantPermission.addTenantScopeToQuery`).
    pub fn reads_as_oneself(table: &PgTableDescriptor, props: &InteractionProps) -> bool {
        table.tenant_column.is_some()
            && !table.allow_user_query_without_tenant
            && props.user_id.is_some()
            && props.normalized_tenant_id().is_none()
            && table.read_permissions().contains(&"CurrentUser")
    }

    /// Whether a project's billing state decides who may do `op` on `table`: billing is on, and
    /// either an unpaid subscription locks the table or the table names a plan for `op` that not
    /// every project is on (Node's `PlanGates.isPlanAtStake`).
    pub fn is_held_to_a_plan(&self, table: &PgTableDescriptor, op: DatabaseRequestType) -> bool {
        self.is_billing_enabled
            && (!table.allow_access_if_subscription_is_unpaid
                || self
                    .billing_gates
                    .get(table.table_name)
                    .and_then(|gate| gate.required_for(op))
                    .is_some_and(|required| !PlanType::Free.satisfies(required)))
    }

    /// Node's `TenantPermission.isAccessGrantedOnlyByCurrentUser`: `CurrentUser` is what lets
    /// the caller through `op` on `table`, and every other permission they hold for it is
    /// auto-granted too.
    pub(super) fn is_granted_only_as_current_user(
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> bool {
        let accepted = Self::table_permissions(table, op);
        let roles: Vec<&str> = accepted
            .iter()
            .copied()
            .filter(|p| !AUTO_GRANTED_TENANT_PERMISSIONS.contains(p))
            .collect();
        accepted.contains(&"CurrentUser")
            && held.allowed.contains("CurrentUser")
            && !held.is_granted_any(&roles, None)
    }

    /// The column a caller let through only as themselves is kept to, and the user they are;
    /// refused as Node refuses a model that names no such column or a caller who is no user.
    pub(super) fn current_user_scope(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(&'static str, Uuid), DbError> {
        let Some(column) = current_user_column(table.table_name) else {
            return Err(DbError::NotAuthorized(format!(
                "Current user scope is not configured for {}.",
                table.singular_name
            )));
        };
        let Some(user_id) = props.user_id.as_deref() else {
            return Err(DbError::NotAuthorized(format!(
                "A user session is required to {} {}.",
                op.verb(),
                table.singular_name
            )));
        };
        Ok((column, validate_uuid(user_id)?))
    }

    /// Node's `TenantPermission.addTenantScopeToQuery` and `addCurrentUserReadScopeToQuery`: a
    /// caller let through `op` only as themselves, or (for an update or a delete) who reads the
    /// table only as themselves, reaches only their own rows. A query that names another user,
    /// or names its user in any other way, is refused rather than quietly rewritten.
    pub(super) fn apply_current_user_scope(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
        query: &mut Map<String, Value>,
    ) -> Result<(), DbError> {
        let writes_what_it_reads =
            matches!(
                op,
                DatabaseRequestType::Update | DatabaseRequestType::Delete
            ) && Self::is_granted_only_as_current_user(table, DatabaseRequestType::Read, held);
        if !writes_what_it_reads && !Self::is_granted_only_as_current_user(table, op, held) {
            return Ok(());
        }
        Self::keep_to_current_user(table, props, op, query)
    }

    /// Keeps `query` to the caller's own rows; refused where it names another user.
    fn keep_to_current_user(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        query: &mut Map<String, Value>,
    ) -> Result<(), DbError> {
        let (column, user_id) = Self::current_user_scope(table, props, op)?;
        if query
            .get(column)
            .is_some_and(|named| extract_uuid(named).ok() != Some(user_id))
        {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permission to access another user's {}.",
                table.singular_name
            )));
        }
        query.insert(column.to_string(), Value::String(user_id.to_string()));
        Ok(())
    }

    /// Node's `BasePermission.isHeldToParentRead`: whether the caller is held to the read of
    /// `parent`, the record `table`'s rows are read through (a note's incident), for `op`. Rows
    /// read through a parent are reached only by a caller who may read some of the parent's
    /// records: a permission on the rows alone reaches none of them, and a block with no labels
    /// on one of the parent's read permissions refuses as reading the parent's table would. On a
    /// model whose parent read is optional (`isParentReadOptional`), a caller who holds none of
    /// the parent's read permissions reads the rows by their own rule: not held (false). Root
    /// and master admin callers are left out by the callers, as Node's leave them out. The words
    /// name permissions as this crate's other refusals do: Node's permission titles are not
    /// ported.
    pub fn is_held_to_parent_read(
        &self,
        table: &PgTableDescriptor,
        parent: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<bool, DbError> {
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        self.check_parent_read(table, parent, props, op, &held)
    }

    /// `is_held_to_parent_read`, of what the caller holds.
    pub(super) fn check_parent_read(
        &self,
        table: &PgTableDescriptor,
        parent: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<bool, DbError> {
        let parent_read = parent.read_permissions();
        if let Some(clause) = held.block_clause(parent_read) {
            return Err(self.deny(
                props,
                format!(
                    "You are not authorized to {} {}. It is read through its {}, and {clause}.",
                    op.verb(),
                    table.singular_name,
                    parent.singular_name
                ),
            ));
        }
        let wildcard = operational_wildcard_for(parent, DatabaseRequestType::Read);
        if held.is_granted_any(parent_read, wildcard) {
            return Ok(true);
        }
        if is_parent_read_optional(table.table_name) {
            return Ok(false);
        }
        let titles: Vec<&str> = parent_read
            .iter()
            .filter_map(|perm| permission_title(perm))
            .collect();
        Err(self.deny(
            props,
            format!(
                "You do not have permissions to {} {}. It is read through its {}, and you need one of these permissions to read {}: {}",
                op.verb(),
                table.singular_name,
                parent.singular_name,
                parent.plural_name,
                titles.join(", ")
            ),
        ))
    }

    /// Builds RBAC record-level `ScopePredicate`s:
    /// - Labelled Blocks (always ANDed)
    /// - Label Grants OR Owned Grants (strictly using grant-row `team_id`s!): an Owned grant
    ///   reaches the records the caller or the grant rows' teams own, of the kind itself or of the
    ///   parent a model takes its owners from, where the Owned scope narrows the operation on the
    ///   model's records (Node's `OwnedScopePermission.narrowsRecords`), and every record where it
    ///   does not
    /// - `@CanAccessIfCanReadOn` parent inheritance
    pub fn build_record_scope_predicates(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Result<Vec<ScopePredicate>, DbError> {
        let mut predicates = Self::own_record_scope_predicates(table, props, op, held);

        // 3. @CanAccessIfCanReadOn parent inheritance (every parent a rule names is a table).
        let parent = parent_access_rule(table).and_then(|rule| {
            find_table(&rule.parent_table).map(|parent_table| (rule, parent_table))
        });
        if let Some((parent_rule, parent_table)) = parent {
            self.check_parent_read(table, parent_table, props, op, held)?;
            let read = DatabaseRequestType::Read;
            // The rows on the record of another kind, which they are read through instead.
            let other = other_parent_rule(table)
                .and_then(|rule| find_table(&rule.parent_table).map(|kind| (rule, kind)));
            let or_on_other = |on_parent, narrowed: &dyn Fn(&PgTableDescriptor) -> _| match &other {
                Some((rule, kind)) => {
                    let of_other = reads_some_of(kind, held).then(|| narrowed(kind));
                    on_either_parent(rule, on_parent, of_other)
                }
                None => on_parent,
            };
            let parent_preds =
                self.build_record_scope_predicates(parent_table, props, read, held)?;
            let on_parent = or_on_other(
                parent_condition(table, &parent_rule, parent_preds),
                &|kind| Self::own_record_scope_predicates(kind, props, read, held),
            );
            // A permission that reads both narrows a row that follows its parent the same way.
            predicates.extend(on_parent.filter(|condition| !predicates.contains(condition)));
            // Node's `BasePermission.addParentAccessToQuery`: an update also keeps to the parents
            // the caller may update - their update grants on the parent's table limited to
            // labels or to owned records, and their blocks with labels on updating it.
            if op == DatabaseRequestType::Update {
                let update_preds = Self::own_record_scope_predicates(parent_table, props, op, held);
                let on_parent = or_on_other(
                    parent_condition(table, &parent_rule, update_preds),
                    &|kind| Self::own_record_scope_predicates(kind, props, op, held),
                );
                predicates.extend(on_parent.filter(|condition| !predicates.contains(condition)));
            }
        }

        // A list of parents (an announcement's status pages): the rows on one the caller reads,
        // and on none their block on reading the parents takes away (Node's `ReadPermission
        // .addParentBlockedLabelsToQuery`, and the read of the relation) - and on an update, on
        // one the caller may update, and on none their block on updating them takes away.
        let list = parent_list_rule(table).and_then(|rule| {
            find_table(&rule.parent_table).map(|parent_table| (rule, parent_table))
        });
        if let Some((list, parent_table)) = list {
            self.check_parent_read(table, parent_table, props, op, held)?;
            let read = DatabaseRequestType::Read;
            let read_preds = self.build_record_scope_predicates(parent_table, props, read, held)?;
            predicates.extend(list_conditions(&list, read_preds));
            if op == DatabaseRequestType::Update {
                let update_preds = Self::own_record_scope_predicates(parent_table, props, op, held);
                predicates.extend(list_conditions(&list, update_preds));
            }
        }

        Ok(predicates)
    }

    /// Node's record scope of `op` on `table`'s own records (`BasePermission.addRecordScopeToQuery`
    /// before its parent's access): blocks with labels, and the grants limited to labels or to
    /// owned records - leaving out the record a model is read through, which
    /// [`Self::build_record_scope_predicates`] adds.
    pub(crate) fn own_record_scope_predicates(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
    ) -> Vec<ScopePredicate> {
        let accepted = Self::table_permissions(table, op);
        let wildcard = operational_wildcard_for(table, op);
        Self::record_scope_predicates_by(table, props, op, held, (accepted, wildcard))
    }

    /// What the caller's grants of `permissions` reach of `table`'s records, for an action that
    /// asks for permissions of its own rather than for the table's: nothing to narrow by when they
    /// reach the whole project, no record when the caller holds none of them, and else the records
    /// an update by such a grant would write.
    pub fn reach_of_grants(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        permissions: &[&str],
    ) -> Vec<ScopePredicate> {
        Self::records_grants_reach(table, props, DatabaseRequestType::Update, permissions)
    }

    /// [`Self::reach_of_grants`], for an action that only picks one of `table`'s records: those a
    /// read by such a grant would find. One scoped to Owned finds every record of a kind that
    /// others are set up with, such as a probe.
    pub fn choice_of_grants(
        &self,
        table: &PgTableDescriptor,
        props: &InteractionProps,
        permissions: &[&str],
    ) -> Vec<ScopePredicate> {
        Self::records_grants_reach(table, props, DatabaseRequestType::Read, permissions)
    }

    fn records_grants_reach(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        permissions: &[&str],
    ) -> Vec<ScopePredicate> {
        if props.is_root || props.is_master_admin {
            return Vec::new();
        }
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        if held.matching_allow_rows(permissions, None).is_empty() {
            return vec![ScopePredicate::False];
        }
        Self::record_scope_predicates_by(table, props, op, &held, (permissions, None))
    }

    /// [`Self::own_record_scope_predicates`], by the grants and blocks of `accepted` and of
    /// `wildcard`: the table's own, or those of a column held to a read of its own.
    pub(crate) fn record_scope_predicates_by(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
        by: (&[&str], Option<&str>),
    ) -> Vec<ScopePredicate> {
        let mut predicates = Self::blocked_label_predicates(table, held, by);
        predicates.extend(Self::grant_predicates(table, props, op, held, by));
        predicates
    }

    /// What blocks with labels leave, whatever the grants reach: the records carrying none of the
    /// blocked labels - a model's own labels, or, for a model without labels, those of the records
    /// its rows belong to or name (Node's `ReadPermission.addLabelBlockToQuery`).
    pub(super) fn blocked_label_predicates(
        table: &PgTableDescriptor,
        held: &HeldPermissions,
        (accepted, wildcard): (&[&str], Option<&str>),
    ) -> Vec<ScopePredicate> {
        let blocked_ids = held.matching_labelled_block_ids(accepted, wildcard);
        if blocked_ids.is_empty() {
            return Vec::new();
        }
        match label_join_of(table) {
            Some((join_table, source_fk, target_fk)) => vec![ScopePredicate::NotHasAnyLabel {
                join_table,
                source_fk,
                target_fk,
                label_ids: blocked_ids,
            }],
            None => blocked_labels_condition_for_unlabelled(table, &blocked_ids),
        }
    }

    /// Node's `CreatePermission.reachesRecordsOfNoParent`: whether the caller reaches, of the rows
    /// read through `table`'s records, those that name none - their read of the records is
    /// limited neither to labels nor to the ones they or their teams own. Blocks with labels take
    /// away only the records carrying them.
    pub(crate) fn reads_records_of_no_parent(
        table: &PgTableDescriptor,
        props: &InteractionProps,
    ) -> bool {
        let held = Self::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        let read = DatabaseRequestType::Read;
        let by = (
            Self::table_permissions(table, read),
            operational_wildcard_for(table, read),
        );
        Self::grant_predicates(table, props, read, &held, by).is_empty()
    }

    /// What the grants of `op` among `accepted` and `wildcard` reach, when none reaches the whole
    /// project: the records carrying one of the labels some are limited to, and the records the
    /// caller or the teams of those scoped to Owned own.
    pub(super) fn grant_predicates(
        table: &PgTableDescriptor,
        props: &InteractionProps,
        op: DatabaseRequestType,
        held: &HeldPermissions,
        (accepted, wildcard): (&[&str], Option<&str>),
    ) -> Vec<ScopePredicate> {
        let mut predicates = Vec::new();
        predicates.extend(metric_catalogue_scope(table, props, op, held));

        // If table has an access_control_column (e.g. "labels"), resolve its join table
        let label_join = label_join_of(table);

        // Check if any matching allow row is project-wide (or global CurrentUser/Public)
        let matching_rows = held.matching_allow_rows(accepted, wildcard);
        let has_global_allow = accepted.iter().any(|&p| {
            matches!(p, "Public" | "CurrentUser") && held.allowed_project_wide.contains(p)
        });
        // A grant scoped to Owned reaches every record of an operation the scope narrows nothing
        // of: a model without owners, or a read of one other records are set up with.
        let owned_reaches_everything =
            !narrows_records(table, op) && matching_rows.iter().any(|r| r.is_owned_scoped());
        let has_project_wide = has_global_allow
            || owned_reaches_everything
            || matching_rows.iter().any(|r| r.is_project_wide());

        if !has_project_wide && !matching_rows.is_empty() {
            let mut positive_branches = Vec::new();
            let mut label_reaches_everything = false;

            // 2a. Label grants: on the record's own labels, or - on a model without labels -
            // Node's `ReadPermission.getGrantedLabelsCondition`: narrow by parent/labelled FKs,
            // or reach the whole table when the table has nothing to do with labels (#14487).
            let granted_labels: BTreeSet<Uuid> = matching_rows
                .iter()
                .filter(|row| row.is_limited_to_labels())
                .flat_map(|row| &row.label_ids)
                .filter_map(|lid| Uuid::parse_str(lid.trim()).ok())
                .collect();
            if !granted_labels.is_empty() {
                let label_ids: Vec<Uuid> = granted_labels.into_iter().collect();
                match &label_join {
                    Some((jt, src, dst)) => positive_branches.push(ScopePredicate::HasAnyLabel {
                        join_table: jt.clone(),
                        source_fk: src.clone(),
                        target_fk: dst.clone(),
                        label_ids,
                    }),
                    None => match granted_labels_condition_for_unlabelled(table, &label_ids) {
                        Some(pred) => positive_branches.push(pred),
                        None => label_reaches_everything = true,
                    },
                }
            }

            if !label_reaches_everything {
                // 2b. Owned grants — STRICTLY using team_ids from the Owned grant rows themselves!
                let owned_rows: Vec<&&UserPermission> = matching_rows
                    .iter()
                    .filter(|r| r.is_owned_scoped())
                    .collect();
                if !owned_rows.is_empty() {
                    let user_uuid = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s.trim()).ok());
                    let mut grant_team_ids = BTreeSet::new();
                    for row in owned_rows {
                        if let Some(tid) = row.team_id.as_deref() {
                            if let Ok(uuid) = Uuid::parse_str(tid.trim()) {
                                grant_team_ids.insert(uuid);
                            }
                        }
                    }
                    positive_branches.push(owned_records_condition(
                        table,
                        props,
                        op,
                        user_uuid,
                        grant_team_ids.into_iter().collect(),
                    ));
                }

                match positive_branches.len() {
                    0 => {
                        // Labelled table with only invalid/empty label UUIDs: reaches no record.
                        predicates.push(ScopePredicate::False);
                    }
                    1 => predicates.extend(positive_branches),
                    _ => {
                        predicates.push(ScopePredicate::Or(positive_branches));
                    }
                }
            }
        }

        predicates
    }
}
