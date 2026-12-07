import { MigrationInterface, QueryRunner } from "typeorm";

export class AddMultiProviderSmsAndCall1809189550000
  implements MigrationInterface
{
  public name: string = "AddMultiProviderSmsAndCall1809189550000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" ADD "providerType" character varying(100) NOT NULL DEFAULT 'Twilio'`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" ADD "providerConfig" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" ADD "providerSecrets" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "CallLog" ADD "errorCode" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "CallLog" ADD "providerType" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "CallLog" ADD "providerCallId" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "smsProvider" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "callProvider" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "smsProviderConfig" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "smsProviderSecrets" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "callProviderConfig" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "callProviderSecrets" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "SmsLog" ADD "providerType" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "SmsLog" ADD "providerMessageId" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "CallLog" ALTER COLUMN "fromNumber" DROP NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "CallLog" ALTER COLUMN "fromNumber" SET NOT NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "SmsLog" DROP COLUMN "providerMessageId"`,
    );
    await queryRunner.query(`ALTER TABLE "SmsLog" DROP COLUMN "providerType"`);
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "callProviderSecrets"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "callProviderConfig"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "smsProviderSecrets"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "smsProviderConfig"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "callProvider"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "smsProvider"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CallLog" DROP COLUMN "providerCallId"`,
    );
    await queryRunner.query(`ALTER TABLE "CallLog" DROP COLUMN "providerType"`);
    await queryRunner.query(`ALTER TABLE "CallLog" DROP COLUMN "errorCode"`);
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" DROP COLUMN "providerSecrets"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" DROP COLUMN "providerConfig"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" DROP COLUMN "providerType"`,
    );
  }
}
