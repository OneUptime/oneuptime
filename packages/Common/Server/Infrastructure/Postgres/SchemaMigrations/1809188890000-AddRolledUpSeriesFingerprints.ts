import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Incident and Alert gained rolledUpSeriesFingerprints (#12327): an
 * evaluation of a grouped monitor opens records for at most so many of a
 * criteria's series at once, and one more that stands for the rest
 * (MonitorSeriesRollup). That one keeps the fingerprints of the series it
 * stands for, so each of them counts as open and it resolves once none of
 * them breaches. The statements are the ones npm run
 * generate-postgres-migration writes for a nullable JSON column of each
 * model.
 *
 * Nullable with no default: adding them rewrites no row, and every record
 * opened before stands for its own series, or the whole monitor, as before.
 */
export class AddRolledUpSeriesFingerprints1809188890000
  implements MigrationInterface
{
  public name: string = "AddRolledUpSeriesFingerprints1809188890000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Incident" ADD "rolledUpSeriesFingerprints" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "Alert" ADD "rolledUpSeriesFingerprints" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Alert" DROP COLUMN "rolledUpSeriesFingerprints"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP COLUMN "rolledUpSeriesFingerprints"`,
    );
  }
}
