import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered. The column's index and foreign key are built online, in
 * AddOnCallNotificationToEmailLogIndexAndKey1809341010000.
 *
 * A bounced on-call email counts as not delivered (#13086): each email's
 * row in its project's Email Log keeps the on-call page's notification it
 * was sent for, as an SMS's and a call's logs keep theirs, so a bounce the
 * server's mail service reports later (EmailEventRecorder) is written back
 * onto the page. Nullable with no default, so Postgres adds it without
 * rewriting the table; nothing is backfilled: an email sent before keeps no
 * link, and its bounce is written on its row only, as it was.
 */
export class AddOnCallNotificationToEmailLog1809341000000
  implements MigrationInterface
{
  public name: string = "AddOnCallNotificationToEmailLog1809341000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "EmailLog" ADD "userOnCallLogTimelineId" uuid`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "EmailLog" DROP COLUMN "userOnCallLogTimelineId"`,
    );
  }
}
