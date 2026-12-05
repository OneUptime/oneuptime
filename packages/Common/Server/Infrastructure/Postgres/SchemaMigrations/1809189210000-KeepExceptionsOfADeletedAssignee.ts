import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * DELETING AN ACCOUNT LEAVES THE EXCEPTIONS ASSIGNED TO IT, ASSIGNED TO NO
 * ONE (#12212).
 *
 * TelemetryException.assignToUserId's key to "User" was ON DELETE CASCADE.
 * An account is deleted only once its person is in no project
 * (UserService.onBeforeDelete), and leaving a project unassigns nothing, so
 * deleting the account of someone who had left deleted every exception
 * still assigned to them, in the projects they had left - and its activity
 * and former fingerprints with it (ON DELETE CASCADE too). The key now
 * sets the column to null: the exception stays, assigned to no one, as
 * unassigning it does.
 *
 * Generated with npm run generate-postgres-migration, after the relation's
 * onDelete became "SET NULL" and the column gained an index of the
 * exceptions assigned to someone:
 *
 *   - the index first, built online (OnlineDdl.createIndex): the key's own
 *     statement - clear the column where it names the person - reads it,
 *     where it read every exception, inside the account's delete;
 *   - then the key, swapped in one statement and validated on its own
 *     (OnlineDdl.replaceForeignKey, Docs/migrations/README.md), so the
 *     table is never without it; the generator's DROP is left out.
 *
 * Safe to run again after a stop part way: an index already built is left
 * as it is, a key that already sets null is not swapped again, and one a
 * stopped run left NOT VALID is validated. down() puts the key back as it
 * was and drops the index, as generated.
 */

export class KeepExceptionsOfADeletedAssignee1809189210000
  implements MigrationInterface
{
  public name: string = "KeepExceptionsOfADeletedAssignee1809189210000";

  // CREATE INDEX CONCURRENTLY and the key's validation run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_9e063cb026d0fa4d791ab5e160" ON "TelemetryException" ("assignToUserId") WHERE "assignToUserId" IS NOT NULL`,
    );
    await OnlineDdl.replaceForeignKey(
      queryRunner,
      `ALTER TABLE "TelemetryException" ADD CONSTRAINT "FK_f7ec3f51dae2b4963cfb8fe5c46" FOREIGN KEY ("assignToUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "TelemetryException" DROP CONSTRAINT "FK_f7ec3f51dae2b4963cfb8fe5c46"`,
    );
    await queryRunner.query(
      `ALTER TABLE "TelemetryException" ADD CONSTRAINT "FK_f7ec3f51dae2b4963cfb8fe5c46" FOREIGN KEY ("assignToUserId") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_9e063cb026d0fa4d791ab5e160"`,
    );
  }
}
