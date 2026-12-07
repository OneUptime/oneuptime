import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered. The index of "EmailLog"."providerMessageId" is built online,
 * in IndexEmailLogProviderMessageId1809314010000.
 *
 * What the server's mail service says later of its emails (#12950,
 * EmailEvents): the id the mail service gave each email, which its bounce,
 * complaint and delivery events name it by, and what Settings > Emails
 * checks each mail service's events with - SendGrid's verification key,
 * Mailgun's signing key, Postmark's basic auth, Resend's signing secret
 * (the secrets stored encrypted) and the Amazon SNS topics SES sends to.
 * Nullable with no default, so Postgres adds them without rewriting the
 * tables; nothing is backfilled: an email sent before keeps no id, and
 * no mail service's events are read until its settings are saved.
 */
export class AddEmailEvents1809314000000 implements MigrationInterface {
  public name: string = "AddEmailEvents1809314000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "EmailLog" ADD "providerMessageId" character varying(500)`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "sendgridEventWebhookVerificationKey" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "mailgunWebhookSigningKey" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "postmarkWebhookUsername" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "postmarkWebhookPassword" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "resendWebhookSigningSecret" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "amazonSesEventTopicArns" text`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "amazonSesEventTopicArns"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "resendWebhookSigningSecret"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "postmarkWebhookPassword"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "postmarkWebhookUsername"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "mailgunWebhookSigningKey"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "sendgridEventWebhookVerificationKey"`,
    );
    await queryRunner.query(
      `ALTER TABLE "EmailLog" DROP COLUMN "providerMessageId"`,
    );
  }
}
