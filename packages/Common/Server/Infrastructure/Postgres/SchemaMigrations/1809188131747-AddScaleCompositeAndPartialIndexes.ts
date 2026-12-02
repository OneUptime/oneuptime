import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with TypeORM migration generation (issue #11747) for the composite
 * and partial indexes added to hot query tables:
 *
 *   - MonitorStatusTimeline: partial open-row index ("monitorId", "startsAt")
 *     WHERE "endsAt" IS NULL AND "deletedAt" IS NULL (reconciler & live status
 *     reads without scanning closed history; duplicate ("monitorId", "startsAt")
 *     decorator removed from MonitorStatusTimeline.ts).
 *   - RunnerJob: partial pending-job composite indexes for claimNextJob and
 *     claimNextGlobalJob so agent polls never scan completed job history.
 *   - Composite per-project / per-status-page / per-team indexes on
 *     WorkflowLog, AlertEpisode, IncidentEpisode, PushNotificationLog,
 *     WhatsAppLog, WorkspaceNotificationLog, ScheduledMaintenance,
 *     StatusPageAnnouncement, StatusPageSubscriber, TeamPermission, File.
 *   - Partial indexes on User ("isMasterAdmin") WHERE "isMasterAdmin" = true
 *     and TeamMember ("projectId", "userId") WHERE "hasAcceptedInvitation" =
 *     false AND "deletedAt" IS NULL.
 *
 * Built online (CREATE INDEX CONCURRENTLY via OnlineDdl) outside a transaction
 * so reads and writes on these live tables carry on without blocking. Safe to
 * re-run after an interrupted attempt.
 */
export class AddScaleCompositeAndPartialIndexes1809188131747
  implements MigrationInterface
{
  public name: string = "AddScaleCompositeAndPartialIndexes1809188131747";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_eb6f5964ed22d41fea28400051" ON "File" ("projectId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c25e94952b570fab1bc6744f5a" ON "User" ("isMasterAdmin") WHERE "isMasterAdmin" = true`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d5a7e8f3e936ed2ba5aff8bb5a" ON "IncidentEpisode" ("projectId", "currentIncidentStateId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_7015a74b471f9a0c7bd5ea68ad" ON "IncidentEpisode" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8d77e76aa0109b3c08d923b31d" ON "AlertEpisode" ("projectId", "currentAlertStateId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_bfcd50c288c63b507c562da703" ON "AlertEpisode" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c9805e804f59b8157ed2d2833d" ON "ScheduledMaintenance" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8c58f534c03c2da447e74f0271" ON "StatusPageAnnouncement" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_f5fa3d348233a25944a23082ee" ON "MonitorStatusTimeline" ("monitorId", "startsAt") WHERE "endsAt" IS NULL AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d3f5b67035f5b391f7112ed90e" ON "WhatsAppLog" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_fa412468b3b6f85f97a7cfa080" ON "PushNotificationLog" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ce197b0996f243aaa3f71b3559" ON "WorkspaceNotificationLog" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_44fd0371c4121985c796bb1476" ON "StatusPageSubscriber" ("statusPageId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_4bc45224ff7ea13545e297ff0c" ON "TeamMember" ("projectId", "userId") WHERE "hasAcceptedInvitation" = false AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b9297a59cf789e40830db30af2" ON "TeamPermission" ("teamId", "projectId") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c2788740aa2d1e7063820a5763" ON "WorkflowLog" ("projectId", "createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_fd78fa4f0b31a2cc8b43b642a3" ON "RunnerJob" ("createdAt") WHERE "runsOnGlobalRunner" = true AND "targetAgentId" IS NULL AND "status" = 'Pending' AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_49c0610509869251a89c7c5c87" ON "RunnerJob" ("projectId", "createdAt") WHERE "status" = 'Pending' AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8a42de4bdcfc0b779cb479f5cf" ON "RunnerJob" ("targetResourceAiAgentId", "createdAt") WHERE "status" = 'Pending' AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_296538f5e59fe1d8da363511dd" ON "RunnerJob" ("targetKubernetesAiAgentId", "createdAt") WHERE "status" = 'Pending' AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_78f97ea8dc9dae9b9983c48d52" ON "RunnerJob" ("targetAgentId", "createdAt") WHERE "status" = 'Pending' AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_78f97ea8dc9dae9b9983c48d52"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_296538f5e59fe1d8da363511dd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8a42de4bdcfc0b779cb479f5cf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_49c0610509869251a89c7c5c87"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fd78fa4f0b31a2cc8b43b642a3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c2788740aa2d1e7063820a5763"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b9297a59cf789e40830db30af2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4bc45224ff7ea13545e297ff0c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_44fd0371c4121985c796bb1476"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ce197b0996f243aaa3f71b3559"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fa412468b3b6f85f97a7cfa080"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d3f5b67035f5b391f7112ed90e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f5fa3d348233a25944a23082ee"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8c58f534c03c2da447e74f0271"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c9805e804f59b8157ed2d2833d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bfcd50c288c63b507c562da703"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8d77e76aa0109b3c08d923b31d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7015a74b471f9a0c7bd5ea68ad"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d5a7e8f3e936ed2ba5aff8bb5a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c25e94952b570fab1bc6744f5a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_eb6f5964ed22d41fea28400051"`,
    );
  }
}
