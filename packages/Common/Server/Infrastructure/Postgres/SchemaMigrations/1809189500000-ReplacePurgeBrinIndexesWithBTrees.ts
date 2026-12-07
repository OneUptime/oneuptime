import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * ("createdAt") B-trees in place of the BRIN indexes the daily purge by age
 * (OlderRowsPurge) read its tables by (issue #12736):
 * AddShortRetentionLogBrinIndexes1809188131748 built them on the logs
 * (#11747), AddAIHistoryBrinIndexes1809188810000 on OneUptime AI's history
 * (#12205). The purge reads every project's rows written before its cutoff,
 * `WHERE "createdAt" < $1`, with no projectId to lead a B-tree.
 *
 * A BRIN range's minimum widens on insert and never narrows on delete. Once
 * the purge's freed pages are written again, every reused range still claims
 * its oldest row, and the read visits it: measured on each of these tables
 * (300,000 rows over 30 days, a third purged, vacuumed and refilled), the
 * batch that finds nothing went from 13-112 buffers to a third of the heap,
 * and a day's batch read as much as with no index at all. Re-summarizing
 * the ranges after each purge narrows them only once the purged rows are
 * vacuumed away, and reads them again; a B-tree stays exact: 3 buffers for
 * the empty batch, before and after reuse, for 6.4 MB per 300,000 rows and a
 * few microseconds a row written.
 *
 * Each B-tree is built first, so the purge always has an index to read, then
 * the BRIN index is dropped; both online (CONCURRENTLY, through OnlineDdl),
 * outside a transaction, as the generator wrote them. down() builds the BRIN
 * indexes again as their migrations did, then drops the B-trees.
 */
export class ReplacePurgeBrinIndexesWithBTrees1809189500000
  implements MigrationInterface
{
  public name: string = "ReplacePurgeBrinIndexesWithBTrees1809189500000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1955a0bcef6051943ff75a838e" ON "OnCallDutyPolicyExecutionLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_eb894bcfebcc7d49919947f026" ON "UserOnCallLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_1d38d4d8bd49564b6f89457932" ON "CallLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_46bdb2ac59f546d0f73bc0a17e" ON "EmailLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_192b86935d184d55e4b8575a53" ON "AIConversation" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_392bbbc4caacd4022a18005cd8" ON "AIRun" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_91e6c10a6c605c06d85e247373" ON "LlmLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a225577a6564c9635996a08dbb" ON "SmsLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c83938593ab6a8e63e760d57a8" ON "WhatsAppLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_b54ec0fb9790fb43b323e9d7ca" ON "TelegramLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d38b2aa9fb47e96db02d70d00e" ON "WebhookLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_c4329e373b22084adb61c5776c" ON "PushNotificationLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_642853aa3757718b77cef41bf3" ON "WorkspaceNotificationLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8f14c690c8b084ecea9e7a10f1" ON "WorkflowLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_300280a74f6469c33e92d2725b" ON "ProjectSCIMLog" ("createdAt") `,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_33a86075bc18670d70962a6310" ON "StatusPageSCIMLog" ("createdAt") `,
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
      `DROP INDEX "public"."IDX_CALLLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_EMAILLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_AICONVERSATION_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_AIRUN_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_LLMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_SMSLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WHATSAPPLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_TELEGRAMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WEBHOOKLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_PUSHNOTIFICATIONLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WORKSPACENOTIFICATIONLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_WORKFLOWLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_PROJECTSCIMLOG_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_STATUSPAGESCIMLOG_CREATED_AT_BRIN"`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_STATUSPAGESCIMLOG_CREATED_AT_BRIN" ON "StatusPageSCIMLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_PROJECTSCIMLOG_CREATED_AT_BRIN" ON "ProjectSCIMLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_WORKFLOWLOG_CREATED_AT_BRIN" ON "WorkflowLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_WORKSPACENOTIFICATIONLOG_CREATED_AT_BRIN" ON "WorkspaceNotificationLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_PUSHNOTIFICATIONLOG_CREATED_AT_BRIN" ON "PushNotificationLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_WEBHOOKLOG_CREATED_AT_BRIN" ON "WebhookLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_TELEGRAMLOG_CREATED_AT_BRIN" ON "TelegramLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_WHATSAPPLOG_CREATED_AT_BRIN" ON "WhatsAppLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_SMSLOG_CREATED_AT_BRIN" ON "SmsLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_LLMLOG_CREATED_AT_BRIN" ON "LlmLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_AIRUN_CREATED_AT_BRIN" ON "AIRun" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_AICONVERSATION_CREATED_AT_BRIN" ON "AIConversation" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_EMAILLOG_CREATED_AT_BRIN" ON "EmailLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_CALLLOG_CREATED_AT_BRIN" ON "CallLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_USERONCALLLOG_CREATED_AT_BRIN" ON "UserOnCallLog" USING BRIN ("createdAt")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ONCALLDUTYPOLICYEXECUTIONLOG_CREATED_AT_BRIN" ON "OnCallDutyPolicyExecutionLog" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_33a86075bc18670d70962a6310"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_300280a74f6469c33e92d2725b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8f14c690c8b084ecea9e7a10f1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_642853aa3757718b77cef41bf3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c4329e373b22084adb61c5776c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d38b2aa9fb47e96db02d70d00e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b54ec0fb9790fb43b323e9d7ca"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c83938593ab6a8e63e760d57a8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a225577a6564c9635996a08dbb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_91e6c10a6c605c06d85e247373"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_392bbbc4caacd4022a18005cd8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_192b86935d184d55e4b8575a53"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_46bdb2ac59f546d0f73bc0a17e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1d38d4d8bd49564b6f89457932"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_eb894bcfebcc7d49919947f026"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1955a0bcef6051943ff75a838e"`,
    );
  }
}
