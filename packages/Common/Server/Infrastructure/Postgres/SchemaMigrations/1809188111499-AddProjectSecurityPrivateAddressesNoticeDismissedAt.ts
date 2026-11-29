import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Numbered after the last registered migration.
 *
 * Project.securityPrivateAddressesNoticeDismissedAt (#11499): when someone
 * put away the notice that the project still trusts every private address
 * as a proxy. A project from before #11389 keeps Private Addresses on, and
 * Security Events' Overview tells the ones who may change it what that
 * risks, once, until it is off or someone dismisses the notice. Unset for
 * every project there is: nobody has seen it yet. A nullable column with no
 * default: Postgres adds it without rewriting a row of "Project", so the
 * lock lasts an instant (Docs/migrations/README.md).
 */
export class AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499
  implements MigrationInterface
{
  public name: string =
    "AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "securityPrivateAddressesNoticeDismissedAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "securityPrivateAddressesNoticeDismissedAt"`,
    );
  }
}
