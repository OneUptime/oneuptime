import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #13779): what an
 * Enterprise license's customer is told, and how they open their license.
 *
 *   - EnterpriseLicense.otherContactEmails: the people at the customer told
 *     besides the license's email; isLicenseEmailPending: the license email
 *     is still to be sent; customerNotifiedExpiresAt: the expiry they were
 *     last told of, so a later one is sent as a renewal. A license from
 *     before keeps false and no expiry told: nobody is emailed about a
 *     license they have had for a year (the license server's job starts
 *     the expiry from the license's own).
 *   - EnterpriseLicenseAccessLink: the links to a license's page, each
 *     emailed to one person, kept as the SHA-256 hash of their token.
 *   - EnterpriseLicenseActivity: what the customer was sent and did, with
 *     the key each automatic email is claimed with, held once per license.
 *
 * Two new tables, and three columns on EnterpriseLicense that are nullable
 * or have a constant default, so Postgres adds them without rewriting the
 * table, and the release before - which reads and writes none of them -
 * keeps working.
 */
export class AddEnterpriseLicenseCustomerAccess1809353779000
  implements MigrationInterface
{
  public name: string = "AddEnterpriseLicenseCustomerAccess1809353779000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "EnterpriseLicenseAccessLink" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "enterpriseLicenseId" uuid NOT NULL, "email" character varying(100) NOT NULL, "tokenHash" character varying(100) NOT NULL, "expiresAt" TIMESTAMP WITH TIME ZONE NOT NULL, "revokedAt" TIMESTAMP WITH TIME ZONE, "lastUsedAt" TIMESTAMP WITH TIME ZONE, CONSTRAINT "UQ_8245fbf929c3e702d81b0d54739" UNIQUE ("tokenHash"), CONSTRAINT "PK_ba3f55b3c92e521304fdd73f9bf" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ee72f7444050570ab804a0a475" ON "EnterpriseLicenseAccessLink" ("enterpriseLicenseId", "createdAt")`,
    );
    await queryRunner.query(
      `CREATE TABLE "EnterpriseLicenseActivity" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "enterpriseLicenseId" uuid NOT NULL, "activityType" character varying(100) NOT NULL, "reminderStage" character varying(100), "dedupKey" character varying(100), "recipients" jsonb, "deliveryStatus" character varying(100), "licenseExpiresAt" TIMESTAMP WITH TIME ZONE, "actorEmail" character varying(100), "instanceId" character varying(100), CONSTRAINT "PK_8a606473f9732426db0588e7d4c" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE UNIQUE INDEX "IDX_bfb611f93d0e43ba6de738ff1b" ON "EnterpriseLicenseActivity" ("enterpriseLicenseId", "dedupKey")`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7bc638ee18ee0ca8e6bf9036b9" ON "EnterpriseLicenseActivity" ("enterpriseLicenseId", "createdAt")`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicense" ADD "otherContactEmails" character varying(500)`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicense" ADD "isLicenseEmailPending" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicense" ADD "customerNotifiedExpiresAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicenseAccessLink" ADD CONSTRAINT "FK_09235788742ff0c9c16ea6df72f" FOREIGN KEY ("enterpriseLicenseId") REFERENCES "EnterpriseLicense"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicenseActivity" ADD CONSTRAINT "FK_f05342f8ee8f9746b8ce5cd542d" FOREIGN KEY ("enterpriseLicenseId") REFERENCES "EnterpriseLicense"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicenseActivity" DROP CONSTRAINT "FK_f05342f8ee8f9746b8ce5cd542d"`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicenseAccessLink" DROP CONSTRAINT "FK_09235788742ff0c9c16ea6df72f"`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicense" DROP COLUMN "customerNotifiedExpiresAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicense" DROP COLUMN "isLicenseEmailPending"`,
    );
    await queryRunner.query(
      `ALTER TABLE "EnterpriseLicense" DROP COLUMN "otherContactEmails"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_7bc638ee18ee0ca8e6bf9036b9"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bfb611f93d0e43ba6de738ff1b"`,
    );
    await queryRunner.query(`DROP TABLE "EnterpriseLicenseActivity"`);
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ee72f7444050570ab804a0a475"`,
    );
    await queryRunner.query(`DROP TABLE "EnterpriseLicenseAccessLink"`);
  }
}
