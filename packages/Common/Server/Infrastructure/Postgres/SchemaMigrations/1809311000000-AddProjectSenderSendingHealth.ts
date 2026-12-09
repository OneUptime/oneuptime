import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * renumbered.
 *
 * How the sends through a project's own Twilio config and mail server went
 * (#12937), and whether its owners were told it stopped sending: a JSON
 * column with no default and a boolean with a constant one, which Postgres
 * keeps in its catalogue - neither rewrites the tables.
 */
export class AddProjectSenderSendingHealth1809311000000
  implements MigrationInterface
{
  public name: string = "AddProjectSenderSendingHealth1809311000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" ADD "sendingHealth" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" ADD "failingNoticeSentToOwners" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectSMTPConfig" ADD "sendingHealth" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectSMTPConfig" ADD "failingNoticeSentToOwners" boolean NOT NULL DEFAULT false`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ProjectSMTPConfig" DROP COLUMN "failingNoticeSentToOwners"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectSMTPConfig" DROP COLUMN "sendingHealth"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" DROP COLUMN "failingNoticeSentToOwners"`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectCallSMSConfig" DROP COLUMN "sendingHealth"`,
    );
  }
}
