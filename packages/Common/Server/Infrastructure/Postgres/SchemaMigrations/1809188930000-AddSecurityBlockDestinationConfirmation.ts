import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * When each blocklist destination was last read back (#12499): one row per
 * project and destination in SecurityBlockDestinationConfirmation, which a
 * read-back that changes nothing writes in place of a new version of every
 * block's enforcement row. Unique on the project and the destination, which
 * the upsert writes by and the reads join on; it goes with its project. The
 * table is new, so it is empty when its keys and indexes are made.
 */

export class AddSecurityBlockDestinationConfirmation1809188930000
  implements MigrationInterface
{
  public name: string = "AddSecurityBlockDestinationConfirmation1809188930000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "SecurityBlockDestinationConfirmation" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "destinationKey" character varying(500) NOT NULL, "confirmedAt" TIMESTAMP WITH TIME ZONE NOT NULL, CONSTRAINT "PK_4001dddd79570573c4402e00f4b" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_3b70775d89232d1846a42f67b7" ON "SecurityBlockDestinationConfirmation" ("projectId", "destinationKey") `,
    );
    await queryRunner.query(
      `ALTER TABLE "SecurityBlockDestinationConfirmation" ADD CONSTRAINT "FK_16715d1c6572c0efea5ef13d4cc" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "SecurityBlockDestinationConfirmation" DROP CONSTRAINT "FK_16715d1c6572c0efea5ef13d4cc"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_3b70775d89232d1846a42f67b7"`,
    );
    await queryRunner.query(
      `DROP TABLE "SecurityBlockDestinationConfirmation"`,
    );
  }
}
