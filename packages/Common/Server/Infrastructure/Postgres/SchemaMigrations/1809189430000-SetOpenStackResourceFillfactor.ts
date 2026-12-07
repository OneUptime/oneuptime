import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Written by hand: TypeORM does not model a table's storage parameters, so
 * there is nothing to generate, and nothing for the schema drift check to
 * compare (Docs/migrations/README.md, "Storage parameters").
 *
 * Keeps half of every page of "OpenStackResource" free when rows are placed
 * on it, so a scrape's touch of a part finds room for the new version on the
 * part's own page. Only an update that stays on its page can be HOT: it
 * writes no index entry, and the next update of the page reclaims the old
 * version instead of leaving it for vacuum.
 *
 * A scrape touches every part it still sees at least every five minutes
 * (OpenStackResourceService.bulkUpsert), and since the migration before this
 * one, DropOpenStackResourceLastSeenIndex1809189420000, no index of the table
 * names lastSeenAt, so a touch that changes nothing else can be HOT if its
 * page has room (#12217). A scrape writes its parts 500 to a statement, in
 * the order of their kind and ID, which is the order the first scrape
 * inserted them in: one statement rewrites every row on each page it
 * touches, and a row's old version keeps its space until the statement
 * commits. So each page needs room for a second version of every row on it:
 * half the page, as ManagedDevice's (SetManagedDeviceFillfactor1809188823600).
 *
 * Measured with the service's own upsert, lastSeenAt in no index, a cloud of
 * 300 or 3,000 instances and its Nova API row, every part touched by each of
 * 20 scrapes:
 *
 * | Fillfactor | HOT at scrapes 1, 5, 10, 20, of 3,001 (pruning only) | Heap after 20 scrapes, pages of 3,001 parts: pruning only, vacuum after each |
 * |------------|-----------------------------------------------------|---------------------------------------------------------------------------|
 * | 100        | 6, 132, 311, 676                                     | 2,256, 240                                                                |
 * | 90         | 293, 1,232, 2,040, 2,852                             | 1,089, 250                                                                |
 * | 80         | 751, 2,380, 2,953, 3,001                             | 536, 264                                                                  |
 * | 70         | 1,192, 2,808, 3,001, 3,001                           | 400, 272                                                                  |
 * | 60         | 2,021, 3,001, 3,001, 3,001                           | 292, 266                                                                  |
 * | 50         | 3,000, 3,001, 3,001, 3,001                           | 251, 251                                                                  |
 *
 * At 100 the parts take turns between two sets of pages: with a vacuum after
 * each scrape, at most 1 of the smaller cloud's 301 touches was HOT in any
 * of the 20.
 * With a vacuum after each scrape the heap settles at about the same size at
 * every fillfactor, because a scrape needs the room for its second versions
 * either way. At 50 the room is there from the first scrape, so the parts
 * stay where the insert put them and the table never takes the detour.
 *
 * InventoryItem and InventoryItemRelationship keep the default: the entity
 * registry bumps each row in a statement of its own, so the page is pruned
 * between them, and the bumps are HOT at the default fillfactor once a page
 * has been through it once (InventoryLastSeenWritesPostgres).
 *
 * SET (fillfactor) takes SHARE UPDATE EXCLUSIVE, which no read or write
 * waits for, and rewrites nothing: an update that does not fit on its page
 * moves its row to a page that keeps the room free, so the table settles
 * into it as scrapes write it.
 */
export class SetOpenStackResourceFillfactor1809189430000
  implements MigrationInterface
{
  public name: string = "SetOpenStackResourceFillfactor1809189430000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "OpenStackResource" SET (fillfactor = 50)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "OpenStackResource" RESET (fillfactor)`,
    );
  }
}
