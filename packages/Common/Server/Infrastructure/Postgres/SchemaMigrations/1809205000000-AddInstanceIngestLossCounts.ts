import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * What OneUptime Health shows of each stretch of telemetry OneUptime accepted
 * and then lost (#12761): how many batches were lost in it, and how many
 * times each reason was recorded. Both empty on the stretches recorded before
 * them, which keep their times.
 */
export class AddInstanceIngestLossCounts1809205000000
  implements MigrationInterface
{
  public name: string = "AddInstanceIngestLossCounts1809205000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceIngestLossPeriod" ADD "lostBatches" bigint`,
    );
    await queryRunner.query(
      `ALTER TABLE "InstanceIngestLossPeriod" ADD "reasons" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceIngestLossPeriod" DROP COLUMN "reasons"`,
    );
    await queryRunner.query(
      `ALTER TABLE "InstanceIngestLossPeriod" DROP COLUMN "lostBatches"`,
    );
  }
}
