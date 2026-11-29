import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Adds the ServiceCustomField table and Service catalog metadata / custom
 * field columns (#11677):
 *   - telemetryServiceName: OTel `service.name` match key, decoupled from the
 *     human-facing Display Name so renaming a service never spawns a duplicate
 *     row on ingest.
 *   - serviceTier, lifecycle, repositoryUrl, runbookUrl,
 *     defaultOnCallDutyPolicyId, customFields: service catalog metadata so the
 *     canonical Service view holds everything previously split across
 *     Inventory.
 *
 * Indexes and foreign keys on the existing "Service" table live in the
 * following online-DDL migration (1809188140001) so they do not block writes
 * during deploy.
 */
export class AddServiceCatalogMetadataAndCustomFields1809188140000
  implements MigrationInterface
{
  public name: string = "AddServiceCatalogMetadataAndCustomFields1809188140000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "ServiceCustomField" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "name" character varying(100) NOT NULL, "description" character varying(500), "customFieldType" character varying(100), "dropdownOptions" text, "mapFromResourceType" character varying(100), "mapFromCustomFieldName" character varying(100), "createdByUserId" uuid, CONSTRAINT "PK_7442c0b2b015e0b5f63cf3807be" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a88908b893aeddc3c2cc69377f" ON "ServiceCustomField" ("projectId") `,
    );
    await queryRunner.query(
      `ALTER TABLE "ServiceCustomField" ADD CONSTRAINT "FK_a88908b893aeddc3c2cc69377fe" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "ServiceCustomField" ADD CONSTRAINT "FK_bf26842de0f43b3b7109020eb55" FOREIGN KEY ("createdByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "Service" ADD "telemetryServiceName" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "Service" ADD "serviceTier" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "Service" ADD "lifecycle" character varying(100)`,
    );
    await queryRunner.query(`ALTER TABLE "Service" ADD "repositoryUrl" text`);
    await queryRunner.query(`ALTER TABLE "Service" ADD "runbookUrl" text`);
    await queryRunner.query(
      `ALTER TABLE "Service" ADD "defaultOnCallDutyPolicyId" uuid`,
    );
    await queryRunner.query(`ALTER TABLE "Service" ADD "customFields" jsonb`);
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "Service" DROP COLUMN "customFields"`);
    await queryRunner.query(
      `ALTER TABLE "Service" DROP COLUMN "defaultOnCallDutyPolicyId"`,
    );
    await queryRunner.query(`ALTER TABLE "Service" DROP COLUMN "runbookUrl"`);
    await queryRunner.query(
      `ALTER TABLE "Service" DROP COLUMN "repositoryUrl"`,
    );
    await queryRunner.query(`ALTER TABLE "Service" DROP COLUMN "lifecycle"`);
    await queryRunner.query(`ALTER TABLE "Service" DROP COLUMN "serviceTier"`);
    await queryRunner.query(
      `ALTER TABLE "Service" DROP COLUMN "telemetryServiceName"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ServiceCustomField" DROP CONSTRAINT "FK_bf26842de0f43b3b7109020eb55"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ServiceCustomField" DROP CONSTRAINT "FK_a88908b893aeddc3c2cc69377fe"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_a88908b893aeddc3c2cc69377f"`,
    );
    await queryRunner.query(`DROP TABLE "ServiceCustomField"`);
  }
}
