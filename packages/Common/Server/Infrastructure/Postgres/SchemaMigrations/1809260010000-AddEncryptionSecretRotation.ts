import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Rotating ENCRYPTION_SECRET on an installation that holds data (#12875):
 *   - InstanceEncryptionKeyCheck.rotationKeyCheck: the known text, encrypted
 *     with the key a rotation rotates to, written when it begins, so a
 *     rotation run again carries on the one begun;
 *   - EncryptionSecretPendingRehash: the credentials kept only as a hash of
 *     the previous key that have not been presented since the rotation
 *     began, found by the row they are kept in (credentialId).
 * Both start empty: nothing is written before a rotation begins.
 */
export class AddEncryptionSecretRotation1809260010000
  implements MigrationInterface
{
  public name: string = "AddEncryptionSecretRotation1809260010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "EncryptionSecretPendingRehash" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "credentialTable" character varying(100) NOT NULL, "credentialColumn" character varying(100) NOT NULL, "credentialId" uuid NOT NULL, CONSTRAINT "PK_18aa142fe34ce896ab697ac2b48" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0d20c35970416bbb9d29ba208a" ON "EncryptionSecretPendingRehash" ("credentialId") `,
    );
    await queryRunner.query(
      `ALTER TABLE "InstanceEncryptionKeyCheck" ADD "rotationKeyCheck" character varying(500)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceEncryptionKeyCheck" DROP COLUMN "rotationKeyCheck"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_0d20c35970416bbb9d29ba208a"`,
    );
    await queryRunner.query(`DROP TABLE "EncryptionSecretPendingRehash"`);
  }
}
