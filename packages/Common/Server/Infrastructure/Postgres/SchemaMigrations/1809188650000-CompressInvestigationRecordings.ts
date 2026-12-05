import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * AIRunRecording gained compressedRecording (#12381): a recording written
 * from now on is kept as Brotli in a bytea column, about half of what the
 * same recording took as TOASTed jsonb (InvestigationRecordingCompression),
 * and "recording" (jsonb) is left empty. Rows written before keep their
 * jsonb for the rest of their 30 days, and the replay reads both.
 *
 * Neither statement rewrites or scans a row: a nullable column with no
 * default, and a NOT NULL dropped, change only the catalog, holding the
 * table's lock for that instant.
 *
 * down() puts "recording"'s NOT NULL back, so it first deletes the
 * recordings that have no jsonb - every one written since - which only a
 * replay would have read.
 */
export class CompressInvestigationRecordings1809188650000
  implements MigrationInterface
{
  public name: string = "CompressInvestigationRecordings1809188650000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AIRunRecording" ADD "compressedRecording" bytea`,
    );
    await queryRunner.query(
      `ALTER TABLE "AIRunRecording" ALTER COLUMN "recording" DROP NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `DELETE FROM "AIRunRecording" WHERE "recording" IS NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "AIRunRecording" ALTER COLUMN "recording" SET NOT NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "AIRunRecording" DROP COLUMN "compressedRecording"`,
    );
  }
}
