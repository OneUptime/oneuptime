import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated for the model (TypeORM's migration:generate statement): the
 * index of a project's late tables (#12739).
 *
 * Data Observability's Issues page, Home's Needs attention and its Overview
 * worked the late tables out by reading every table their reader may read,
 * up to 50,000 rows, and keeping the ones past their rhythm: half a second
 * for a project of 20,000 tables, on every read. Each table keeps when it
 * goes late (DataAsset."lateAt", getDataAssetLateAt), so they read
 * `"projectId" = $1 AND "isDropped" = false AND "lateAt" <= $2 ORDER BY
 * "lateAt"` instead - the late tables, most overdue first, and none of the
 * rest. The menu's count of what needs someone, and the Tables page's Late
 * filter, read the same.
 *
 * Partial: a dropped table keeps the lateAt it had, and would otherwise be
 * read as late for good.
 *
 * DataAsset already holds data, so the index is built online
 * (Docs/migrations/README.md): CONCURRENTLY, blocking no read or write. The
 * name and definition are the generated ones, so the drift check still
 * matches.
 */
export class IndexDataAssetLateTables1809189510000
  implements MigrationInterface
{
  public name: string = "IndexDataAssetLateTables1809189510000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d117d0244c7c260bf20769497d" ON "DataAsset" ("projectId", "lateAt") WHERE "isDropped" = false AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d117d0244c7c260bf20769497d"`,
    );
  }
}
