import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered after the last registered migration.
 *
 * The master admins' switch that makes two-factor authentication a
 * condition of signing in as a master admin (#13125,
 * GlobalConfig.requireTwoFactorAuthForMasterAdmins): false - not required -
 * for the server that exists too, as before. A nullable column with a
 * constant default is added without rewriting the table.
 */
export class AddGlobalConfigRequireTwoFactorAuthForMasterAdmins1809342000000
  implements MigrationInterface
{
  public name: string =
    "AddGlobalConfigRequireTwoFactorAuthForMasterAdmins1809342000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "requireTwoFactorAuthForMasterAdmins" boolean DEFAULT false`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "requireTwoFactorAuthForMasterAdmins"`,
    );
  }
}
