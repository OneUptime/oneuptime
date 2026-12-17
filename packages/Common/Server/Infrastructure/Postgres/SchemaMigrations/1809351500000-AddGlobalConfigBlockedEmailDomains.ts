import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The email domains a master admin keeps from signing up
 * (GlobalConfig.blockedEmailDomains, Server/Utils/EmailDomainBlocklist):
 * none for the server that exists. A nullable column with no default is
 * added without rewriting the table.
 *
 * Numbered between the last migration of the 18.7 release line and the
 * first one main has after it, so main's Rust migrations can bridge it by
 * this name.
 */
export class AddGlobalConfigBlockedEmailDomains1809351500000
  implements MigrationInterface
{
  public name: string = "AddGlobalConfigBlockedEmailDomains1809351500000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "blockedEmailDomains" text`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "blockedEmailDomains"`,
    );
  }
}
