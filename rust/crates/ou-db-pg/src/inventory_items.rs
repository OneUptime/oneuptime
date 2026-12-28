//! What OneUptime may take out of the asset inventory by itself (#20444). No job deletes an item
//! that holds what a person wrote ([`written_by_a_person_sql`]): it archives the item instead, once,
//! and the item is back in the list when what it stands for is seen again.
//!
//! `autoArchivedAt`, a column of `"InventoryItem"` that is not in the model, says when OneUptime
//! archived the item. The archive is OneUptime's while `archivedAt` says the same time: a person who
//! archives or restores the item writes another there, and what a person decided stands.

use sqlx::PgPool;
use uuid::Uuid;

/// The record of an item that is a device of a device manager. It is the device manager's to write:
/// the item names the device for as long as that is there, also while telemetry reports the device
/// as a host.
pub const MANAGED_DEVICE: &str = "ManagedDevice";

/// Whether OneUptime archived an item, and no person has restored or archived it since.
pub const IS_ARCHIVED_BY_ONEUPTIME_SQL: &str =
    r#"("isArchived" AND COALESCE("archivedAt" = "autoArchivedAt", FALSE))"#;

/// Whether an item is another once telemetry shows it: back in the list when OneUptime archived it,
/// and telemetry's when it was kept after its record was deleted. One that still copies a record, as
/// that of a device that left its device manager does, is up to the record.
pub const IS_BACK_WITH_TELEMETRY_SQL: &str = r#"("autoArchivedAt" IS NOT NULL AND "source" = 'discovered'
      OR "source" = 'inventory' AND "resourceId" IS NULL)"#;

/// Whether the `"InventoryItem"` a statement reads as `item` holds what a person wrote: a value in
/// a custom field, a description, or a relationship drawn by hand. The rest of an item is
/// OneUptime's own.
pub fn written_by_a_person_sql(item: &str) -> String {
    format!(
        r#"(COALESCE(btrim({item}."description"), '') <> ''
            OR EXISTS (
                SELECT 1 FROM jsonb_each(
                    CASE jsonb_typeof({item}."customFields")
                        WHEN 'object' THEN {item}."customFields" ELSE '{{}}'::jsonb
                    END) AS "field"
                WHERE "field"."value" NOT IN ('null'::jsonb, '""'::jsonb, '[]'::jsonb))
            OR EXISTS (
                SELECT 1 FROM "InventoryItemRelationship" AS "link"
                WHERE "link"."projectId" = {item}."projectId" AND "link"."source" = 'manual'
                  AND "link"."deletedAt" IS NULL
                  AND ("link"."fromEntityKey" = {item}."entityKey"
                       OR "link"."toEntityKey" = {item}."entityKey")))"#
    )
}

/// Puts an item back in the list that OneUptime had archived, now that telemetry shows it. One that
/// was kept after its record was deleted is telemetry's from now on.
pub async fn bring_back(pool: &PgPool, item: Uuid) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE "InventoryItem"
           SET "isArchived" = "isArchived" AND NOT {IS_ARCHIVED_BY_ONEUPTIME_SQL},
               "archivedAt" = CASE WHEN {IS_ARCHIVED_BY_ONEUPTIME_SQL} THEN NULL ELSE "archivedAt" END,
               "autoArchivedAt" = NULL,
               "source" = CASE WHEN "source" = 'inventory' THEN 'discovered' ELSE "source" END,
               "updatedAt" = now()
           WHERE "_id" = $1 AND {IS_BACK_WITH_TELEMETRY_SQL}"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(item)
        .execute(pool)
        .await?;
    Ok(())
}
