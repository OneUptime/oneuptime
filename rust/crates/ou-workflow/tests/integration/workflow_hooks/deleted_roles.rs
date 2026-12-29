//! What the workflows that run as a custom role run as once the role is deleted (Node's
//! `WorkflowsOfDeletedRoles`): the delete is refused to whoever may not edit every one of them, or
//! may not give them the other role, and changes each as whoever deletes the role.

use ou_db_pg::{AuditEmitter, RecordingAuditEmitter};

use super::*;

/// A role two workflows run as, another role a third one runs as, and an audit log that
/// remembers what it is told.
struct Roles {
    harness: Harness,
    audit_log: Arc<RecordingAuditEmitter>,
    /// The role that is deleted. Nobody here but an owner has the permission it gives.
    responders: String,
    /// Another role: who may edit workflows could give it a team.
    editors: String,
    label: String,
    /// "Nightly Release": runs as the role that is deleted, and has the label.
    nightly: String,
    /// "Weekly Report": runs as the role that is deleted, and has no label.
    weekly: String,
    /// "Welcome": runs as the other role.
    welcome: String,
}

impl Roles {
    async fn start() -> Fallible<Option<Self>> {
        let Some(mut harness) = start().await? else {
            return Ok(None);
        };
        let pool = harness.pool.clone();
        let responders = seed_role(&pool, "Responders", &[("DeleteWorkflow", "All", &[])]).await?;
        let editors = seed_role(&pool, "Editors", &[("EditWorkflow", "All", &[])]).await?;
        let mut workflows = Vec::new();
        for (name, role) in [
            ("Nightly Release", &responders),
            ("Weekly Report", &responders),
            ("Welcome", &editors),
        ] {
            let columns = json!({
                "name": name, "runAs": "CustomRole", "runAsCustomRoleId": role,
                "runAsGivenByUserId": OWNER
            });
            let id = seed_workflow(&pool, columns).await?;
            let keys = json!({
                "webhookSecretKey": Uuid::new_v4().to_string(),
                "incomingEmailSecretKey": Uuid::new_v4().to_string()
            });
            change_workflow(&harness, by_id(&id), keys, &InteractionProps::root()).await?;
            workflows.push(id);
        }
        let label = seed_label(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
        )
        .bind(&workflows[0])
        .bind(&label)
        .execute(&pool)
        .await?;

        let audit_log = Arc::new(RecordingAuditEmitter::default());
        let notice = WorkflowServiceNotice::new(
            workflow_service(&harness.notices).await?,
            key_source(Ok(cluster_key())),
        );
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &WorkflowHookDeps::new(pool.clone(), notice))?;
        harness.service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                audit_emitter: Some(Arc::clone(&audit_log) as Arc<dyn AuditEmitter>),
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let [nightly, weekly, welcome] =
            <[String; 3]>::try_from(workflows).map_err(|_| "three workflows were seeded")?;
        Ok(Some(Self {
            harness,
            audit_log,
            responders,
            editors,
            label,
            nightly,
            weekly,
            welcome,
        }))
    }

    /// Deletes `role` as `props`, with `said` beside it.
    async fn delete(
        &self,
        role: &str,
        said: Value,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let table = find_table("CustomRole").ok_or(DbError::Database("no table".into()))?;
        let mut delete_by = DeleteBy::new(row(by_id(role)), props.clone());
        delete_by.misc_data_props = row(said);
        self.harness.service.delete_by(table, delete_by).await
    }

    /// Every workflow by its id, and the roles that are not deleted, as stored.
    async fn stored(&self) -> Fallible<Value> {
        Ok(sqlx::query_scalar(
            r#"SELECT jsonb_build_object(
                 'workflows', (SELECT jsonb_object_agg(w."_id", to_jsonb(w)) FROM "Workflow" w),
                 'roles', (SELECT jsonb_agg("name" ORDER BY "name") FROM "CustomRole" WHERE "deletedAt" IS NULL))"#,
        )
        .fetch_one(&self.harness.pool)
        .await?)
    }

    /// Who the audit log says changed `workflow`: the kind of caller and its id.
    fn changed_by(&self, workflow: &str) -> Vec<(String, Option<String>)> {
        let updates = self.audit_log.updates().into_iter();
        updates
            .map(|update| update.event)
            .chain(self.audit_log.events())
            .filter(|event| event.table_name == "Workflow" && event.record_id == workflow)
            .map(|event| (event.actor_type, event.actor_id))
            .collect()
    }
}

