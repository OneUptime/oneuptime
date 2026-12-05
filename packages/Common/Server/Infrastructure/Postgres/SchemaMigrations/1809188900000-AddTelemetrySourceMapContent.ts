import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration. The index the same model change declares
 * on "TelemetrySourceMap" is built online by the next migration
 * (AddTelemetrySourceMapContentHashIndex1809188910000).
 *
 * A source map's JSON, kept once for its service and compressed (#12293):
 * TelemetrySourceMapContent holds it under the SHA-256 that the map's row
 * now names it by (TelemetrySourceMap.contentHash). A map saved from now
 * on keeps no JSON on its own row, so "content" may be empty.
 *
 * The new table is empty, so its indexes and keys need nothing online. On
 * "TelemetrySourceMap" both statements change only the catalogue: a column
 * with no default, and a dropped NOT NULL. No row is read or rewritten.
 * Maps uploaded before keep their JSON on their rows and age out within
 * SOURCE_MAP_RETENTION_DAYS, so nothing is backfilled.
 *
 * down() first deletes the maps that hold no JSON of their own:
 * "content" cannot be NOT NULL again while they exist, and without the
 * table that holds their JSON they could resolve nothing.
 */
export class AddTelemetrySourceMapContent1809188900000
  implements MigrationInterface
{
  public name: string = "AddTelemetrySourceMapContent1809188900000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "TelemetrySourceMapContent" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "serviceId" uuid NOT NULL, "contentHash" character varying(100) NOT NULL, "sizeInBytes" integer NOT NULL, "compressedContent" bytea NOT NULL, CONSTRAINT "PK_1f1a75371f17ddd1ec9e4d852c5" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_977dd7c6c0a770a464c40fcc44" ON "TelemetrySourceMapContent" ("serviceId") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_7da4a60c1e8cdb28d576d5a6bc" ON "TelemetrySourceMapContent" ("projectId", "serviceId", "contentHash") `,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMap" ADD "contentHash" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMap" ALTER COLUMN "content" DROP NOT NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMapContent" ADD CONSTRAINT "FK_a6c6ea24d6645ffa22d2991932a" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMapContent" ADD CONSTRAINT "FK_977dd7c6c0a770a464c40fcc443" FOREIGN KEY ("serviceId") REFERENCES "Service"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMapContent" DROP CONSTRAINT "FK_977dd7c6c0a770a464c40fcc443"`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMapContent" DROP CONSTRAINT "FK_a6c6ea24d6645ffa22d2991932a"`,
    );
    await queryRunner.query(
      `DELETE FROM "TelemetrySourceMap" WHERE "content" IS NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMap" ALTER COLUMN "content" SET NOT NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetrySourceMap" DROP COLUMN "contentHash"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_7da4a60c1e8cdb28d576d5a6bc"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_977dd7c6c0a770a464c40fcc44"`,
    );
    await queryRunner.query(`DROP TABLE "TelemetrySourceMapContent"`);
  }
}
