import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * How long a server keeps its monitors' status history (issue #12211,
 * Types/Retention/MonitorStatusHistoryRetention): each monitor's status
 * changes and feed. No default: every server, an upgraded one too, keeps
 * all of it, as before, until its master admin picks a length.
 */
export class AddMonitorStatusHistoryRetention1809189450000
  implements MigrationInterface
{
  public name: string = "AddMonitorStatusHistoryRetention1809189450000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "monitorStatusHistoryRetentionInDays" integer`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "monitorStatusHistoryRetentionInDays"`,
    );
  }
}
