import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Require an on-call policy when declaring an incident (#11488): Project
 * "requireOnCallPolicyWhenDeclaringIncident", the switch on Incidents >
 * Settings > Fields & Workflow > On-Call Policy that requires at least one
 * on-call policy on every open incident declared by hand in the dashboard,
 * Slack or Microsoft Teams (Common/Types/Incident/IncidentOnCallPolicyRequirement).
 *
 * Off for every project, existing and new, so an upgrade never blocks
 * existing declaration flows. The column with a constant default is added
 * without rewriting a row.
 */
export class AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488
  implements MigrationInterface
{
  public name: string =
    "AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "requireOnCallPolicyWhenDeclaringIncident" boolean NOT NULL DEFAULT false`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "requireOnCallPolicyWhenDeclaringIncident"`,
    );
  }
}
