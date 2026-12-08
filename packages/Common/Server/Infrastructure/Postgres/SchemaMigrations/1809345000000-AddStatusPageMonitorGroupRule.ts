import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Status page monitor group rules (#13167): a rule that adds every monitor
 * group it matches, by name pattern or labels, to a status page group, as a
 * monitor rule adds monitors. Generated with npm run
 * generate-postgres-migration. The new "StatusPageResource" column's index
 * and foreign key are in AddStatusPageMonitorGroupRuleResourceIndexAndKey
 * 1809345010000, built online: every status page's resources are in that
 * table, and every page view reads it.
 */
export class AddStatusPageMonitorGroupRule1809345000000
  implements MigrationInterface
{
  public name: string = "AddStatusPageMonitorGroupRule1809345000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "StatusPageMonitorGroupRule" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "criteria" jsonb, "emptiedLimits" jsonb, "projectId" uuid NOT NULL, "statusPageId" uuid NOT NULL, "name" character varying(100) NOT NULL, "description" character varying(500), "isEnabled" boolean NOT NULL DEFAULT true, "monitorGroupNamePattern" character varying(500), "statusPageGroupId" uuid, "showCurrentStatus" boolean NOT NULL DEFAULT true, "showUptimePercent" boolean NOT NULL DEFAULT true, "uptimePercentPrecision" character varying, "showStatusHistoryChart" boolean NOT NULL DEFAULT true, "createdByUserId" uuid, CONSTRAINT "PK_f09cdf28f7d48e9145c618d1b82" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4e1e6bc9a1f2be3498e81e39a8" ON "StatusPageMonitorGroupRule" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_99f8b1a709212c15806a94b87c" ON "StatusPageMonitorGroupRule" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_264f156a5063de531ccc0657fe" ON "StatusPageMonitorGroupRule" ("name") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_81735233ddc4793e86b91ae74e" ON "StatusPageMonitorGroupRule" ("isEnabled") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e7a78a85cf60921165bd70b339" ON "StatusPageMonitorGroupRule" ("statusPageGroupId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "StatusPageMonitorGroupRuleMonitorGroupLabel" ("statusPageMonitorGroupRuleId" uuid NOT NULL, "labelId" uuid NOT NULL, CONSTRAINT "PK_f89638188306b281fadb6229364" PRIMARY KEY ("statusPageMonitorGroupRuleId", "labelId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_daad1ffe14122156cd3cc5cf5e" ON "StatusPageMonitorGroupRuleMonitorGroupLabel" ("statusPageMonitorGroupRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_11e4dc28c57426291e7658d8c8" ON "StatusPageMonitorGroupRuleMonitorGroupLabel" ("labelId") `,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageResource" ADD "statusPageMonitorGroupRuleId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRule" ADD CONSTRAINT "FK_4e1e6bc9a1f2be3498e81e39a86" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRule" ADD CONSTRAINT "FK_99f8b1a709212c15806a94b87c9" FOREIGN KEY ("statusPageId") REFERENCES "StatusPage"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRule" ADD CONSTRAINT "FK_e7a78a85cf60921165bd70b3394" FOREIGN KEY ("statusPageGroupId") REFERENCES "StatusPageGroup"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRuleMonitorGroupLabel" ADD CONSTRAINT "FK_daad1ffe14122156cd3cc5cf5ea" FOREIGN KEY ("statusPageMonitorGroupRuleId") REFERENCES "StatusPageMonitorGroupRule"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRuleMonitorGroupLabel" ADD CONSTRAINT "FK_11e4dc28c57426291e7658d8c83" FOREIGN KEY ("labelId") REFERENCES "Label"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRuleMonitorGroupLabel" DROP CONSTRAINT "FK_11e4dc28c57426291e7658d8c83"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRuleMonitorGroupLabel" DROP CONSTRAINT "FK_daad1ffe14122156cd3cc5cf5ea"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRule" DROP CONSTRAINT "FK_e7a78a85cf60921165bd70b3394"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRule" DROP CONSTRAINT "FK_99f8b1a709212c15806a94b87c9"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageMonitorGroupRule" DROP CONSTRAINT "FK_4e1e6bc9a1f2be3498e81e39a86"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageResource" DROP COLUMN "statusPageMonitorGroupRuleId"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_11e4dc28c57426291e7658d8c8"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_daad1ffe14122156cd3cc5cf5e"`,
    );
    await queryRunner.query(
      `DROP TABLE "StatusPageMonitorGroupRuleMonitorGroupLabel"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e7a78a85cf60921165bd70b339"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_81735233ddc4793e86b91ae74e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_264f156a5063de531ccc0657fe"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_99f8b1a709212c15806a94b87c"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4e1e6bc9a1f2be3498e81e39a8"`,
    );
    await queryRunner.query(`DROP TABLE "StatusPageMonitorGroupRule"`);
  }
}
