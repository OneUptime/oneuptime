import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Writing a postmortem together (#12070): the live document each incident's
 * postmortem is written in (IncidentPostmortemDocument, server-only), the
 * comments on it (IncidentPostmortemComment) and its earlier versions
 * (IncidentPostmortemVersion). Three new tables, empty when their keys and
 * indexes are made, so nothing here waits on a table that holds rows.
 */

export class AddCollaborativePostmortems1809188420000
  implements MigrationInterface
{
  public name: string = "AddCollaborativePostmortems1809188420000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "IncidentPostmortemDocument" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "incidentId" uuid NOT NULL, "state" text NOT NULL, "writtenMarkdown" text, "isWriteBackPending" boolean NOT NULL DEFAULT false, "lastEditedAt" TIMESTAMP WITH TIME ZONE, "lastEditedByUserId" uuid, "editingStartedAt" TIMESTAMP WITH TIME ZONE, "editingStartedMarkdown" text, "editingUserIds" jsonb, "mentionedUserIds" jsonb, CONSTRAINT "PK_c32b00c223d816175eed7edeb92" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4e2a9ad1a4cca6ed8429797f32" ON "IncidentPostmortemDocument" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fe7ac8aaff7ceeda75548dce2a" ON "IncidentPostmortemDocument" ("lastEditedAt") WHERE "isWriteBackPending" = true OR "editingStartedAt" IS NOT NULL`,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_916950d6b2bf0ad18593417742" ON "IncidentPostmortemDocument" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "IncidentPostmortemComment" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "incidentId" uuid NOT NULL, "threadId" uuid, "note" text NOT NULL, "quotedText" text, "mentionedUserIds" jsonb, "isResolved" boolean NOT NULL DEFAULT false, "resolvedAt" TIMESTAMP WITH TIME ZONE, "resolvedByUserId" uuid, "editedAt" TIMESTAMP WITH TIME ZONE, "notifiedUserIds" jsonb, "isMentionNotificationPending" boolean NOT NULL DEFAULT false, "createdByUserId" uuid, CONSTRAINT "PK_d2e40b27a98d3ce354ab65a2036" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_51194fd0c6479e18e5f7df1d01" ON "IncidentPostmortemComment" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c7d31905a3916c8bf3ccdfdae7" ON "IncidentPostmortemComment" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_53488e364d8761cdee672e7196" ON "IncidentPostmortemComment" ("threadId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ff53910be45693a1a2d74b53c7" ON "IncidentPostmortemComment" ("createdAt") WHERE "isMentionNotificationPending" = true`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e03008c1bc3529b0d50835bbaf" ON "IncidentPostmortemComment" ("incidentId", "createdAt") `,
    );
    await queryRunner.query(
      `CREATE TABLE "IncidentPostmortemVersion" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "incidentId" uuid NOT NULL, "markdown" text, "name" character varying(100), "kind" character varying(100) NOT NULL DEFAULT 'Saved', "editorUserIds" jsonb, "createdByUserId" uuid, CONSTRAINT "PK_ba100db8f0243ba31c06c78a7d4" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d4823fbbae6840611e3b460cab" ON "IncidentPostmortemVersion" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e1311a9a949eaa4d6ee8b7323d" ON "IncidentPostmortemVersion" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cb2a681cb41bc807d204d1e8ab" ON "IncidentPostmortemVersion" ("incidentId", "createdAt") `,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" ADD CONSTRAINT "FK_4e2a9ad1a4cca6ed8429797f32d" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" ADD CONSTRAINT "FK_916950d6b2bf0ad185934177423" FOREIGN KEY ("incidentId") REFERENCES "Incident"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" ADD CONSTRAINT "FK_234352fa9e8eee2244081f61a4f" FOREIGN KEY ("lastEditedByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" ADD CONSTRAINT "FK_51194fd0c6479e18e5f7df1d01c" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" ADD CONSTRAINT "FK_c7d31905a3916c8bf3ccdfdae7f" FOREIGN KEY ("incidentId") REFERENCES "Incident"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" ADD CONSTRAINT "FK_53488e364d8761cdee672e7196d" FOREIGN KEY ("threadId") REFERENCES "IncidentPostmortemComment"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" ADD CONSTRAINT "FK_318351e5fd86fe9305aea1cb386" FOREIGN KEY ("resolvedByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" ADD CONSTRAINT "FK_18d8ec24894bd5dc0c671a0acb2" FOREIGN KEY ("createdByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemVersion" ADD CONSTRAINT "FK_d4823fbbae6840611e3b460cabe" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemVersion" ADD CONSTRAINT "FK_e1311a9a949eaa4d6ee8b7323d0" FOREIGN KEY ("incidentId") REFERENCES "Incident"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemVersion" ADD CONSTRAINT "FK_86dff2db217c585944835653ff6" FOREIGN KEY ("createdByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemVersion" DROP CONSTRAINT "FK_86dff2db217c585944835653ff6"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemVersion" DROP CONSTRAINT "FK_e1311a9a949eaa4d6ee8b7323d0"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemVersion" DROP CONSTRAINT "FK_d4823fbbae6840611e3b460cabe"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" DROP CONSTRAINT "FK_18d8ec24894bd5dc0c671a0acb2"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" DROP CONSTRAINT "FK_318351e5fd86fe9305aea1cb386"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" DROP CONSTRAINT "FK_53488e364d8761cdee672e7196d"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" DROP CONSTRAINT "FK_c7d31905a3916c8bf3ccdfdae7f"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemComment" DROP CONSTRAINT "FK_51194fd0c6479e18e5f7df1d01c"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" DROP CONSTRAINT "FK_234352fa9e8eee2244081f61a4f"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" DROP CONSTRAINT "FK_916950d6b2bf0ad185934177423"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" DROP CONSTRAINT "FK_4e2a9ad1a4cca6ed8429797f32d"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_cb2a681cb41bc807d204d1e8ab"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e1311a9a949eaa4d6ee8b7323d"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_d4823fbbae6840611e3b460cab"`,
    );
    await queryRunner.query(`DROP TABLE "IncidentPostmortemVersion"`);
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e03008c1bc3529b0d50835bbaf"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ff53910be45693a1a2d74b53c7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_53488e364d8761cdee672e7196"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_c7d31905a3916c8bf3ccdfdae7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_51194fd0c6479e18e5f7df1d01"`,
    );
    await queryRunner.query(`DROP TABLE "IncidentPostmortemComment"`);
    await queryRunner.query(
      `DROP INDEX "public"."IDX_916950d6b2bf0ad18593417742"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_fe7ac8aaff7ceeda75548dce2a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4e2a9ad1a4cca6ed8429797f32"`,
    );
    await queryRunner.query(`DROP TABLE "IncidentPostmortemDocument"`);
  }
}
