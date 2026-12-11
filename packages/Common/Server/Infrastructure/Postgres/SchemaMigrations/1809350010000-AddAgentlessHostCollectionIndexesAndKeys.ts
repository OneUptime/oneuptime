import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with `npm run generate-postgres-migration` alongside
 * AddAgentlessHostCollection1809350000000, and split into a non-transactional
 * migration so the index and foreign keys on the existing "Host" table are
 * built and validated online without blocking writers.
 */
export class AddAgentlessHostCollectionIndexesAndKeys1809350010000
  implements MigrationInterface
{
  public name: string = "AddAgentlessHostCollectionIndexesAndKeys1809350010000";

  // CONCURRENTLY index creation and NOT VALID constraint validation run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_cd2dc8e16b7545f721a23d4c52" ON "Host" ("collectionProbeId", "nextCollectionAt") `,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "Host" ADD CONSTRAINT "FK_166a5571118221855dd6be659b9" FOREIGN KEY ("collectionProbeId") REFERENCES "Probe"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "Host" ADD CONSTRAINT "FK_0e4189776612b199d2b837347ba" FOREIGN KEY ("hostCredentialProfileId") REFERENCES "HostCredentialProfile"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Host" DROP CONSTRAINT "FK_0e4189776612b199d2b837347ba"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Host" DROP CONSTRAINT "FK_166a5571118221855dd6be659b9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cd2dc8e16b7545f721a23d4c52"`,
    );
  }
}
