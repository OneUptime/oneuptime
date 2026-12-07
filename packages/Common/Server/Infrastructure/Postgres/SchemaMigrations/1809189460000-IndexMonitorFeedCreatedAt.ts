import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * ("createdAt") on MonitorFeed (issue #12733), for the daily purge by age
 * (OlderRowsPurge): it reads every project's feed items written before its
 * cutoff - three years on OneUptime Cloud, a server's monitor status
 * history length (#12211) - with no projectId to lead a B-tree, so each run
 * read the whole table. Measured on a million items (274 MB): the batch that
 * finds nothing read 35,088 buffers, and 3 with this index.
 *
 * A B-tree, not BRIN: once purged pages are written again, a BRIN range
 * keeps its oldest minimum and the read visits it anyway (a third of the
 * table reused, a third read). Built online (CREATE INDEX CONCURRENTLY,
 * through OnlineDdl), outside a transaction, as the generator wrote it.
 */
export class IndexMonitorFeedCreatedAt1809189460000
  implements MigrationInterface
{
  public name: string = "IndexMonitorFeedCreatedAt1809189460000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_27776acda58dfd443e794ce851" ON "MonitorFeed" ("createdAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_27776acda58dfd443e794ce851"`,
    );
  }
}
