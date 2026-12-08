import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration. The partial index and
 * foreign key on "Incident" were moved into
 * AddAlertIncidentGroupingIndexAndKey1809343010000 (transaction = false) so
 * they build online without blocking writes to "Incident".
 */
export class AddAlertIncidentGroupingAndAffectedResourceGrouping1809343000000
  implements MigrationInterface
{
  public name: string =
    "AddAlertIncidentGroupingAndAffectedResourceGrouping1809343000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "resolveIncidentWhenAllLinkedAlertsResolved" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupAlertsIntoExistingIncident" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupByMonitor" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupByAffectedResource" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupBySeverity" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupByAlertTitle" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupByAlertLabels" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupByMonitorLabels" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "enableGroupingTimeWindow" boolean NOT NULL DEFAULT true`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" ADD "groupingTimeWindowMinutes" integer DEFAULT '60'`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentGroupingRule" ADD "groupByAffectedResource" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" ADD "linkedAlertCount" integer NOT NULL DEFAULT '0'`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" ADD "alertIncidentRuleId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" ADD "alertIncidentGroupingKey" character varying(500)`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" ADD "lastAlertLinkedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "groupByAffectedResource" boolean NOT NULL DEFAULT false`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "groupByAffectedResource"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP COLUMN "lastAlertLinkedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP COLUMN "alertIncidentGroupingKey"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP COLUMN "alertIncidentRuleId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Incident" DROP COLUMN "linkedAlertCount"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentGroupingRule" DROP COLUMN "groupByAffectedResource"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupingTimeWindowMinutes"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "enableGroupingTimeWindow"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupByMonitorLabels"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupByAlertLabels"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupByAlertTitle"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupBySeverity"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupByAffectedResource"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupByMonitor"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertIncidentRule" DROP COLUMN "groupAlertsIntoExistingIncident"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "resolveIncidentWhenAllLinkedAlertsResolved"`,
    );
  }
}
