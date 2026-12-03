import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated for the model (TypeORM's migration:generate statement): the
 * index of a security event connection's runs still in flight - queued or
 * running - by connection, then by when each was last written (#12204).
 *
 * Every minute the stale-run sweep (SecurityEventConnectionRunExecutor
 * .enqueueDueConnections) reads every project's runs in flight that were
 * last written over 20 minutes ago: `"status" IN ('queued', 'running') AND
 * "updatedAt" < $1`. Each enqueue, and each connection test's schedule
 * check, reads its connection's run in flight. Neither status nor
 * updatedAt was indexed: the sweep read every run ever kept, and an
 * enqueue every run of its connection - 288 a day at the default interval
 * - for the one at most that is in flight. With it, each reads the few
 * runs in flight.
 *
 * Partial: a run leaves the index when it finishes.
 *
 * SecurityEventConnectionRun already holds data, so the index is built
 * online (Docs/migrations/README.md): CONCURRENTLY, blocking no read or
 * write. The name and definition are the generated ones, so the drift
 * check still matches - but its columns in the model's order, the
 * connection first, where the generator wrote them in the table's.
 */
export class AddSecurityEventConnectionRunInFlightIndex1809188720000
  implements MigrationInterface
{
  public name: string =
    "AddSecurityEventConnectionRunInFlightIndex1809188720000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_3b339588d553be6d6bd02b4250" ON "SecurityEventConnectionRun" ("securityEventConnectionId", "updatedAt") WHERE "status" IN ('queued', 'running') AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3b339588d553be6d6bd02b4250"`,
    );
  }
}
