import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered in
 * this change's block.
 *
 * The runs of the migrations (#12883): what the migrate Job, or a process
 * that migrates as it starts, is applying - the release, the step, the
 * migration and its place - with a heartbeat every 15 seconds, and how the
 * run ended (MigrationRunRecorder). During a Kubernetes upgrade the old
 * release's pods read the latest runs, by "startedAt", to say how far the
 * new release's migrations are. The table starts empty, so its index is
 * built with it.
 */
export class AddMigrationRun1809270000000 implements MigrationInterface {
  public name: string = "AddMigrationRun1809270000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "MigrationRun" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "appVersion" character varying(100) NOT NULL, "runner" character varying(100) NOT NULL, "hostName" character varying(100), "status" character varying(100) NOT NULL, "phase" character varying(100), "migrationName" character varying(500), "migrationIndex" integer, "migrationTotal" integer, "errorMessage" text, "startedAt" TIMESTAMP WITH TIME ZONE NOT NULL, "heartbeatAt" TIMESTAMP WITH TIME ZONE NOT NULL, "migrationStartedAt" TIMESTAMP WITH TIME ZONE, "finishedAt" TIMESTAMP WITH TIME ZONE, CONSTRAINT "PK_dd65c4e7a940da3c9cc465fe04f" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0111e234699ba4f6dc1847af9a" ON "MigrationRun" ("startedAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0111e234699ba4f6dc1847af9a"`,
    );
    await queryRunner.query(`DROP TABLE "MigrationRun"`);
  }
}
