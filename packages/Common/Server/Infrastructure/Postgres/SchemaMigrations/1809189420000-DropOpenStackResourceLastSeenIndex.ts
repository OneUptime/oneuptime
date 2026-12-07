import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12217) after
 * OpenStackResource.lastSeenAt lost its own index.
 *
 * An OpenStack scrape touches every part it still sees at least every five
 * minutes (OpenStackResourceService.bulkUpsert), moving lastSeenAt and
 * nothing else of a part that did not change. With lastSeenAt indexed, no
 * touch could be HOT: each wrote an entry into every one of the table's
 * eleven indexes and left a dead one in each for vacuum - for a cloud of
 * 60,000 parts, 12,000 touches and 132,000 index entries a minute, to say
 * "still here".
 *
 * Its one reader across many rows is the age-out of the parts a scrape
 * stopped listing (deleteStaleForCloud), every five minutes, whose cutoff is
 * minutes old - so a copy of lastSeenAt a day at a time, as the inventory
 * tables index, cannot serve it. It reads a cloud's parts of each service's
 * kinds by the indexes that lead with ("projectId", "openStackCloudId",
 * "kind") instead, and checks lastSeenAt on the row. Measured on a copy of
 * the table holding ten clouds (195,000 parts; the largest cloud 60,000):
 * the largest cloud's round of 26 age-out reads went from 294 buffers and
 * 4.5 ms to 28,392 buffers and 70-80 ms, every five minutes, all of them in
 * memory - while a tenth of the cloud's parts touched went from none HOT to
 * half HOT on pages left full, and all of them with the room
 * SetOpenStackResourceFillfactor1809189430000 keeps.
 *
 * Online, outside a transaction: scrapes write the table all the time. Safe
 * to run again after a stop part way.
 */
export class DropOpenStackResourceLastSeenIndex1809189420000
  implements MigrationInterface
{
  public name: string = "DropOpenStackResourceLastSeenIndex1809189420000";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_654a3245ff88260f315f75afb1"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so the build
   * is a plain one.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_654a3245ff88260f315f75afb1" ON "OpenStackResource" ("lastSeenAt") `,
    );
  }
}
