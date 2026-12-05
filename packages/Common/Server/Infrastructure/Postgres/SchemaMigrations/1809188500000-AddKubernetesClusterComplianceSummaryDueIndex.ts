import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration, with its CREATE INDEX handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing tables").
 *
 * The clusters whose compliance summary is due, the one due longest first,
 * as Kubernetes:RefreshComplianceSummaries reads them every five minutes
 * (#12345): as many index entries as it scores, where it used to read every
 * cluster of the fleet - up to 10,000 of them - and sort them itself.
 *
 * Built CONCURRENTLY, outside a transaction: "KubernetesCluster" is written
 * as each agent reports, and a plain CREATE INDEX would hold those writes
 * for the whole build.
 */
export class AddKubernetesClusterComplianceSummaryDueIndex1809188500000
  implements MigrationInterface
{
  public name: string =
    "AddKubernetesClusterComplianceSummaryDueIndex1809188500000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_a7b537fb0a45adb77c8812f904" ON "KubernetesCluster" ("isArchived", "complianceSummaryDueAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a7b537fb0a45adb77c8812f904"`,
    );
  }
}
