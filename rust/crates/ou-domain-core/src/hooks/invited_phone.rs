//! The phone number typed with an invitation (Node's
//! `TeamMemberService.stageAdminOnCallPhoneForMember`): the account the invitation makes keeps
//! it, and it becomes the person's number for texts and for calls in the project, so that they
//! can be paged there as soon as they have joined.

use super::*;
use crate::holds_any_project_permission;
use ou_db_pg::typed_values;
use ou_schema_ir::PgTableDescriptor;
use tracing::error;

/// Who may add a notification method for somebody else.
const MANAGE_METHODS: [&str; 3] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ManageProjectUserNotificationMethod",
];

/// What a number is added for: the project's switch, and the table of its numbers.
const CHANNELS: [(&str, &str); 2] = [
    ("enableSmsNotifications", "UserSMS"),
    ("enableCallNotifications", "UserCall"),
];

/// The number of an invitation, until its membership is made.
pub(super) struct InvitedPhone {
    pub(super) number: String,
    /// Whether the invitation made the account. One that was there before is given no number
    /// until its person has joined the project.
    pub(super) is_new_account: bool,
}

/// The number typed with an invitation, if any; what is no phone number is refused.
pub(super) fn read_invited_phone(create_by: &CreateBy) -> Result<Option<String>, DbError> {
    extract_wrapped_text(create_by.misc_data_props.get("phone"))
        .map(|typed| typed_values::phone(&typed).map_err(DbError::BadData))
        .transpose()
}

/// Adds the number where the project sends texts and makes calls, as one that an administrator
/// typed. The membership stands whatever becomes of its number: what could not be added is
/// logged.
pub(super) async fn add_invited_phone(
    ctx: HookContext<'_>,
    phone: &InvitedPhone,
    project_id: &str,
    user_id: &str,
    inviter: &InteractionProps,
) {
    if !holds_any_project_permission(inviter, project_id, &MANAGE_METHODS) {
        return;
    }
    let tables = match tables_of_open_channels(ctx, project_id).await {
        Ok(tables) => tables,
        Err(error) => {
            error!(%project_id, %user_id, %error, "the phone number of an invitation was not added: its project could not be read");
            return;
        }
    };
    for table in tables {
        if let Err(error) =
            add_number(ctx, table, project_id, user_id, &phone.number, inviter).await
        {
            error!(%project_id, %user_id, %error, table, "the phone number of an invitation was not added");
        }
    }
}

async fn tables_of_open_channels(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<&'static str>, DbError> {
    let id = Uuid::parse_str(project_id)
        .map_err(|_| DbError::BadData("The invitation's project has no id.".to_string()))?;
    let select = CHANNELS
        .map(|(switch, _)| (switch.to_string(), Value::Bool(true)))
        .into_iter()
        .collect();
    let project = ctx
        .service
        .find_one_by_id(
            table_named("Project")?,
            id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await?
        .unwrap_or_default();
    Ok(CHANNELS
        .into_iter()
        .filter(|(switch, _)| project.get(*switch) == Some(&Value::Bool(true)))
        .map(|(_, table)| table)
        .collect())
}

/// Adds the number to `table`, unless the person has it there already.
async fn add_number(
    ctx: HookContext<'_>,
    table: &'static str,
    project_id: &str,
    user_id: &str,
    number: &str,
    inviter: &InteractionProps,
) -> Result<(), DbError> {
    let table = table_named(table)?;
    let root = InteractionProps::root();
    let mut method = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("userId".to_string(), json!(user_id)),
        ("phone".to_string(), json!(number)),
    ]);
    let standing = ctx
        .service
        .count_by(table, method.clone(), None, &root, false)
        .await?;
    if standing.count > 0 {
        return Ok(());
    }
    method.insert("isVerified".to_string(), Value::Bool(false));
    method.insert("isAddedByAdmin".to_string(), Value::Bool(true));
    if let Some(inviter) = &inviter.user_id {
        method.insert("createdByUserId".to_string(), json!(inviter));
    }
    ctx.service
        .create_with(table, CreateBy::new(method, root))
        .await?;
    Ok(())
}

fn table_named(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::BadData(format!("There is no table {name}.")))
}