/// Bo, who may delete custom roles, and has `permissions` too.
fn deletes_roles(mut permissions: Vec<UserPermission>) -> InteractionProps {
    permissions.push(UserPermission::allow("EditProjectTeamPermissions"));
    person(ADMIN, permissions)
}

/// What every person needs who may edit all of the project's workflows.
fn edits_workflows() -> Vec<UserPermission> {
    vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("EditWorkflow"),
    ]
}

fn default_permissions() -> Value {
    json!({ "workflowsRunAs": "Default" })
}

fn other_role(id: &str) -> Value {
    json!({ "workflowsRunAs": "CustomRole", "workflowsRunAsCustomRoleId": id })
}

#[tokio::test]
async fn who_may_only_delete_roles_changes_no_workflow_by_it() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let before = roles.stored().await?;
    let bo = deletes_roles(Vec::new());
    let responders = &roles.responders;

    // The workflows are counted, and none is named: Bo may read none.
    let unsaid = refused(roles.delete(responders, json!({}), &bo).await)?;
    assert!(
        unsaid.starts_with("2 workflows run as the custom role \"Responders\". Deleting the role would stop them until someone changes what they run as, so say what they run as instead:"),
        "{unsaid}"
    );
    let refusal = not_authorized(roles.delete(responders, default_permissions(), &bo).await)?;
    assert_eq!(refusal, "You can't change what one of the workflows that run as this custom role runs as, so the role can't be deleted yet: deleting it changes what every workflow that runs as it runs as. Ask someone who can edit those workflows to choose what they run as in their Settings, or to delete the role.");
    let refusal = not_authorized(
        roles
            .delete(responders, other_role(&roles.editors), &bo)
            .await,
    )?;
    assert_eq!(
        refusal,
        run_as::role_refused_message("Editors", "EditWorkflow")
    );
    assert_eq!(roles.stored().await?, before);

    // The one they may read is named, and the other counted.
    let reads_one = deletes_roles(vec![labelled("ReadWorkflow", &[&roles.label])]);
    let unsaid = refused(roles.delete(responders, json!({}), &reads_one).await)?;
    assert!(
        unsaid.starts_with(
            "The workflows \"Nightly Release\" and 1 more run as the custom role \"Responders\". "
        ),
        "{unsaid}"
    );
    let refusal = not_authorized(
        roles
            .delete(responders, default_permissions(), &reads_one)
            .await,
    )?;
    assert_eq!(refusal, "You can't change what the workflow \"Nightly Release\" runs as, so this custom role can't be deleted yet: deleting it changes what every workflow that runs as it runs as. Ask someone who can edit that workflow to choose what it runs as in its Settings, or to delete the role.");
    assert_eq!(roles.stored().await?, before);
    assert!(roles.audit_log.updates().is_empty() && roles.audit_log.events().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_role_stays_while_one_of_its_workflows_is_not_the_deleters_to_edit() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let before = roles.stored().await?;
    let edits_one = vec![
        UserPermission::allow("ReadWorkflow"),
        labelled("EditWorkflow", &[&roles.label]),
    ];
    let refusal = not_authorized(
        roles
            .delete(
                &roles.responders,
                default_permissions(),
                &deletes_roles(edits_one),
            )
            .await,
    )?;
    assert!(
        refusal.starts_with("You can't change what the workflow \"Weekly Report\" runs as, so this custom role can't be deleted yet"),
        "{refusal}"
    );
    assert_eq!(roles.stored().await?, before);
    assert!(roles.changed_by(&roles.nightly).is_empty());
    Ok(())
}

#[tokio::test]
async fn another_role_is_given_only_by_who_could_choose_it() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let pool = &roles.harness.pool;
    let deleters = seed_role(pool, "Deleters", &[("DeleteWorkflow", "All", &[])]).await?;
    let before = roles.stored().await?;
    let bo = deletes_roles(edits_workflows());

    let refusal = not_authorized(
        roles
            .delete(&roles.responders, other_role(&deleters), &bo)
            .await,
    )?;
    assert_eq!(
        refusal,
        run_as::role_refused_message("Deleters", "DeleteWorkflow")
    );
    // Nor a role that is none of the project's, or the one that is deleted.
    let elsewhere = other_role(&Uuid::new_v4().to_string());
    assert_eq!(
        refused(roles.delete(&roles.responders, elsewhere, &owner()).await)?,
        run_as::ROLE_NOT_FOUND_MESSAGE
    );
    let itself = other_role(&roles.responders.to_uppercase());
    assert_eq!(
        refused(roles.delete(&roles.responders, itself, &owner()).await)?,
        "The workflows can't run as a custom role that is being deleted. Choose Default or another custom role."
    );
    // OneUptime's workflows and the master API key give nobody a role.
    let mut steps = owner();
    steps.user_type = UserType::Workflow;
    let editors = other_role(&roles.editors);
    assert_eq!(
        not_authorized(roles.delete(&roles.responders, editors, &steps).await)?,
        run_as::GIVER_ONLY_MESSAGE
    );
    assert_eq!(roles.stored().await?, before);
    Ok(())
}

