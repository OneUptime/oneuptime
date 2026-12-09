import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * When a Runner that went offline was last found silent (#12963,
 * Runner.markedOfflineAt): what Workers Runner:UpdateLiveStatus keeps so a
 * Runner's owners are told once that it went offline and once that it is
 * back. Nullable, with no default and no index: a new column with nothing
 * to write, on a small table, and one a heartbeat never touches.
 */
export class AddRunnerMarkedOfflineAt1809323000000
  implements MigrationInterface
{
  public name: string = "AddRunnerMarkedOfflineAt1809323000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Runner" ADD "markedOfflineAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Runner" DROP COLUMN "markedOfflineAt"`,
    );
  }
}
