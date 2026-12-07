import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * What changed on this server, for OneUptime Health (#12800): each process
 * that started, each version change, each save of server settings and each
 * schema migration run (InstanceChangeEvent). A change more than one
 * process may write - the first process of a new version - carries a key no
 * other row may carry. The table is new, so its indexes are built on an
 * empty table, inside the migration.
 */
export class AddInstanceChangeEvent1809210010000 implements MigrationInterface {
  public name: string = "AddInstanceChangeEvent1809210010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "InstanceChangeEvent" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "kind" character varying(100) NOT NULL, "occurredAt" TIMESTAMP WITH TIME ZONE NOT NULL, "appVersion" character varying(100), "actorUserId" uuid, "summary" character varying(500) NOT NULL, "metadata" jsonb, "dedupeKey" character varying(500), CONSTRAINT "PK_39f0cd5f877fc6b925af94cb50d" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e8aa98706ddc96fc7740e93723" ON "InstanceChangeEvent" ("occurredAt") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_instance_change_event_dedupe_key" ON "InstanceChangeEvent" ("dedupeKey") WHERE "dedupeKey" IS NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_instance_change_event_dedupe_key"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e8aa98706ddc96fc7740e93723"`,
    );
    await queryRunner.query(`DROP TABLE "InstanceChangeEvent"`);
  }
}
