import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * renumbered.
 *
 * Where OneUptime's alerts about this server go beside the master admins
 * (#12789): the Outage Notifications card's alert destinations - webhooks,
 * Slack, Microsoft Teams, PagerDuty, Opsgenie and OneUptime projects -
 * kept encrypted as one text column on the one settings row, with no
 * default, which Postgres adds without rewriting the table. Null reads as
 * none.
 */
export class AddServerAlertDestinations1809212000000
  implements MigrationInterface
{
  public name: string = "AddServerAlertDestinations1809212000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "serverAlertDestinations" text`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "serverAlertDestinations"`,
    );
  }
}
