import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12214) after
 * MonitorTemplateChange, NetworkDeviceDiscoveryImport and Project gained, at
 * the class, an index of the rows the sweeps that read them across every
 * project look for:
 *
 *   - the template changes and discovery imports still going ("status"
 *     Queued or Running), oldest first: the sweep of the ones a dead worker
 *     left (MonitorTemplateChangeRunner.sweep and DiscoveryImportRunner.sweep,
 *     every minute) reads them with no project. The only index that names
 *     the status, ("projectId", "status"), leads with the project, so each
 *     sweep read the whole of it - twice, once for each status - and on a
 *     million changes kept that was 2,667 pages a minute, 6 ms warm and up to
 *     200 ms cold, for the two or three changes going;
 *   - the projects whose own daily AI limit stopped OneUptime AI
 *     (aiDailyTokenLimitReachedAt, aiDailySpendLimitReachedAt): the catch-up
 *     after the limit resets (InvestigationLimitCatchUp.getProjectIds, every
 *     five minutes) reads each with no project, so each read was a scan of
 *     the whole "Project" table - 34 MB and 50 ms at 100,000 projects.
 *
 * Each index is partial, on the rows a sweep can want: a change or import
 * that has finished, and a project that never reached a limit, cost no entry.
 * The changes' and imports' are keyed on ("createdAt", "_id"), the sweep's
 * order, which no write moves: a change's progress writes, which move
 * "updatedAt", stay HOT. Keyed on "updatedAt" none of them would be.
 *
 * Online (Docs/migrations/README.md): CREATE INDEX CONCURRENTLY, outside a
 * transaction, blocking no read or write of the tables. Safe to run again
 * after a stop part way: an index already built is left as it is. The names
 * and definitions are the generated ones, so the drift check still matches.
 */

export class IndexWhatCrossProjectSweepsRead1809189230000
  implements MigrationInterface
{
  public name: string = "IndexWhatCrossProjectSweepsRead1809189230000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_73d9875e03fdc30119e5e8a4f4" ON "MonitorTemplateChange" ("createdAt", "_id") WHERE "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_6c47d14df6ebc37a2a381fafda" ON "NetworkDeviceDiscoveryImport" ("createdAt", "_id") WHERE "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_59e94580098667b693a104cd9a" ON "Project" ("aiDailyTokenLimitReachedAt") WHERE "aiDailyTokenLimitReachedAt" IS NOT NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_79e15d9232cc1d3980dd0337ad" ON "Project" ("aiDailySpendLimitReachedAt") WHERE "aiDailySpendLimitReachedAt" IS NOT NULL`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be dropped online, so the
   * drops are plain ones: each takes its table's lock for a moment.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_79e15d9232cc1d3980dd0337ad"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_59e94580098667b693a104cd9a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_6c47d14df6ebc37a2a381fafda"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_73d9875e03fdc30119e5e8a4f4"`,
    );
  }
}
