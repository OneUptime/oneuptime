import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * BRIN("createdAt") indexes on short-retention append-only log tables (issue
 * #11747) for cross-project OlderRowsPurge queries (`WHERE "createdAt" < $1`).
 *
 * These tables are append-only in timestamp order and purged across all
 * projects (no leading projectId predicate), so their existing ("projectId",
 * "createdAt") B-trees cannot prune pages during retention sweeps. A BRIN
 * index is a few kilobytes regardless of table size, adds negligible write
 * overhead, and lets Postgres skip every recent block range in O(1).
 *
 * Hand-written because TypeORM's @Index decorator cannot express USING BRIN.
 * Each entity declares its index by name with UNSYNCHRONIZED_INDEX so the
 * schema builder never drops it and `check-postgres-schema-drift` reports zero
 * drift. Built online (CREATE INDEX CONCURRENTLY via OnlineDdl) outside a
 * transaction.
 */
export class AddShortRetentionLogBrinIndexes1809188131748
  implements MigrationInterface
{
  public name: string = "AddShortRetentionLogBrinIndexes1809188131748";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_EMAILLOG_CREATED_AT_BRIN" ON "EmailLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_SMSLOG_CREATED_AT_BRIN" ON "SmsLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_CALLLOG_CREATED_AT_BRIN" ON "CallLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_PUSHNOTIFICATIONLOG_CREATED_AT_BRIN" ON "PushNotificationLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_WHATSAPPLOG_CREATED_AT_BRIN" ON "WhatsAppLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_TELEGRAMLOG_CREATED_AT_BRIN" ON "TelegramLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_WORKSPACENOTIFICATIONLOG_CREATED_AT_BRIN" ON "WorkspaceNotificationLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_WEBHOOKLOG_CREATED_AT_BRIN" ON "WebhookLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_LLMLOG_CREATED_AT_BRIN" ON "LlmLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_WORKFLOWLOG_CREATED_AT_BRIN" ON "WorkflowLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_USERONCALLLOG_CREATED_AT_BRIN" ON "UserOnCallLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ONCALLDUTYPOLICYEXECUTIONLOG_CREATED_AT_BRIN" ON "OnCallDutyPolicyExecutionLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_PROJECTSCIMLOG_CREATED_AT_BRIN" ON "ProjectSCIMLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_STATUSPAGESCIMLOG_CREATED_AT_BRIN" ON "StatusPageSCIMLog" USING BRIN ("createdAt")`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_STATUSPAGESCIMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_PROJECTSCIMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ONCALLDUTYPOLICYEXECUTIONLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_USERONCALLLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WORKFLOWLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_LLMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WEBHOOKLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WORKSPACENOTIFICATIONLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_TELEGRAMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WHATSAPPLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_PUSHNOTIFICATIONLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_CALLLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_SMSLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_EMAILLOG_CREATED_AT_BRIN"`,
    );
  }
}
