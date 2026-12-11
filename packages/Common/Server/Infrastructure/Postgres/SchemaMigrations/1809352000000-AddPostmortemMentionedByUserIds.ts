import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #13703):
 * IncidentPostmortemDocument.mentionedByUserIds, who mentioned each person
 * the open editing session mentions, so the message that tells them names
 * the person whose edit mentioned them, not whoever edited last.
 *
 * The column is nullable with no default, so Postgres adds it without
 * rewriting the table, and the release before - which neither reads nor
 * writes it - keeps working on it.
 */
export class AddPostmortemMentionedByUserIds1809352000000
  implements MigrationInterface
{
  public name: string = "AddPostmortemMentionedByUserIds1809352000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" ADD "mentionedByUserIds" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemDocument" DROP COLUMN "mentionedByUserIds"`,
    );
  }
}