/// Each workflow runs as the other role from then on, given by whoever deleted theirs, with new
/// trigger keys and an entry in the audit log; the others are as they were.
async fn assert_given(
    roles: &Roles,
    before: &Value,
    (user, api_key): (Option<&str>, Option<&str>),
    actor: (&str, &str),
) -> TestResult {
    let after = roles.stored().await?;
    assert_eq!(after["roles"], json!(["Editors"]));
    for id in [&roles.nightly, &roles.weekly] {
        let (was, is) = (&before["workflows"][id], &after["workflows"][id]);
        assert_eq!(is["runAs"], "CustomRole");
        assert_eq!(is["runAsCustomRoleId"], json!(roles.editors));
        assert_eq!(is["runAsGivenByUserId"], json!(user));
        assert_eq!(is["runAsGivenByApiKeyId"], json!(api_key));
        assert!(is["runAsGivenAt"].is_string(), "{is}");
        for key in ["webhookSecretKeyHash", "incomingEmailSecretKeyHash"] {
            assert!(was[key].is_string() && is[key].is_string(), "{key}: {is}");
            assert_ne!(was[key], is[key], "{key}");
        }
        let actor = (actor.0.to_string(), Some(actor.1.to_string()));
        assert_eq!(roles.changed_by(id), [actor]);
    }
    let welcome = &roles.welcome;
    assert_eq!(after["workflows"][welcome], before["workflows"][welcome]);
    Ok(())
}

#[tokio::test]
async fn whoever_deletes_a_role_gives_its_workflows_the_other_one() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let before = roles.stored().await?;
    let bo = deletes_roles(edits_workflows());
    let editors = other_role(&roles.editors);
    assert_eq!(roles.delete(&roles.responders, editors, &bo).await?, 1);
    assert_given(&roles, &before, (Some(ADMIN), None), ("User", ADMIN)).await
}

#[tokio::test]
async fn an_api_key_that_deletes_a_role_gives_its_workflows_the_other_one() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let before = roles.stored().await?;
    let of_a_person = deletes_roles(edits_workflows());
    let mut deploys = InteractionProps::for_api_key(PROJECT, KEY, Some("Deploys"));
    deploys.current_plan = of_a_person.current_plan;
    deploys.user_tenant_access_permission = of_a_person.user_tenant_access_permission;
    let editors = other_role(&roles.editors);
    assert_eq!(roles.delete(&roles.responders, editors, &deploys).await?, 1);
    assert_given(&roles, &before, (None, Some(KEY)), ("ApiKey", KEY)).await
}

/// The default permissions are nobody's to give: the workflows have no giver, and keep their
/// trigger keys. Bo, who may edit them, does not have what the deleted role gives.
#[tokio::test]
async fn the_workflows_of_a_deleted_role_run_as_the_default() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let before = roles.stored().await?;
    let bo = deletes_roles(edits_workflows());
    let said = default_permissions();
    assert_eq!(roles.delete(&roles.responders, said, &bo).await?, 1);
    let after = roles.stored().await?;
    assert_eq!(after["roles"], json!(["Editors"]));
    for id in [&roles.nightly, &roles.weekly] {
        let (was, is) = (&before["workflows"][id], &after["workflows"][id]);
        assert_eq!(is["runAs"], "Default");
        for column in [
            "runAsCustomRoleId",
            "runAsGivenByUserId",
            "runAsGivenByApiKeyId",
            "runAsGivenAt",
        ] {
            assert_eq!(is[column], Value::Null, "{column}");
        }
        assert_eq!(is["webhookSecretKeyHash"], was["webhookSecretKeyHash"]);
        let bo = ("User".to_string(), Some(ADMIN.to_string()));
        assert_eq!(roles.changed_by(id), [bo]);
    }
    let welcome = &roles.welcome;
    assert_eq!(after["workflows"][welcome], before["workflows"][welcome]);
    Ok(())
}

