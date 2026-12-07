import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The queues the queue's Valkey held jobs in when it lost what it held, with
 * how many each held (#12773): what OneUptime Health names besides the
 * telemetry, such as notifications not yet sent and workflow runs. Empty on
 * the stretches recorded before it.
 */
export class AddInstanceIngestLostQueues1809204000000
  implements MigrationInterface
{
  public name: string = "AddInstanceIngestLostQueues1809204000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceIngestLossPeriod" ADD "lostQueues" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceIngestLossPeriod" DROP COLUMN "lostQueues"`,
    );
  }
}
