import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration alongside
 * AddAlertIncidentGroupingAndAffectedResourceGrouping1809343000000, and moved
 * into a migration of its own so the partial index and foreign key on
 * "Incident" build online without blocking writers, followed by an idempotent
 * backfill of "linkedAlertCount" for incidents that already have linked alerts.
 */
export class AddAlertIncidentGroupingIndexAndKey1809343010000
  implements MigrationInterface
{
  public name: string = "AddAlertIncidentGroupingIndexAndKey1809343010000";

  // CREATE INDEX CONCURRENTLY and foreign key validation run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_699ed4e2dc875356087578a9fc" ON "Incident" ("projectId", "alertIncidentRuleId", "alertIncidentGroupingKey") WHERE "alertIncidentRuleId" IS NOT NULL AND "alertIncidentGroupingKey" IS NOT NULL AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "Incident" ADD CONSTRAINT "FK_b7e16c3fbccc7d4d286073d1855" FOREIGN KEY ("alertIncidentRuleId") REFERENCES "AlertIncidentRule"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `UPDATE "Incident" AS i SET "linkedAlertCount" = counts."cnt" FROM (SELECT "incidentId", COUNT(*)::integer AS "cnt" FROM "IncidentAlert" WHERE "deletedAt" IS NULL GROUP BY "incidentId") AS counts WHERE i."_id" = counts."incidentId" AND i."deletedAt" IS NULL AND i."linkedAlertCount" <> counts."cnt"`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP CONSTRAINT "FK_b7e16c3fbccc7d4d286073d1855"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_699ed4e2dc875356087578a9fc"`,
    );
  }
}
