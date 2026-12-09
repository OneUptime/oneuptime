import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered.
 *
 * How many times an SMS, a call, a WhatsApp or Telegram message or a
 * webhook was handed to its provider (#12947): one that never reached it
 * is tried again, and its log says so. Nullable, with no default: a log
 * written before has no count, and nothing is filled in.
 */
export class AddNotificationLogAttempts1809312000000
  implements MigrationInterface
{
  public name: string = "AddNotificationLogAttempts1809312000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "CallLog" ADD "attempts" integer`);
    await queryRunner.query(`ALTER TABLE "SmsLog" ADD "attempts" integer`);
    await queryRunner.query(`ALTER TABLE "WhatsAppLog" ADD "attempts" integer`);
    await queryRunner.query(`ALTER TABLE "TelegramLog" ADD "attempts" integer`);
    await queryRunner.query(`ALTER TABLE "WebhookLog" ADD "attempts" integer`);
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "WebhookLog" DROP COLUMN "attempts"`);
    await queryRunner.query(`ALTER TABLE "TelegramLog" DROP COLUMN "attempts"`);
    await queryRunner.query(`ALTER TABLE "WhatsAppLog" DROP COLUMN "attempts"`);
    await queryRunner.query(`ALTER TABLE "SmsLog" DROP COLUMN "attempts"`);
    await queryRunner.query(`ALTER TABLE "CallLog" DROP COLUMN "attempts"`);
  }
}
