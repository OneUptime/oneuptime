import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, and numbered after the
 * last registered migration.
 *
 * Scheduled maintenance template parity with ScheduledMaintenance (#11676):
 * - makes ScheduledMaintenanceTemplate.templateDescription nullable (optional)
 * - adds the 11 missing affected-resource join tables (ProxmoxCluster,
 *   XcpNgPool, OpenStackCloud, VMwareVCenter, IoTFleet, NetworkSite,
 *   DockerSwarmCluster, CephCluster, StorageArray, DatabaseServer,
 *   CloudResource).
 */
export class AddScheduledMaintenanceTemplateAffectedResources1809188140002
  implements MigrationInterface
{
  public name: string =
    "AddScheduledMaintenanceTemplateAffectedResources1809188140002";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateProxmoxCluster" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "proxmoxClusterId" uuid NOT NULL, CONSTRAINT "PK_2cbd28a52745986ae46f8433f8f" PRIMARY KEY ("scheduledMaintenanceTemplateId", "proxmoxClusterId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_951e3c0b95e1daa85d23170e19" ON "ScheduledMaintenanceTemplateProxmoxCluster" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2f17b467e009043d276198dc31" ON "ScheduledMaintenanceTemplateProxmoxCluster" ("proxmoxClusterId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateXcpNgPool" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "xcpNgPoolId" uuid NOT NULL, CONSTRAINT "PK_f151d2091b9521d265e1eff7edc" PRIMARY KEY ("scheduledMaintenanceTemplateId", "xcpNgPoolId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f39d57c4fec5910b8820cec2a4" ON "ScheduledMaintenanceTemplateXcpNgPool" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f3b4833f06c3df0092b82b5232" ON "ScheduledMaintenanceTemplateXcpNgPool" ("xcpNgPoolId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateOpenStackCloud" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "openStackCloudId" uuid NOT NULL, CONSTRAINT "PK_44782e4674ae424df1f591d9961" PRIMARY KEY ("scheduledMaintenanceTemplateId", "openStackCloudId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ec18d4002faf27dbcf93243a72" ON "ScheduledMaintenanceTemplateOpenStackCloud" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bbe4135f733d1570f52d670de7" ON "ScheduledMaintenanceTemplateOpenStackCloud" ("openStackCloudId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateVMwareVCenter" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "vmwareVCenterId" uuid NOT NULL, CONSTRAINT "PK_337e1aeabddb711fc2756c244c6" PRIMARY KEY ("scheduledMaintenanceTemplateId", "vmwareVCenterId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2a85f75f02502de609788e72ae" ON "ScheduledMaintenanceTemplateVMwareVCenter" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_47d53448a9687a5cc3dec9797c" ON "ScheduledMaintenanceTemplateVMwareVCenter" ("vmwareVCenterId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateIoTFleet" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "iotFleetId" uuid NOT NULL, CONSTRAINT "PK_a1235d20348d66aa3e985da0f2d" PRIMARY KEY ("scheduledMaintenanceTemplateId", "iotFleetId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7b1d2bca1bd9e2b1ad55bae726" ON "ScheduledMaintenanceTemplateIoTFleet" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d46dd8f7b876b71a50444fefbd" ON "ScheduledMaintenanceTemplateIoTFleet" ("iotFleetId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateNetworkSite" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "networkSiteId" uuid NOT NULL, CONSTRAINT "PK_dc491e82fb04b32b46e8dbb43d0" PRIMARY KEY ("scheduledMaintenanceTemplateId", "networkSiteId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6974c625492812372a1e0c28ce" ON "ScheduledMaintenanceTemplateNetworkSite" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_811ba85a3ad49deb04039cfb5e" ON "ScheduledMaintenanceTemplateNetworkSite" ("networkSiteId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateDockerSwarmCluster" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "dockerSwarmClusterId" uuid NOT NULL, CONSTRAINT "PK_fcb2ead36c469792eee9be9ddce" PRIMARY KEY ("scheduledMaintenanceTemplateId", "dockerSwarmClusterId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_054956618b4bacfa68a3d713b8" ON "ScheduledMaintenanceTemplateDockerSwarmCluster" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fa48b439e6150fd42439394531" ON "ScheduledMaintenanceTemplateDockerSwarmCluster" ("dockerSwarmClusterId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateCephCluster" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "cephClusterId" uuid NOT NULL, CONSTRAINT "PK_2e172acf3abce0aba67a8a7d944" PRIMARY KEY ("scheduledMaintenanceTemplateId", "cephClusterId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_48364c576c50fcc6262ac3cede" ON "ScheduledMaintenanceTemplateCephCluster" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5a452b66394f2da7a5eedfd435" ON "ScheduledMaintenanceTemplateCephCluster" ("cephClusterId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateStorageArray" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "storageArrayId" uuid NOT NULL, CONSTRAINT "PK_057ea8c117cebc0ae244bf581c6" PRIMARY KEY ("scheduledMaintenanceTemplateId", "storageArrayId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bcb7ec3bd6996d29acd2989029" ON "ScheduledMaintenanceTemplateStorageArray" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1be3d09b569ed4c7906f0b20b7" ON "ScheduledMaintenanceTemplateStorageArray" ("storageArrayId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateDatabaseServer" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "databaseServerId" uuid NOT NULL, CONSTRAINT "PK_2a7527e1992074174afcf3e1930" PRIMARY KEY ("scheduledMaintenanceTemplateId", "databaseServerId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b951abd651c6e59d78f5a47a6d" ON "ScheduledMaintenanceTemplateDatabaseServer" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f24047558bd705b7025cb2c9ea" ON "ScheduledMaintenanceTemplateDatabaseServer" ("databaseServerId") `,
    );
    await queryRunner.query(
      `CREATE TABLE "ScheduledMaintenanceTemplateCloudResource" ("scheduledMaintenanceTemplateId" uuid NOT NULL, "cloudResourceId" uuid NOT NULL, CONSTRAINT "PK_7d5257926efb4937ca70f44790e" PRIMARY KEY ("scheduledMaintenanceTemplateId", "cloudResourceId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8996df505f0473303e7c8e23f2" ON "ScheduledMaintenanceTemplateCloudResource" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4de70af1ed805fb80f4d2cbc7d" ON "ScheduledMaintenanceTemplateCloudResource" ("cloudResourceId") `,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplate" ALTER COLUMN "templateDescription" DROP NOT NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateProxmoxCluster" ADD CONSTRAINT "FK_951e3c0b95e1daa85d23170e196" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateProxmoxCluster" ADD CONSTRAINT "FK_2f17b467e009043d276198dc318" FOREIGN KEY ("proxmoxClusterId") REFERENCES "ProxmoxCluster"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateXcpNgPool" ADD CONSTRAINT "FK_f39d57c4fec5910b8820cec2a46" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateXcpNgPool" ADD CONSTRAINT "FK_f3b4833f06c3df0092b82b52324" FOREIGN KEY ("xcpNgPoolId") REFERENCES "XcpNgPool"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateOpenStackCloud" ADD CONSTRAINT "FK_ec18d4002faf27dbcf93243a72e" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateOpenStackCloud" ADD CONSTRAINT "FK_bbe4135f733d1570f52d670de7c" FOREIGN KEY ("openStackCloudId") REFERENCES "OpenStackCloud"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateVMwareVCenter" ADD CONSTRAINT "FK_2a85f75f02502de609788e72ae3" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateVMwareVCenter" ADD CONSTRAINT "FK_47d53448a9687a5cc3dec9797c6" FOREIGN KEY ("vmwareVCenterId") REFERENCES "VMwareVCenter"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateIoTFleet" ADD CONSTRAINT "FK_7b1d2bca1bd9e2b1ad55bae726f" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateIoTFleet" ADD CONSTRAINT "FK_d46dd8f7b876b71a50444fefbdc" FOREIGN KEY ("iotFleetId") REFERENCES "IoTFleet"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateNetworkSite" ADD CONSTRAINT "FK_6974c625492812372a1e0c28ce0" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateNetworkSite" ADD CONSTRAINT "FK_811ba85a3ad49deb04039cfb5e8" FOREIGN KEY ("networkSiteId") REFERENCES "NetworkSite"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDockerSwarmCluster" ADD CONSTRAINT "FK_054956618b4bacfa68a3d713b8f" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDockerSwarmCluster" ADD CONSTRAINT "FK_fa48b439e6150fd424393945317" FOREIGN KEY ("dockerSwarmClusterId") REFERENCES "DockerSwarmCluster"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCephCluster" ADD CONSTRAINT "FK_48364c576c50fcc6262ac3cede5" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCephCluster" ADD CONSTRAINT "FK_5a452b66394f2da7a5eedfd435b" FOREIGN KEY ("cephClusterId") REFERENCES "CephCluster"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateStorageArray" ADD CONSTRAINT "FK_bcb7ec3bd6996d29acd29890294" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateStorageArray" ADD CONSTRAINT "FK_1be3d09b569ed4c7906f0b20b79" FOREIGN KEY ("storageArrayId") REFERENCES "StorageArray"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDatabaseServer" ADD CONSTRAINT "FK_b951abd651c6e59d78f5a47a6de" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDatabaseServer" ADD CONSTRAINT "FK_f24047558bd705b7025cb2c9ea4" FOREIGN KEY ("databaseServerId") REFERENCES "DatabaseServer"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCloudResource" ADD CONSTRAINT "FK_8996df505f0473303e7c8e23f28" FOREIGN KEY ("scheduledMaintenanceTemplateId") REFERENCES "ScheduledMaintenanceTemplate"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCloudResource" ADD CONSTRAINT "FK_4de70af1ed805fb80f4d2cbc7dd" FOREIGN KEY ("cloudResourceId") REFERENCES "CloudResource"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCloudResource" DROP CONSTRAINT "FK_4de70af1ed805fb80f4d2cbc7dd"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCloudResource" DROP CONSTRAINT "FK_8996df505f0473303e7c8e23f28"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDatabaseServer" DROP CONSTRAINT "FK_f24047558bd705b7025cb2c9ea4"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDatabaseServer" DROP CONSTRAINT "FK_b951abd651c6e59d78f5a47a6de"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateStorageArray" DROP CONSTRAINT "FK_1be3d09b569ed4c7906f0b20b79"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateStorageArray" DROP CONSTRAINT "FK_bcb7ec3bd6996d29acd29890294"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCephCluster" DROP CONSTRAINT "FK_5a452b66394f2da7a5eedfd435b"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateCephCluster" DROP CONSTRAINT "FK_48364c576c50fcc6262ac3cede5"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDockerSwarmCluster" DROP CONSTRAINT "FK_fa48b439e6150fd424393945317"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateDockerSwarmCluster" DROP CONSTRAINT "FK_054956618b4bacfa68a3d713b8f"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateNetworkSite" DROP CONSTRAINT "FK_811ba85a3ad49deb04039cfb5e8"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateNetworkSite" DROP CONSTRAINT "FK_6974c625492812372a1e0c28ce0"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateIoTFleet" DROP CONSTRAINT "FK_d46dd8f7b876b71a50444fefbdc"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateIoTFleet" DROP CONSTRAINT "FK_7b1d2bca1bd9e2b1ad55bae726f"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateVMwareVCenter" DROP CONSTRAINT "FK_47d53448a9687a5cc3dec9797c6"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateVMwareVCenter" DROP CONSTRAINT "FK_2a85f75f02502de609788e72ae3"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateOpenStackCloud" DROP CONSTRAINT "FK_bbe4135f733d1570f52d670de7c"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateOpenStackCloud" DROP CONSTRAINT "FK_ec18d4002faf27dbcf93243a72e"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateXcpNgPool" DROP CONSTRAINT "FK_f3b4833f06c3df0092b82b52324"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateXcpNgPool" DROP CONSTRAINT "FK_f39d57c4fec5910b8820cec2a46"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateProxmoxCluster" DROP CONSTRAINT "FK_2f17b467e009043d276198dc318"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplateProxmoxCluster" DROP CONSTRAINT "FK_951e3c0b95e1daa85d23170e196"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ScheduledMaintenanceTemplate" ALTER COLUMN "templateDescription" SET NOT NULL`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_4de70af1ed805fb80f4d2cbc7d"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_8996df505f0473303e7c8e23f2"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateCloudResource"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f24047558bd705b7025cb2c9ea"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_b951abd651c6e59d78f5a47a6d"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateDatabaseServer"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_1be3d09b569ed4c7906f0b20b7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bcb7ec3bd6996d29acd2989029"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateStorageArray"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5a452b66394f2da7a5eedfd435"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_48364c576c50fcc6262ac3cede"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateCephCluster"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_fa48b439e6150fd42439394531"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_054956618b4bacfa68a3d713b8"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateDockerSwarmCluster"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_811ba85a3ad49deb04039cfb5e"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_6974c625492812372a1e0c28ce"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateNetworkSite"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_d46dd8f7b876b71a50444fefbd"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_7b1d2bca1bd9e2b1ad55bae726"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateIoTFleet"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_47d53448a9687a5cc3dec9797c"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2a85f75f02502de609788e72ae"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateVMwareVCenter"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_bbe4135f733d1570f52d670de7"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_ec18d4002faf27dbcf93243a72"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateOpenStackCloud"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f3b4833f06c3df0092b82b5232"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f39d57c4fec5910b8820cec2a4"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateXcpNgPool"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_2f17b467e009043d276198dc31"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_951e3c0b95e1daa85d23170e19"`,
    );
    await queryRunner.query(
      `DROP TABLE "ScheduledMaintenanceTemplateProxmoxCluster"`,
    );
  }
}
