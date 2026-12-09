import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered in
 * this change's block.
 *
 * How close the server was to each of its limits, an hour at a time
 * (#12799): the Workers' capacity job keeps one row a limit an hour for
 * 400 days ("InstanceCapacitySample"), which OneUptime Health > Capacity
 * draws each limit's 30-day trend from and forecasts when it runs out by.
 * The table is new, so it is empty when its index is made; the index on
 * "sampledAt" serves the trend's read, the job's look for the last hour's
 * samples and its delete of the oldest.
 */
export class AddInstanceCapacitySamples1809203010000
  implements MigrationInterface
{
  public name: string = "AddInstanceCapacitySamples1809203010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "InstanceCapacitySample" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "check" character varying(100) NOT NULL, "scope" character varying(500) NOT NULL, "value" numeric NOT NULL, "limit" numeric, "sampledAt" TIMESTAMP WITH TIME ZONE NOT NULL, CONSTRAINT "PK_845efc8a55e4e2d9eb1369a2f6c" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_92f905314fc15a1d26b9c1fe8a" ON "InstanceCapacitySample" ("sampledAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_92f905314fc15a1d26b9c1fe8a"`,
    );
    await queryRunner.query(`DROP TABLE "InstanceCapacitySample"`);
  }
}
