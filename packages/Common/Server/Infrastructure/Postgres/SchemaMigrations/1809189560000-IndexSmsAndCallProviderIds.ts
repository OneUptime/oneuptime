import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Partial indexes on SmsLog.providerMessageId and CallLog.providerCallId
 * (Epic #13309 / #13311) for carrier delivery receipt (SMPP DLR, AWS SNS,
 * Azure Event Grid) and voice status callback lookups. Built online outside
 * a transaction via OnlineDdl so SmsLog and CallLog writes never block.
 */
export class IndexSmsAndCallProviderIds1809189560000
  implements MigrationInterface
{
  public name: string = "IndexSmsAndCallProviderIds1809189560000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_dd26c13afb5fe6ffc939056226" ON "CallLog" ("providerCallId") WHERE "providerCallId" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_37eb7bd1eeb97c8fb0aa7d9e38" ON "SmsLog" ("providerMessageId") WHERE "providerMessageId" IS NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_37eb7bd1eeb97c8fb0aa7d9e38"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dd26c13afb5fe6ffc939056226"`,
    );
  }
}
