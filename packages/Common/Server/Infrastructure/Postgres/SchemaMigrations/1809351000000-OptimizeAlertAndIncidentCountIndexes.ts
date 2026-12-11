import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Partial covering indexes for hot Alert and Incident COUNT(*) queries (#11923).
 *
 * Every TypeORM countBy query filters on `"deletedAt" IS NULL`, and non-admin
 * dashboard callers also apply AlertPrivacyFilter / IncidentPrivacyFilter on
 * `"isPrivate"` and `"_id"`. The previous non-partial indexes
 * ("projectId", "currentAlertStateId") and ("projectId", "currentIncidentStateId")
 * could not serve index-only scans for either admins or members, forcing heavy
 * heap fetches (or full sequential scans on project-wide counts and multi-tenant
 * header bell counts) on large Alert and Incident tables.
 *
 * Replaces those two non-partial indexes with four partial covering indexes:
 *
 *   1. "IDX_alert_state_project_active" on "Alert"
 *        ("currentAlertStateId", "projectId") INCLUDE ("isPrivate", "_id")
 *        WHERE "deletedAt" IS NULL
 *   2. "IDX_alert_project_active_count" on "Alert"
 *        ("projectId", "isPrivate") INCLUDE ("_id")
 *        WHERE "deletedAt" IS NULL
 *   3. "IDX_incident_state_project_active" on "Incident"
 *        ("currentIncidentStateId", "projectId") INCLUDE ("isPrivate", "_id")
 *        WHERE "deletedAt" IS NULL
 *   4. "IDX_incident_project_active_count" on "Incident"
 *        ("projectId", "isPrivate") INCLUDE ("_id")
 *        WHERE "deletedAt" IS NULL
 *
 * Leading the state indexes with current*StateId allows both single-project
 * `IN (...)` counts and multi-project `OR` / `LEFT JOIN *State` counts to run as
 * index-only scans strictly over the requested states. Keeping the project-wide
 * count indexes free of current*StateId, createdAt, and _id as a key column
 * preserves HOT updates on state transitions, keeps ("projectId", "createdAt")
 * as the list-page plan, and keeps row hydration by _id on the primary key.
 *
 * Hand-written because TypeORM's @Index decorator cannot express INCLUDE (...).
 * Alert and Incident declare all four by name with UNSYNCHRONIZED_INDEX so the
 * schema builder never drops them and `check-postgres-schema-drift` reports zero
 * drift. Built and dropped online via OnlineDdl outside a transaction, with all
 * new indexes built before the superseded ones are dropped.
 */
export class OptimizeAlertAndIncidentCountIndexes1809351000000
  implements MigrationInterface
{
  public name: string = "OptimizeAlertAndIncidentCountIndexes1809351000000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_alert_state_project_active" ON "Alert" ("currentAlertStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_alert_project_active_count" ON "Alert" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_incident_state_project_active" ON "Incident" ("currentIncidentStateId", "projectId") INCLUDE ("isPrivate", "_id") WHERE "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_incident_project_active_count" ON "Incident" ("projectId", "isPrivate") INCLUDE ("_id") WHERE "deletedAt" IS NULL`,
    );

    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0c7286dfa90fd7d8201ec6f217"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d846ce00a02d1073efc07178fa"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so the
   * restored builds are plain ones. The old indexes come back before the
   * new ones go.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_d846ce00a02d1073efc07178fa" ON "Incident" ("projectId", "currentIncidentStateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0c7286dfa90fd7d8201ec6f217" ON "Alert" ("projectId", "currentAlertStateId") `,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_incident_project_active_count"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_incident_state_project_active"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_alert_project_active_count"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_alert_state_project_active"`,
    );
  }
}
