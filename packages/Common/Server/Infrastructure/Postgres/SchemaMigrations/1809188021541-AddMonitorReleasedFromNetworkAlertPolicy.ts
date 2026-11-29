import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Monitor "releasedFromNetworkAlertPolicyId" (issue #11541): the network
 * alert policy that let a monitor go when a person moved it to another
 * template or unlinked it, so the policy gives its device no second monitor
 * whatever template it was created from - one a person moved while the
 * policy's own move to another template was still running named the
 * template the policy left. A nullable column with no default and no index
 * or key: added without rewriting a row or blocking a write, and empty on
 * every existing monitor, whose template it was created from still answers
 * for it as before.
 */
export class AddMonitorReleasedFromNetworkAlertPolicy1809188021541
  implements MigrationInterface
{
  public name: string = "AddMonitorReleasedFromNetworkAlertPolicy1809188021541";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Monitor" ADD "releasedFromNetworkAlertPolicyId" uuid`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Monitor" DROP COLUMN "releasedFromNetworkAlertPolicyId"`,
    );
  }
}
