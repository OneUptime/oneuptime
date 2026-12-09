import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then numbered in its
 * work package's block; the index the same model change declares is built
 * online by the next migration
 * (AddRunbookExecutionScheduledIndex1809301010000).
 *
 * A runbook run whose queue job was lost is queued again (#12934):
 * Runbook:RequeueLostScheduledRuns counts the times it queued an execution
 * again, so that it fails one whose job is lost again and again instead of
 * queuing it forever, and keeps when it last did, which the execution's
 * page shows.
 *
 * The count's default is a constant, which Postgres keeps once in its
 * catalogue: no row is rewritten, and every execution there already is was
 * queued again no times. The date is nullable, with no default: empty until
 * OneUptime queues the execution again.
 */
export class AddRunbookExecutionRequeues1809301000000
  implements MigrationInterface
{
  public name: string = "AddRunbookExecutionRequeues1809301000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "RunbookExecution" ADD "requeueCount" integer NOT NULL DEFAULT '0'`,
    );
    await queryRunner.query(
      `ALTER TABLE "RunbookExecution" ADD "lastRequeuedAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "RunbookExecution" DROP COLUMN "lastRequeuedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "RunbookExecution" DROP COLUMN "requeueCount"`,
    );
  }
}
