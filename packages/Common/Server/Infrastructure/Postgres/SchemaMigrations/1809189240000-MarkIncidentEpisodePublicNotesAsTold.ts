import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Data fix (#12667): the public notes already published on an incident
 * episode are marked told.
 *
 * Every public note posted on an episode was written not told of yet
 * (isOwnerNotified false), as an incident's is, but no job read them, so
 * every one of them is still waiting. The job that tells an episode's
 * owners of them comes in the same release (Workers IncidentEpisodeOwners
 * SendNotePostedNotification); this marks every published note it would
 * find told first, so its first run sends no news that is months old. A
 * note posted after it is told.
 *
 * A note not published - waiting for approval, or rejected - is left as it
 * is: its owners are told once it is published, as an incident's are.
 *
 * Written out rather than generated (nothing in the schema changes), and
 * run with the schema migrations, so the notes are marked before any worker
 * of the release reads them. Running it twice changes nothing. down()
 * restores nothing: the rows carry no record of which were waiting, and
 * telling those owners now is what this keeps from happening.
 */
export const MARK_INCIDENT_EPISODE_PUBLIC_NOTES_TOLD_STATEMENT: string = `UPDATE "IncidentEpisodePublicNote" SET "isOwnerNotified" = true WHERE "isOwnerNotified" = false AND "isPublished" = true`;

export class MarkIncidentEpisodePublicNotesAsTold1809189240000
  implements MigrationInterface
{
  public name: string = "MarkIncidentEpisodePublicNotesAsTold1809189240000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(MARK_INCIDENT_EPISODE_PUBLIC_NOTES_TOLD_STATEMENT);
  }

  public async down(_queryRunner: QueryRunner): Promise<void> {
    // Nothing to restore; see the note above.
  }
}
