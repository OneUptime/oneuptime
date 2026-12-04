import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Which ENCRYPTION_SECRET the database was encrypted with (#12874): a known
 * text encrypted with it, in one row (InstanceEncryptionKeyCheck). The table
 * starts empty: the first OneUptime process to start writes its row, on an
 * installation that already holds encrypted values only once a sample of
 * them reads with the key it started with (EncryptionKeyCheck).
 */
export class AddInstanceEncryptionKeyCheck1809260000000
  implements MigrationInterface
{
  public name: string = "AddInstanceEncryptionKeyCheck1809260000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "keyCheck" character varying(500) NOT NULL, CONSTRAINT "PK_77358a40ca1141ead27f9555565" PRIMARY KEY ("_id"))`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`DROP TABLE "InstanceEncryptionKeyCheck"`);
  }
}