#[tokio::test]
async fn a_delete_asks_nothing_where_no_workflow_runs_as_the_role_or_it_is_oneuptimes() -> TestResult
{
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let unused = seed_role(&roles.harness.pool, "Unused", &[]).await?;
    let before = roles.stored().await?;
    let bo = deletes_roles(Vec::new());
    assert_eq!(roles.delete(&unused, json!({}), &bo).await?, 1);
    let root = InteractionProps::root();
    assert_eq!(roles.delete(&roles.responders, json!({}), &root).await?, 1);
    let after = roles.stored().await?;
    assert_eq!(after["roles"], json!(["Editors"]));
    // The database takes the role that is gone off its workflows, and nothing else changes.
    let mut expected = before["workflows"].clone();
    for id in [&roles.nightly, &roles.weekly] {
        expected[id]["runAsCustomRoleId"] = Value::Null;
    }
    assert_eq!(after["workflows"], expected);
    Ok(())
}

/// The role is gone by then, so its workflow runs nothing until someone chooses again.
#[tokio::test]
async fn a_workflow_that_cannot_be_changed_after_the_delete_is_logged() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_run_as() RETURNS trigger LANGUAGE plpgsql AS $body$ BEGIN RAISE EXCEPTION 'no change of what it runs as here'; END $body$;
           CREATE TRIGGER refuse_run_as BEFORE UPDATE OF "runAs" ON "Workflow" FOR EACH ROW WHEN (OLD."name" = 'Weekly Report') EXECUTE FUNCTION refuse_run_as();"#,
    )
    .execute(&roles.harness.pool)
    .await?;
    let bo = deletes_roles(edits_workflows());
    let deleted = roles.delete(&roles.responders, default_permissions(), &bo);
    let (deleted, logs) = logged(deleted).await;
    assert_eq!(deleted?, 1);
    let weekly = &roles.weekly;
    assert!(
        logs.contains(&format!("Could not switch workflow {weekly} to what it runs as once its custom role was deleted: ")),
        "{logs}"
    );
    assert!(logs.contains("no change of what it runs as here"), "{logs}");
    let after = roles.stored().await?;
    assert_eq!(after["workflows"][&roles.nightly]["runAs"], "Default");
    assert_eq!(after["workflows"][weekly]["runAs"], "CustomRole");
    Ok(())
}

/// Deleting a custom role with `workflowsRunAs: "Default"` must be refused before deleting the
/// role when the caller's workflow authoring access is narrowed by a label scope or block rule,
/// even if the caller can edit every workflow currently running as that role.
#[tokio::test]
async fn deleting_a_role_into_default_is_refused_for_scoped_or_blocked_deleters() -> TestResult {
    let Some(roles) = Roles::start().await? else {
        return Ok(());
    };
    let pool = &roles.harness.pool;
    // A custom role used only by one workflow carrying `roles.label`.
    let team_role = seed_role(pool, "Team Bot", &[("ReadWorkflow", "All", &[])]).await?;
    let team_wf = seed_workflow(
        pool,
        json!({
            "name": "Team Workflow",
            "runAs": "CustomRole",
            "runAsCustomRoleId": team_role,
            "runAsGivenByUserId": OWNER,
        }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
    )
    .bind(&team_wf)
    .bind(&roles.label)
    .execute(pool)
    .await?;

    let before = roles.stored().await?;

    // Label-scoped editor can edit `team_wf`, yet must not switch it to Default via role delete.
    let scoped_deleter = deletes_roles(vec![
        UserPermission::allow("ReadWorkflow"),
        labelled("EditWorkflow", &[&roles.label]),
    ]);
    let refusal = not_authorized(
        roles
            .delete(&team_role, default_permissions(), &scoped_deleter)
            .await,
    )?;
    assert_eq!(refusal, run_as::DEFAULT_GIVE_REFUSED_MESSAGE);
    assert_eq!(roles.stored().await?, before);

    // A block-restricted project-wide editor is refused before deleting the role as well.
    let mut blocked_perms = edits_workflows();
    blocked_perms.push(UserPermission::block("DeleteMonitor"));
    let blocked_deleter = deletes_roles(blocked_perms);
    let refusal = not_authorized(
        roles
            .delete(&roles.responders, default_permissions(), &blocked_deleter)
            .await,
    )?;
    assert_eq!(refusal, run_as::DEFAULT_GIVE_REFUSED_MESSAGE);
    assert_eq!(roles.stored().await?, before);
    Ok(())
}
