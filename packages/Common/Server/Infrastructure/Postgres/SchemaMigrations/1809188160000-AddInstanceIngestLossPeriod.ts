import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The ledger of telemetry OneUptime answered 2xx and then could not store
 * (InstanceIngestLossPeriod, 2026-11-27): ReceivingCoverage reads it as time
 * OneUptime was not receiving, so silence-based checks do not hold the lost
 * data against the resources it came from.
 */
export class AddInstanceIngestLossPeriod1809188160000
  implements MigrationInterface
{
  public name: string = "AddInstanceIngestLossPeriod1809188160000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "InstanceIngestLossPeriod" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "startedAt" TIMESTAMP WITH TIME ZONE NOT NULL, "lastLostAt" TIMESTAMP WITH TIME ZONE NOT NULL, CONSTRAINT "PK_a5cdcd1d6d8a1e49c025eae4a89" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_29a044f6433db8a2a92756361d" ON "InstanceIngestLossPeriod" ("startedAt") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_92a3db29d4a11a0970a189926f" ON "InstanceIngestLossPeriod" ("lastLostAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DROP INDEX "public"."IDX_92a3db29d4a11a0970a189926f"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_29a044f6433db8a2a92756361d"`,
    );
    await queryRunner.query(`DROP TABLE "InstanceIngestLossPeriod"`);
  }
}
