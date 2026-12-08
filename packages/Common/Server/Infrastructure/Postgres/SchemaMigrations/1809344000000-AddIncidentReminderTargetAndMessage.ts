import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered after the last registered migration.
 *
 * Adds reminderTarget (default 'OwnersAndWorkspaceChannels') and optional
 * reminderMessage to IncidentReminderRule (#13291) so incident reminder rules
 * can post periodic status check-ins to workspace channels only, to owners
 * only, or to both, with an optional custom prompt. Both columns are added
 * without rewriting existing rows.
 */
export class AddIncidentReminderTargetAndMessage1809344000000
  implements MigrationInterface
{
  public name: string = "AddIncidentReminderTargetAndMessage1809344000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentReminderRule" ADD "reminderTarget" character varying NOT NULL DEFAULT 'OwnersAndWorkspaceChannels'`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentReminderRule" ADD "reminderMessage" character varying(500)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentReminderRule" DROP COLUMN "reminderMessage"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentReminderRule" DROP COLUMN "reminderTarget"`,
    );
  }
}
