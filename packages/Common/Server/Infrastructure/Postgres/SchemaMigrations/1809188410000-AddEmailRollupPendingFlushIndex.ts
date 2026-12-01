import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Partial covering index for EmailRollup:FlushDueRollups pending discovery
 * queries (`WHERE "sentAt" IS NULL AND "deletedAt" IS NULL ORDER BY
 * "createdAt" ASC`, selecting `projectId`, `userId`, `toEmail`, `createdAt`).
 *
 * The existing ("sentAt", "createdAt") index is neither partial nor covering:
 * during an alert storm with millions of pending rows, paginating pending items
 * forces heavy heap fetches and can cancel the flush query on statement
 * timeout. A partial covering index over pending, non-deleted rows turns the
 * discovery pass into an index-only scan while staying tiny when the queue is
 * drained.
 *
 * Hand-written because TypeORM's @Index decorator cannot express
 * INCLUDE ("projectId", "userId", "toEmail"). UserNotificationEmailRollupItem
 * declares this index by name with UNSYNCHRONIZED_INDEX so the schema builder
 * never drops it and `check-postgres-schema-drift` reports zero drift. Built
 * online (CREATE INDEX CONCURRENTLY IF NOT EXISTS via OnlineDdl) outside a
 * transaction so live notification writes are never blocked, and existing
 * installations that already created IDX_email_rollup_pending_flush succeed
 * idempotently.
 */
export class AddEmailRollupPendingFlushIndex1809188410000
  implements MigrationInterface
{
  public name: string = "AddEmailRollupPendingFlushIndex1809188410000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_email_rollup_pending_flush" ON "UserNotificationEmailRollupItem" ("createdAt", "_id") INCLUDE ("projectId", "userId", "toEmail") WHERE "sentAt" IS NULL AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_email_rollup_pending_flush"`,
    );
  }
}
