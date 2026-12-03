import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12359) after
 * the ManagedDevice model's "lastCheckInAt" lost its index.
 *
 * Every read of a device management connection moves "lastCheckInAt" on
 * each device that checked in since the last read - on Esper, every
 * Android device in service, every 15 minutes - and an update that changes
 * a column any index names cannot be HOT: it writes an entry into every
 * one of the table's seven indexes and leaves a dead one in each for
 * vacuum. Without it, a read's update of a device - its check-in, battery,
 * memory and service state, none of which an index names then - can be
 * HOT, given room on the device's page, which the next migration,
 * SetManagedDeviceFillfactor1809188823600, keeps. Nothing reads devices in
 * its order but a person sorting their project's list by it, which reads
 * the project's devices by ("projectId", "removedAt") and sorts them.
 *
 * Online, outside a transaction: reads write the table all the time. Safe
 * to run again after a stop part way.
 */
export class DropManagedDeviceLastCheckInAtIndex1809188823590
  implements MigrationInterface
{
  public name: string = "DropManagedDeviceLastCheckInAtIndex1809188823590";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5e1a6c8b691bbf808e465449e3"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so the build
   * is a plain one.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_5e1a6c8b691bbf808e465449e3" ON "ManagedDevice" ("lastCheckInAt") `,
    );
  }
}
