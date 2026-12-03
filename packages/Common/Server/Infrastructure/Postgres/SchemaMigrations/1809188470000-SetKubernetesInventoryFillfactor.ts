import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Written by hand: TypeORM does not model a table's storage parameters, so
 * there is nothing to generate, and nothing for the schema drift check to
 * compare (Docs/migrations/README.md, "Storage parameters").
 *
 * Keeps a fifth of every page of "KubernetesResource" and
 * "KubernetesContainer" free when rows are placed on it, so the next
 * update of a row can find room on its own page. Only an update that stays
 * on its page can be HOT: it writes no index entry, and the next read of
 * the page reclaims the old version instead of leaving it for vacuum.
 *
 * The agent sends every object every five minutes. Since
 * AddKubernetesInventoryFingerprints1809188450000, an object that says the
 * same again changes only lastSeenAt, which no index on either table
 * names, so every such update can be HOT if its page has room (#12344).
 * At the default fillfactor of 100 a page has no room: one statement
 * updates every row on the page, and a row's new version cannot use the
 * space its old one holds until the statement commits. Each update then
 * moves its row to another page and writes an entry into each of the
 * table's indexes (five on KubernetesResource, four on
 * KubernetesContainer), and the rows keep moving pull after pull.
 *
 * Measured with KubernetesInventoryWritesPostgres: 60 pods with their
 * containers, a node and an autoscaler, two hours of identical pulls.
 *
 * | Fillfactor | Vacuum after each pull? | Second hour HOT (resource, container) | WAL per pull | KubernetesResource size        |
 * |------------|-------------------------|---------------------------------------|--------------|--------------------------------|
 * | 100        | yes                     | 19%, 54%                              | 93 KB        |                                |
 * | 80         | yes                     | 100%, 100%                            | 21 KB        |                                |
 * | 100        | no (pruning only)       | 68%, 100%                             | 45 KB        | grew to 89 pages               |
 * | 80         | no (pruning only)       | 100%, 100%                            | 22 KB        | 27 pages; 13 with a vacuum     |
 *
 * At 80, every update was HOT from the ninth pull on. At 90 it took a few
 * more pulls; at 70 a few fewer, with more room held at insert. With a
 * vacuum after each pull the table settles at the same size at either
 * fillfactor, because the rows spread out as they are rewritten.
 *
 * SET (fillfactor) takes SHARE UPDATE EXCLUSIVE, which no read or write
 * waits for, and rewrites nothing. An update that does not fit on its page
 * moves its row to a page that keeps the room free, so the table settles
 * into it as pulls write it.
 */
export class SetKubernetesInventoryFillfactor1809188470000
  implements MigrationInterface
{
  public name: string = "SetKubernetesInventoryFillfactor1809188470000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" SET (fillfactor = 80)`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesContainer" SET (fillfactor = 80)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesContainer" RESET (fillfactor)`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" RESET (fillfactor)`,
    );
  }
}
