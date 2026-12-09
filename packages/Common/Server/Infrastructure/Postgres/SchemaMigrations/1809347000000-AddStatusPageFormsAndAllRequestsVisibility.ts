import { MigrationInterface, QueryRunner } from "typeorm";

export class AddStatusPageFormsAndAllRequestsVisibility1809347000000
  implements MigrationInterface
{
  public name: string =
    "AddStatusPageFormsAndAllRequestsVisibility1809347000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "StatusPageForm" ("statusPageId" uuid NOT NULL, "formId" uuid NOT NULL, CONSTRAINT "PK_3c87060b1364cc2086f00569320" PRIMARY KEY ("statusPageId", "formId"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5bc9668ca2a0533f2119d4d797" ON "StatusPageForm" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f226c62c8d5d7799c46f22d5e8" ON "StatusPageForm" ("formId") `,
    );
    await queryRunner.query(
      `ALTER TABLE "Form" ADD "allowSignedInVisitorsToSeeAllRequests" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "FormSubmission" ADD "statusPageId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageForm" ADD CONSTRAINT "FK_5bc9668ca2a0533f2119d4d7976" FOREIGN KEY ("statusPageId") REFERENCES "StatusPage"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageForm" ADD CONSTRAINT "FK_f226c62c8d5d7799c46f22d5e87" FOREIGN KEY ("formId") REFERENCES "Form"("_id") ON DELETE CASCADE ON UPDATE CASCADE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPageForm" DROP CONSTRAINT "FK_f226c62c8d5d7799c46f22d5e87"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageForm" DROP CONSTRAINT "FK_5bc9668ca2a0533f2119d4d7976"`,
    );
    await queryRunner.query(
      `ALTER TABLE "FormSubmission" DROP COLUMN "statusPageId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Form" DROP COLUMN "allowSignedInVisitorsToSeeAllRequests"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_f226c62c8d5d7799c46f22d5e8"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_5bc9668ca2a0533f2119d4d797"`,
    );
    await queryRunner.query(`DROP TABLE "StatusPageForm"`);
  }
}
