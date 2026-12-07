import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then numbered in its
 * work package's block, with its CREATE INDEX handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing tables").
 *
 * The Scheduled runbook executions by their last write, as
 * Runbook:RequeueLostScheduledRuns reads them every five minutes, the one
 * waiting longest first, to look for each one's queue job (#12934). Only
 * Scheduled live rows are in it: an execution leaves it when a Worker takes
 * it, so it holds the runs waiting for one, and no more.
 *
 * Built CONCURRENTLY, outside a transaction: every step of every runbook
 * run writes "RunbookExecution", and a plain CREATE INDEX would hold those
 * writes for the whole build.
 */
export class AddRunbookExecutionScheduledIndex1809301010000
  implements MigrationInterface
{
  public name: string = "AddRunbookExecutionScheduledIndex1809301010000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_7bf364fbcde9c8407cbf025b41" ON "RunbookExecution" ("updatedAt") WHERE "status" = 'Scheduled' AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7bf364fbcde9c8407cbf025b41"`,
    );
  }
}
