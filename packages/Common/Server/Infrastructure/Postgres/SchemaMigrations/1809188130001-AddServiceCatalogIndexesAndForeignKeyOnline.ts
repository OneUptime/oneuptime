import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Companion to AddServiceCatalogMetadataAndCustomFields1809188130000: builds
 * the new indexes and foreign key on the existing "Service" table online so
 * OTel ingest and UI reads/writes never block while they build.
 *
 * - IDX_6521717b455ab1316b4d419deb + FK_6521717b455ab1316b4d419debf:
 *   TypeORM's own names for defaultOnCallDutyPolicyId -> OnCallDutyPolicy._id
 *   (ON DELETE SET NULL). Every existing row's column is null, so validation
 *   finds nothing to refuse.
 * - IDX_SERVICE_PROJECT_LOWER_TELEMETRY_NAME: partial unique case-insensitive
 *   index over (projectId, LOWER(telemetryServiceName)) for active rows with a
 *   telemetry match key, serving the hot OTLP resolution lookup after display
 *   names are decoupled from service.name (#11677).
 *
 * Safe to re-run after an interrupted run: any valid index or validated key is
 * left as it is.
 */
export class AddServiceCatalogIndexesAndForeignKeyOnline1809188130001
  implements MigrationInterface
{
  public name: string =
    "AddServiceCatalogIndexesAndForeignKeyOnline1809188130001";

  // CREATE INDEX CONCURRENTLY and VALIDATE CONSTRAINT run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_6521717b455ab1316b4d419deb" ON "Service" ("defaultOnCallDutyPolicyId") `,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "Service" ADD CONSTRAINT "FK_6521717b455ab1316b4d419debf" FOREIGN KEY ("defaultOnCallDutyPolicyId") REFERENCES "OnCallDutyPolicy"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE UNIQUE INDEX "IDX_SERVICE_PROJECT_LOWER_TELEMETRY_NAME" ON "Service" ("projectId", LOWER("telemetryServiceName")) WHERE "telemetryServiceName" IS NOT NULL AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_SERVICE_PROJECT_LOWER_TELEMETRY_NAME"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Service" DROP CONSTRAINT "FK_6521717b455ab1316b4d419debf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6521717b455ab1316b4d419deb"`,
    );
  }
}
