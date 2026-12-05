import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * A Kubernetes snapshot that says the same again writes only that the
 * object was seen (#12344). Each inventory row keeps a hash of what its
 * last snapshot declared (labels, annotations, owners, spec), a hash of its
 * status, and when what it declares last changed. The cluster keeps when
 * its inventory last changed, so its compliance can be scored again only
 * then (#12345).
 *
 * Columns only, all nullable, so no row is rewritten. specChangedAt's
 * default, now(), is not volatile, so the rows already in the table read
 * the time of this migration from the catalogue. The first snapshot after
 * it finds no hash, writes each row once more, and stores the hashes.
 */

export class AddKubernetesInventoryFingerprints1809188450000
  implements MigrationInterface
{
  public name: string = "AddKubernetesInventoryFingerprints1809188450000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesCluster" ADD "inventoryChangedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" ADD "specFingerprint" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" ADD "statusFingerprint" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" ADD "specChangedAt" TIMESTAMP WITH TIME ZONE DEFAULT now()`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" DROP COLUMN "specChangedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" DROP COLUMN "statusFingerprint"`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesResource" DROP COLUMN "specFingerprint"`,
    );
    await queryRunner.query(
      `ALTER TABLE "KubernetesCluster" DROP COLUMN "inventoryChangedAt"`,
    );
  }
}
