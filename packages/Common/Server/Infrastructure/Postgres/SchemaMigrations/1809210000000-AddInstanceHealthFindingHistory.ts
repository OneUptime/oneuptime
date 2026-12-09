import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The history of OneUptime Health (#12786): each period of each finding
 * (InstanceHealthFindingPeriod), at most one of a key open at a time, and
 * each check the Workers ran (InstanceHealthCheckRun). Both tables are new,
 * so their indexes are built on empty tables, inside the migration.
 */
export class AddInstanceHealthFindingHistory1809210000000
  implements MigrationInterface
{
  public name: string = "AddInstanceHealthFindingHistory1809210000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "InstanceHealthFindingPeriod" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "findingKey" character varying(500) NOT NULL, "findingId" character varying(500) NOT NULL, "level" character varying(100) NOT NULL, "lastLevel" character varying(100) NOT NULL, "openedAt" TIMESTAMP WITH TIME ZONE NOT NULL, "lastSeenAt" TIMESTAMP WITH TIME ZONE NOT NULL, "clearedAt" TIMESTAMP WITH TIME ZONE, "closedAt" TIMESTAMP WITH TIME ZONE, "checkCount" integer NOT NULL DEFAULT '1', "clearCheckCount" integer NOT NULL DEFAULT '0', "worstFinding" jsonb NOT NULL, "lastFinding" jsonb NOT NULL, CONSTRAINT "PK_2ac12a7519cfb4922541270158f" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bc55d521e1bd072ad220ef9baf" ON "InstanceHealthFindingPeriod" ("closedAt") `,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_instance_health_finding_period_open_key" ON "InstanceHealthFindingPeriod" ("findingKey") WHERE "closedAt" IS NULL AND "deletedAt" IS NULL`,
    );
    await queryRunner.query(
      `CREATE TABLE "InstanceHealthCheckRun" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "checkedAt" TIMESTAMP WITH TIME ZONE NOT NULL, "fixCount" integer NOT NULL DEFAULT '0', "warnCount" integer NOT NULL DEFAULT '0', "isComplete" boolean NOT NULL DEFAULT true, CONSTRAINT "PK_b396cefecebc0d79647d742278d" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_08c87f3ed986fe3adec3aadf10" ON "InstanceHealthCheckRun" ("checkedAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_08c87f3ed986fe3adec3aadf10"`,
    );
    await queryRunner.query(`DROP TABLE "InstanceHealthCheckRun"`);
    await queryRunner.query(
      `DROP INDEX "public"."IDX_instance_health_finding_period_open_key"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bc55d521e1bd072ad220ef9baf"`,
    );
    await queryRunner.query(`DROP TABLE "InstanceHealthFindingPeriod"`);
  }
}
