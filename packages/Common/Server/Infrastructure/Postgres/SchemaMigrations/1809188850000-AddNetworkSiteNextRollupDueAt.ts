import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration; the index the same model change declares
 * is built online by the next migration
 * (AddNetworkSiteNextRollupDueIndex1809188860000).
 *
 * When each network site's health rollup is next due with nothing to mark
 * it (#12374): NetworkSite:RecomputeStaleRollups rolls up the sites due,
 * where it used to roll every site up again ten minutes after its last
 * rollup, whether anything could have changed or not.
 *
 * NOT NULL with a default of now(), which is not volatile: Postgres keeps
 * the value in the catalogue for the rows already there and rewrites none.
 * So every site is due from the upgrade, and the sweep rolls each up once
 * more, the first runs after it, before each rollup sets the site's next.
 */
export class AddNetworkSiteNextRollupDueAt1809188850000
  implements MigrationInterface
{
  public name: string = "AddNetworkSiteNextRollupDueAt1809188850000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "NetworkSite" ADD "nextRollupDueAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now()`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "NetworkSite" DROP COLUMN "nextRollupDueAt"`,
    );
  }
}
