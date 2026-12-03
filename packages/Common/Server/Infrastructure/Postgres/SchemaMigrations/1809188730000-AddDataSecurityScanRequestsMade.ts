import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * DataSecurityScan.requestsMade: how many requests a configuration read of
 * a cloud connection sent the cloud's APIs, its sign-in included, answered
 * or not (#12357). A cloud change now makes only its own account's
 * connection due for a read, and at most every 3 hours; the count kept on
 * each scan shows what a read costs the account, and so what reading less
 * often saves.
 *
 * Nullable with no default, and nothing is backfilled: a scan from before
 * has no count, nor does a scan that sends no requests (a content scan).
 * Adding a nullable column with no default rewrites nothing.
 */
export class AddDataSecurityScanRequestsMade1809188730000
  implements MigrationInterface
{
  public name: string = "AddDataSecurityScanRequestsMade1809188730000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "DataSecurityScan" ADD "requestsMade" integer`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "DataSecurityScan" DROP COLUMN "requestsMade"`,
    );
  }
}
