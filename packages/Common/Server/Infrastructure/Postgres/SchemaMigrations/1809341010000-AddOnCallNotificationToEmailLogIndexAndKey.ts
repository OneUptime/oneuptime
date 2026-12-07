import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration alongside
 * AddOnCallNotificationToEmailLog1809341000000, and moved into a migration
 * of its own: "EmailLog" holds every email of every project, and every
 * email sent writes to it, so the index on its new
 * "userOnCallLogTimelineId" column is built online, and the foreign key to
 * "UserOnCallLogTimeline" is added NOT VALID and then validated, without
 * blocking those writes meanwhile (Docs/migrations/README.md). Every
 * existing row's column is null, so the validation finds nothing to
 * refuse.
 *
 * Partial, as the log's other keys are: it holds only the emails of
 * on-call pages, which a bounce finds its page by, and the database reads
 * it when a page's notification is deleted, to delete the email's row with
 * it. Index and key names are TypeORM's own, so the schema drift check
 * finds nothing to change. Safe to run again after a stop part way: an
 * index or key that is already there is left as it is.
 */
export class AddOnCallNotificationToEmailLogIndexAndKey1809341010000
  implements MigrationInterface
{
  public name: string =
    "AddOnCallNotificationToEmailLogIndexAndKey1809341010000";

  // CREATE INDEX CONCURRENTLY and the validation run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_2400ddc644e57dfc2803c2e0e9" ON "EmailLog" ("userOnCallLogTimelineId") WHERE "userOnCallLogTimelineId" IS NOT NULL`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "EmailLog" ADD CONSTRAINT "FK_33430e038498a49a2bd1025ff61" FOREIGN KEY ("userOnCallLogTimelineId") REFERENCES "UserOnCallLogTimeline"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "EmailLog" DROP CONSTRAINT "FK_33430e038498a49a2bd1025ff61"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2400ddc644e57dfc2803c2e0e9"`,
    );
  }
}
