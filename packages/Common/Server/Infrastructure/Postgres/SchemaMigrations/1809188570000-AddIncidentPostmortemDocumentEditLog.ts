import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The edit log of a postmortem written together (#12174): each edit is
 * added to IncidentPostmortemDocumentEdit as it is made, instead of being
 * merged into the whole document and written back with it, and the counts
 * the document's size is held to are kept on IncidentPostmortemDocument.
 * The table is new, so it is empty when its keys and indexes are made; the
 * two columns have constant defaults, which add no rewrite of the table.
 */

export class AddIncidentPostmortemDocumentEditLog1809188570000
  implements MigrationInterface
{
  public name: string = "AddIncidentPostmortemDocumentEditLog1809188570000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "IncidentPostmortemDocumentEdit" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "incidentId" uuid NOT NULL, "yjsUpdate" bytea NOT NULL, CONSTRAINT "PK_7874eaa6f638ecd070d4b8b20f4" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_38a42decbe1dddb3ea013bb1d4" ON "IncidentPostmortemDocumentEdit" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f5653b2307d0e4a8e389943ec5" ON "IncidentPostmortemDocumentEdit" ("incidentId") `,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" ADD "pendingEditCount" integer NOT NULL DEFAULT '0'`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" ADD "pendingEditBytes" integer NOT NULL DEFAULT '0'`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocumentEdit" ADD CONSTRAINT "FK_38a42decbe1dddb3ea013bb1d45" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocumentEdit" ADD CONSTRAINT "FK_f5653b2307d0e4a8e389943ec56" FOREIGN KEY ("incidentId") REFERENCES "Incident"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocumentEdit" DROP CONSTRAINT "FK_f5653b2307d0e4a8e389943ec56"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocumentEdit" DROP CONSTRAINT "FK_38a42decbe1dddb3ea013bb1d45"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" DROP COLUMN "pendingEditBytes"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" DROP COLUMN "pendingEditCount"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f5653b2307d0e4a8e389943ec5"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_38a42decbe1dddb3ea013bb1d4"`,
    );
    await queryRunner.query(`DROP TABLE "IncidentPostmortemDocumentEdit"`);
  }
}
