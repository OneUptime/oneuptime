import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * ClickHouse's disk tells the master admins it is filling on every server,
 * as the other capacity checks do (#12783): the switch on the ClickHouse
 * page of OneUptime Health (Notify on high capacity) starts on, and turns
 * the check's emails and Master Admin Alerts off.
 *
 * The default is generated. The UPDATE is written out: the server's one
 * GlobalConfig row has always held false, and nothing records whether a
 * master admin chose it or never saved the page, so every server is turned
 * on, existing ones too, and the upgrade notes say so. down() puts the
 * default back and leaves the switch as it is: which servers had it off is
 * not known, and staying told is what this is for.
 */
export const TURN_ON_CLICKHOUSE_DISK_NOTIFICATIONS_STATEMENT: string = `UPDATE "GlobalConfig" SET "clickhouseCapacityNotificationEnabled" = true WHERE "clickhouseCapacityNotificationEnabled" = false`;

export class TurnOnClickhouseDiskNotifications1809203000000
  implements MigrationInterface
{
  public name: string = "TurnOnClickhouseDiskNotifications1809203000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ALTER COLUMN "clickhouseCapacityNotificationEnabled" SET DEFAULT true`,
    );
    await queryRunner.query(TURN_ON_CLICKHOUSE_DISK_NOTIFICATIONS_STATEMENT);
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ALTER COLUMN "clickhouseCapacityNotificationEnabled" SET DEFAULT false`,
    );
  }
}
