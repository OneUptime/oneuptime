import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * numbered.
 *
 * A health-log row's message as words each reader's language writes
 * (#12803, Types/InstallationHealth/InstanceHealthLogWords): its template
 * and the values that fill it, which OneUptime Health > Instance Logs
 * writes in the reader's language. Nullable with no default, so Postgres
 * adds them without rewriting the table; nothing is backfilled: a row
 * written before shows its message, in English, as it always did.
 */
export class AddInstanceHealthLogMessageWords1809217000000
  implements MigrationInterface
{
  public name: string = "AddInstanceHealthLogMessageWords1809217000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceHealthLog" ADD "messageTemplate" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "InstanceHealthLog" ADD "messageValues" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "InstanceHealthLog" DROP COLUMN "messageValues"`,
    );
    await queryRunner.query(
      `ALTER TABLE "InstanceHealthLog" DROP COLUMN "messageTemplate"`,
    );
  }
}
