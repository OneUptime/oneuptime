import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Adds HostCredentialProfile, HostConnectionTest, and the probe-collection
 * columns on Host for agentless host monitoring (#13569).
 *
 * Generated with `npm run generate-postgres-migration`. The index and foreign
 * keys on the existing "Host" table live in the paired online migration
 * AddAgentlessHostCollectionIndexesAndKeys1809350010000 so "Host" writers are
 * never blocked during the scan or index build.
 */
export class AddAgentlessHostCollection1809350000000
  implements MigrationInterface
{
  public name: string = "AddAgentlessHostCollection1809350000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "HostCredentialProfile" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "name" character varying(100) NOT NULL, "description" character varying(500), "protocol" character varying(100) NOT NULL, "authMethod" character varying(100) NOT NULL, "username" character varying(100), "winRmDomain" character varying(100), "password" text, "isPasswordSet" boolean NOT NULL DEFAULT false, "sshPrivateKey" text, "isSshPrivateKeySet" boolean NOT NULL DEFAULT false, "sshPassphrase" text, "isSshPassphraseSet" boolean NOT NULL DEFAULT false, "snmpCommunity" text, "isSnmpCommunitySet" boolean NOT NULL DEFAULT false, "snmpV3SecurityLevel" character varying(100), "snmpV3AuthProtocol" character varying(100), "snmpV3AuthKey" text, "isSnmpV3AuthKeySet" boolean NOT NULL DEFAULT false, "snmpV3PrivProtocol" character varying(100), "snmpV3PrivKey" text, "isSnmpV3PrivKeySet" boolean NOT NULL DEFAULT false, "credentialsUpdatedAt" TIMESTAMP WITH TIME ZONE, "createdByUserId" uuid, CONSTRAINT "PK_2a0dbe357c69a9bf667055e3ccc" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ecd05e9d5d12b94ab7a9e99761" ON "HostCredentialProfile" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "HostConnectionTest" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "probeId" uuid NOT NULL, "hostId" uuid, "hostCredentialProfileId" uuid, "protocol" character varying(100) NOT NULL, "authMethod" character varying(100), "address" character varying(500) NOT NULL, "port" integer, "useTls" boolean, "trustedIdentityFingerprint" character varying(100), "username" character varying(100), "winRmDomain" character varying(100), "password" text, "sshPrivateKey" text, "sshPassphrase" text, "snmpCommunity" text, "snmpV3SecurityLevel" character varying(100), "snmpV3AuthProtocol" character varying(100), "snmpV3AuthKey" text, "snmpV3PrivProtocol" character varying(100), "snmpV3PrivKey" text, "status" character varying(100) NOT NULL DEFAULT 'Pending', "errorCode" character varying(100), "errorMessage" character varying(500), "presentedIdentity" jsonb, "summary" jsonb, "startedAt" TIMESTAMP WITH TIME ZONE, "completedAt" TIMESTAMP WITH TIME ZONE, "createdByUserId" uuid, CONSTRAINT "PK_7c5ffe13c1262c20fcdf45c4b00" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e2052b03d807b1a0f97163ea1b" ON "HostConnectionTest" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2822cdc5472868b6f73663b288" ON "HostConnectionTest" ("probeId", "status") `,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionMethod" character varying(100) NOT NULL DEFAULT 'Collector'`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionProtocol" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionAddress" character varying(500)`,
    );
    await queryRunner.query(`ALTER TABLE "Host" ADD "collectionPort" integer`);
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionUseTls" boolean`,
    );
    await queryRunner.query(`ALTER TABLE "Host" ADD "collectionProbeId" uuid`);
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "hostCredentialProfileId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "trustedIdentityFingerprint" character varying(100)`,
    );
    await queryRunner.query(`ALTER TABLE "Host" ADD "presentedIdentity" jsonb`);
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionIntervalInMinutes" integer DEFAULT '1'`,
    );
    await queryRunner.query(`ALTER TABLE "Host" ADD "collectionOptions" jsonb`);
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionStatus" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionErrorCode" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionErrorMessage" character varying(500)`,
    );
    await queryRunner.query(`ALTER TABLE "Host" ADD "collectionSummary" jsonb`);
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionSettingsVersion" integer NOT NULL DEFAULT '0'`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "nextCollectionAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "lastCollectionAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "lastSuccessfulCollectionAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionClaimedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" ADD "collectionClaimedByProbeId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostCredentialProfile" ADD CONSTRAINT "FK_ecd05e9d5d12b94ab7a9e997614" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" ADD CONSTRAINT "FK_e2052b03d807b1a0f97163ea1ba" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" ADD CONSTRAINT "FK_0230d4b8bf76b23fbbe178028ac" FOREIGN KEY ("probeId") REFERENCES "Probe"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" ADD CONSTRAINT "FK_9bcb30838a5214200680583bb0b" FOREIGN KEY ("hostId") REFERENCES "Host"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" ADD CONSTRAINT "FK_481c47c21a9ea5b21eee9d27e34" FOREIGN KEY ("hostCredentialProfileId") REFERENCES "HostCredentialProfile"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" DROP CONSTRAINT "FK_481c47c21a9ea5b21eee9d27e34"`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" DROP CONSTRAINT "FK_9bcb30838a5214200680583bb0b"`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" DROP CONSTRAINT "FK_0230d4b8bf76b23fbbe178028ac"`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostConnectionTest" DROP CONSTRAINT "FK_e2052b03d807b1a0f97163ea1ba"`,
    );
    await queryRunner.query(
      `ALTER TABLE "HostCredentialProfile" DROP CONSTRAINT "FK_ecd05e9d5d12b94ab7a9e997614"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionClaimedByProbeId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionClaimedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "lastSuccessfulCollectionAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "lastCollectionAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "nextCollectionAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionSettingsVersion"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionSummary"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionErrorMessage"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionErrorCode"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionStatus"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionOptions"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionIntervalInMinutes"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "presentedIdentity"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "trustedIdentityFingerprint"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "hostCredentialProfileId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionProbeId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionUseTls"`,
    );
    await queryRunner.query(`ALTER TABLE "Host" DROP COLUMN "collectionPort"`);
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionAddress"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionProtocol"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP COLUMN "collectionMethod"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2822cdc5472868b6f73663b288"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e2052b03d807b1a0f97163ea1b"`,
    );
    await queryRunner.query(`DROP TABLE "HostConnectionTest"`);
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ecd05e9d5d12b94ab7a9e99761"`,
    );
    await queryRunner.query(`DROP TABLE "HostCredentialProfile"`);
  }
}
