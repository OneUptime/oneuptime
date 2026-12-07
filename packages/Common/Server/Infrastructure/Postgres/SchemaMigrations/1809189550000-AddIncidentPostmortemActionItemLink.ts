import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Numbered after the last registered migration. The statement is the one
 * TypeORM migration:generate writes for the column, made IF NOT EXISTS.
 *
 * IncidentPostmortemActionItem.link: where an action item's work is tracked
 * outside OneUptime - its issue or task in the team's tracker. Tracking a
 * postmortem note's action items fills it from the first link the action
 * names, which used to be dropped along with the rest of its Markdown.
 *
 * Adding a nullable text column with no default rewrites no rows and holds
 * the table lock for an instant (Docs/migrations/README.md). IF NOT EXISTS
 * lets an install that already carries the column run it cleanly.
 */
export class AddIncidentPostmortemActionItemLink1809189550000
  implements MigrationInterface
{
  public name: string = "AddIncidentPostmortemActionItemLink1809189550000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemActionItem" ADD COLUMN IF NOT EXISTS "link" text`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentPostmortemActionItem" DROP COLUMN IF EXISTS "link"`,
    );
  }
}
