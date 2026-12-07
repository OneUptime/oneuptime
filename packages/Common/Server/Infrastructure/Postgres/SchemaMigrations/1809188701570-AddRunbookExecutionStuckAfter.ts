import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration; the index the same model change declares
 * is built online by the next migration
 * (AddRunbookExecutionStuckAfterIndex1809188701571).
 *
 * When a Running runbook execution is stuck (#12157): every write that
 * leaves an execution Running gives it its deadline, and
 * Runbook:TimeoutStuckExecutions reads only the executions past theirs,
 * where it read the newest hundred Running executions every minute, their
 * steps' outputs with them, and past a hundred never saw the oldest.
 *
 * Nullable, with no default: Postgres rewrites no row, and an execution
 * Running when the upgrade lands has none until the sweep reads it by the
 * old bound and gives it its deadline.
 */
export class AddRunbookExecutionStuckAfter1809188701570
  implements MigrationInterface
{
  public name: string = "AddRunbookExecutionStuckAfter1809188701570";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "RunbookExecution" ADD "stuckAfter" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "RunbookExecution" DROP COLUMN "stuckAfter"`,
    );
  }
}
