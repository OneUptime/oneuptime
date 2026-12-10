import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Show Related Incidents on Episodes (StatusPage.showRelatedIncidentsOnEpisodes):
 * while a status page shows both incidents and episodes, on by default, each
 * episode lists its individual member incidents under "Related incidents" on
 * its card, detail page and RSS feed. Off, visitors see only the episode and
 * the status-page display names of its affected resources (and grouped
 * incidents appear as their episode in the uptime history's day details).
 */
export class AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000
  implements MigrationInterface
{
  public name: string =
    "AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPage" ADD "showRelatedIncidentsOnEpisodes" boolean NOT NULL DEFAULT true`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPage" DROP COLUMN "showRelatedIncidentsOnEpisodes"`,
    );
  }
}
