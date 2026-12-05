import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered in
 * this change's block.
 *
 * What each ClickHouse schema sync could not do (#12891): a column whose
 * type differs from the model, a materialized view it left out or could not
 * create, and the error that stopped it, written once a sync is through
 * (ClickhouseSchemaSyncLog). The Migrations page and OneUptime Health read
 * the latest, by "syncedAt". The table starts empty, so its index is built
 * with it.
 */
export class AddClickhouseSchemaSync1809270010000
  implements MigrationInterface
{
  public name: string = "AddClickhouseSchemaSync1809270010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "ClickhouseSchemaSync" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "appVersion" character varying(100) NOT NULL, "hostName" character varying(100), "status" character varying(100) NOT NULL, "errorMessage" text, "issues" jsonb, "syncedAt" TIMESTAMP WITH TIME ZONE NOT NULL, CONSTRAINT "PK_1b144fa6fdbe64f84e8b773f270" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c7d45ae39fa274644999e58ccf" ON "ClickhouseSchemaSync" ("syncedAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c7d45ae39fa274644999e58ccf"`,
    );
    await queryRunner.query(`DROP TABLE "ClickhouseSchemaSync"`);
  }
}
