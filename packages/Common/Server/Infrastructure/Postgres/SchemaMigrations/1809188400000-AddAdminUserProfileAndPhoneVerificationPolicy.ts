import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated against the migrated schema and numbered after the last registered
 * migration (1809188300000).
 *
 * Adds provenance columns (`isCompanyPhoneNumberAddedByAdmin` on User,
 * `isAddedByAdmin` on UserCall/UserEmail/UserSMS/UserWhatsApp) and the
 * self-hosted opt-in verification policy column
 * (`allowUnverifiedAdminPhoneNotifications` on GlobalConfig). Every column is a
 * NOT NULL boolean with constant DEFAULT false (metadata-only in Postgres 11+,
 * no table rewrite).
 */
export class AddAdminUserProfileAndPhoneVerificationPolicy1809188400000
  implements MigrationInterface
{
  public name: string =
    "AddAdminUserProfileAndPhoneVerificationPolicy1809188400000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "User" ADD "isCompanyPhoneNumberAddedByAdmin" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserCall" ADD "isAddedByAdmin" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserEmail" ADD "isAddedByAdmin" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserSMS" ADD "isAddedByAdmin" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserWhatsApp" ADD "isAddedByAdmin" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "allowUnverifiedAdminPhoneNotifications" boolean NOT NULL DEFAULT false`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "allowUnverifiedAdminPhoneNotifications"`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserWhatsApp" DROP COLUMN "isAddedByAdmin"`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserSMS" DROP COLUMN "isAddedByAdmin"`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserEmail" DROP COLUMN "isAddedByAdmin"`,
    );
    await queryRunner.query(
      `ALTER TABLE "UserCall" DROP COLUMN "isAddedByAdmin"`,
    );
    await queryRunner.query(
      `ALTER TABLE "User" DROP COLUMN "isCompanyPhoneNumberAddedByAdmin"`,
    );
  }
}
