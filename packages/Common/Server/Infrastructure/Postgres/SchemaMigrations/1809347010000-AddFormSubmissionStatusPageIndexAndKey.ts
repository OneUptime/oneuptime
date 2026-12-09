import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration alongside
 * AddStatusPageFormsAndAllRequestsVisibility1809347000000, and moved into a
 * migration of its own: "FormSubmission" already exists, so the index on its
 * new "statusPageId" column is built online (CREATE INDEX CONCURRENTLY) and
 * the foreign key to "StatusPage" is added NOT VALID and then validated
 * without blocking reads or writes meanwhile. Every existing row's column is
 * null, so validation finds nothing to refuse. Safe to run again after a stop
 * part way.
 */
export class AddFormSubmissionStatusPageIndexAndKey1809347010000
  implements MigrationInterface
{
  public name: string = "AddFormSubmissionStatusPageIndexAndKey1809347010000";

  // CREATE INDEX CONCURRENTLY and the validation run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ed7c468f2196f8b987c0813e54" ON "FormSubmission" ("statusPageId") `,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "FormSubmission" ADD CONSTRAINT "FK_ed7c468f2196f8b987c0813e54a" FOREIGN KEY ("statusPageId") REFERENCES "StatusPage"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "FormSubmission" DROP CONSTRAINT "FK_ed7c468f2196f8b987c0813e54a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ed7c468f2196f8b987c0813e54"`,
    );
  }
}
