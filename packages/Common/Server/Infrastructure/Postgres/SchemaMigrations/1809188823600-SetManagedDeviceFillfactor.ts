import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Written by hand: TypeORM does not model a table's storage parameters, so
 * there is nothing to generate, and nothing for the schema drift check to
 * compare (Docs/migrations/README.md, "Storage parameters").
 *
 * Keeps half of every page of "ManagedDevice" free when rows are placed on
 * it, so a read's update of a device finds room for the new version on the
 * device's own page. Only an update that stays on its page can be HOT: it
 * writes no index entry, and the next update of the page reclaims the old
 * version instead of leaving it for vacuum.
 *
 * Every read of a device management connection moves the check-in of each
 * device that checked in since the last read - on Esper, every Android
 * device in service, every 15 minutes - and with it the battery, the memory
 * and the service's state. No index on the table names any of them since
 * the migration before this one,
 * DropManagedDeviceLastCheckInAtIndex1809188823590, so each such update can
 * be HOT if its page has room (#12359). A read writes its devices 500 to a
 * statement, in the order the service listed them, which is the order the
 * first read inserted them in: one statement rewrites every row on each page
 * it touches, and a row's old version keeps its space until the statement
 * commits. So each page needs room for a second version of every row on it:
 * half the page.
 *
 * Measured on 20,000 devices that all checked in at every read, written 500
 * to a statement, each statement its own transaction, 16 reads:
 *
 * | Fillfactor | lastCheckInAt indexed | HOT at reads 1, 2, 4, 8, 16 (pruning only) | Heap after 16 reads: pruning only, vacuum after each read |
 * |------------|-----------------------|--------------------------------------------|------------------------------------------------------------|
 * | 100        | yes (before)          | 0%, 0%, 0%, 0%, 0%                          | 254 MB, 31 MB                                              |
 * | 100        | no                    | 0.5%, 0.9%, 1.4%, 2.4%, 5.2%                | 254 MB, 31 MB                                              |
 * | 80         | no                    | 27%, 47%, 67%, 87%, 99.8%                   | 70 MB, 34 MB                                               |
 * | 70         | no                    | 45%, 70%, 87%, 98%, 100%                    | 49 MB, 35 MB                                               |
 * | 60         | no                    | 70%, 91%, 98%, 100%, 100%                   | 37 MB, 34 MB                                               |
 * | 50         | no                    | 100% from the first read                    | 31 MB, 31 MB                                               |
 *
 * The indexes came to 19 MB before, and 3.6 MB at 50, without a vacuum.
 * With a vacuum after each read the heap settles at about the same size at
 * every fillfactor, because a read needs the room for its second versions
 * either way: at 100 the rows spread out over new pages as they are
 * rewritten. At 50 the room is there from the first read, so the rows stay
 * where the insert put them. ManagedDeviceWritesPostgres measures it on a
 * smaller fleet (2,000 devices, four reads): every update HOT but 3 of the
 * third read's, against none with the index and under 2% at 100.
 *
 * SET (fillfactor) takes SHARE UPDATE EXCLUSIVE, which no read or write
 * waits for, and rewrites nothing: an update that does not fit on its page
 * moves its row to a page that keeps the room free, so the table settles
 * into it as reads write it.
 */
export class SetManagedDeviceFillfactor1809188823600
  implements MigrationInterface
{
  public name: string = "SetManagedDeviceFillfactor1809188823600";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ManagedDevice" SET (fillfactor = 50)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "ManagedDevice" RESET (fillfactor)`);
  }
}
