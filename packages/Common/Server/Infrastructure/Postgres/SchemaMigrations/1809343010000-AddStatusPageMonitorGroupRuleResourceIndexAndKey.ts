import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration alongside
 * AddStatusPageMonitorGroupRule1809343000000, and moved into a migration of
 * its own: "StatusPageResource" holds every status page's resources and
 * every page view reads it, so the index on its new
 * "statusPageMonitorGroupRuleId" column is built online, and the foreign key
 * to "StatusPageMonitorGroupRule" is added NOT VALID and then validated,
 * without blocking reads or writes meanwhile (Docs/migrations/README.md).
 * Every existing row's column is null, so the validation finds nothing to
 * refuse. Index and key names are TypeORM's own, so the schema drift check
 * finds nothing to change. Safe to run again after a stop part way.
 */
export class AddStatusPageMonitorGroupRuleResourceIndexAndKey1809343010000
  implements MigrationInterface
{
  public name: string =
    "AddStatusPageMonitorGroupRuleResourceIndexAndKey1809343010000";

  // CREATE INDEX CONCURRENTLY and the validation run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_74a42c1d0bf5cd92234ce71d80" ON "StatusPageResource" ("statusPageMonitorGroupRuleId") `,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "StatusPageResource" ADD CONSTRAINT "FK_74a42c1d0bf5cd92234ce71d802" FOREIGN KEY ("statusPageMonitorGroupRuleId") REFERENCES "StatusPageMonitorGroupRule"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPageResource" DROP CONSTRAINT "FK_74a42c1d0bf5cd92234ce71d802"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_74a42c1d0bf5cd92234ce71d80"`,
    );
  }
}
