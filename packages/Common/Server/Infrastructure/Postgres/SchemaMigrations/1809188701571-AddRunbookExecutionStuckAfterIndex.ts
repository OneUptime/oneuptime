import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration, with its CREATE INDEX handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing tables").
 *
 * The Running runbook executions by when they are stuck, as
 * Runbook:TimeoutStuckExecutions reads them every minute, the one stuck
 * longest first (#12157): as many index entries as it fails, where it read
 * the newest hundred Running executions and worked their deadlines out
 * itself. The executions Running since before the upgrade, with no deadline
 * yet, are read through it too (stuckAfter IS NULL). This is the index
 * #12214 proposed for this sweep. Only Running live rows are in it: an
 * execution leaves it when it stops running.
 *
 * Built CONCURRENTLY, outside a transaction: every step of every runbook
 * run writes "RunbookExecution", and a plain CREATE INDEX would hold those
 * writes for the whole build.
 */
export class AddRunbookExecutionStuckAfterIndex1809188701571
  implements MigrationInterface
{
  public name: string = "AddRunbookExecutionStuckAfterIndex1809188701571";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_e138e1ef73f1b335a2ef1b9aa9" ON "RunbookExecution" ("stuckAfter") WHERE "status" = 'Running' AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e138e1ef73f1b335a2ef1b9aa9"`,
    );
  }
}
