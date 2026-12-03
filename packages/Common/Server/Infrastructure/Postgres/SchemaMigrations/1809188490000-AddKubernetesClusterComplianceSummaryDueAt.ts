import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration; the index the same model change declares
 * is built online by the next migration
 * (AddKubernetesClusterComplianceSummaryDueIndex1809188500000).
 *
 * When each cluster's compliance summary is to be worked out again
 * (#12345): Kubernetes:RefreshComplianceSummaries scores the clusters due,
 * where it used to read every cluster of the fleet each run and score each
 * reporting one every fifteen minutes, changed or not.
 *
 * NOT NULL with a default of now(), which is not volatile: Postgres keeps
 * the value in the catalogue for the rows already there and rewrites none.
 * So every cluster is due from the upgrade, and the job scores each once
 * more, the first runs after it, before nothing but a change makes one due.
 */
export class AddKubernetesClusterComplianceSummaryDueAt1809188490000
  implements MigrationInterface
{
  public name: string =
    "AddKubernetesClusterComplianceSummaryDueAt1809188490000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesCluster" ADD "complianceSummaryDueAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now()`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesCluster" DROP COLUMN "complianceSummaryDueAt"`,
    );
  }
}
