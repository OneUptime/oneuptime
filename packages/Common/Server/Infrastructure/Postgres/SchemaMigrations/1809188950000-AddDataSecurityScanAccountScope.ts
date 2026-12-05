import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * DataSecurityScan.accountScope: the accounts a configuration read of an
 * AWS organization connection covered, when a change in them made it due
 * and it read those alone (#12625). A change in one member account used to
 * make the read list and read every account of the organization; it now
 * reads that account, and the scan says which. The daily read, which reads
 * every account, counts only scans without a scope.
 *
 * Nullable with no default, and nothing is backfilled: every scan before
 * read its whole connection, as null says. Adding a nullable column with
 * no default rewrites nothing.
 */
export class AddDataSecurityScanAccountScope1809188950000
  implements MigrationInterface
{
  public name: string = "AddDataSecurityScanAccountScope1809188950000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "DataSecurityScan" ADD "accountScope" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "DataSecurityScan" DROP COLUMN "accountScope"`,
    );
  }
}
