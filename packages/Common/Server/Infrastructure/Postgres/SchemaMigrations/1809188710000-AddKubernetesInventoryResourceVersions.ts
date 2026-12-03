import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * A Kubernetes object that did not change since its row was last written
 * in full writes only that it was seen, and no Log row (#12488). Each
 * inventory row keeps which version of the object it holds
 * (metadata.resourceVersion) and when it was last written in full, and,
 * when the agent says it sends the object less often than every pull (a
 * watched kind's hourly resync), how often, which the stale sweep waits
 * three of.
 *
 * Columns only, all nullable and without a default, so no row is
 * rewritten. A row written before this migration holds no version, so the
 * first snapshot after it writes every object in full, as before, and
 * keeps the version.
 */

export class AddKubernetesInventoryResourceVersions1809188710000
  implements MigrationInterface
{
  public name: string = "AddKubernetesInventoryResourceVersions1809188710000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" ADD "resourceVersion" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" ADD "snapshotWrittenAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" ADD "refreshIntervalMinutes" integer`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" DROP COLUMN "refreshIntervalMinutes"`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" DROP COLUMN "snapshotWrittenAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" DROP COLUMN "resourceVersion"`,
    );
  }
}
