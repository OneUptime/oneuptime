import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * BRIN("createdAt") on AIRun and AIConversation (issue #12205), for the daily
 * purge of AI history (OlderRowsPurge): it reads every project's runs and
 * chats older than the server keeps them, `WHERE "createdAt" < $1`, with no
 * projectId to lead a B-tree. Both tables are written in time order, so a
 * BRIN index - a few kilobytes, whatever the table's size - skips every
 * recent block range, and a purge with nothing due reads almost nothing.
 *
 * Hand-written because TypeORM's @Index cannot say USING BRIN: each model
 * declares its index by name with UNSYNCHRONIZED_INDEX, so the schema
 * builder never drops it and the drift check finds nothing. Built online
 * (CREATE INDEX CONCURRENTLY, through OnlineDdl), outside a transaction.
 */
export class AddAIHistoryBrinIndexes1809188810000
  implements MigrationInterface
{
  public name: string = "AddAIHistoryBrinIndexes1809188810000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_AIRUN_CREATED_AT_BRIN" ON "AIRun" USING BRIN ("createdAt")`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_AICONVERSATION_CREATED_AT_BRIN" ON "AIConversation" USING BRIN ("createdAt")`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_AICONVERSATION_CREATED_AT_BRIN"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_AIRUN_CREATED_AT_BRIN"`,
    );
  }
}
