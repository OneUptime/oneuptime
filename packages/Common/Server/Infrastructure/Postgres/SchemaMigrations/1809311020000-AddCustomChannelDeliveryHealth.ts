import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * renumbered.
 *
 * How the pages sent through each custom notification channel went
 * (#12943): a JSON column with no default, which Postgres adds without
 * rewriting the table.
 */
export class AddCustomChannelDeliveryHealth1809311020000
  implements MigrationInterface
{
  public name: string = "AddCustomChannelDeliveryHealth1809311020000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "deliveryHealth" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "deliveryHealth"`,
    );
  }
}
