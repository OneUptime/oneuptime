import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * When a scheduled backup that a restart cut short runs again (#12911,
 * BackupSetting.retryBackupAt): the Enterprise Edition's backup scheduler
 * runs it once, about 10 minutes later, instead of waiting a day or a week
 * for the schedule. Nullable, with no default and no index, on a table of
 * one row.
 */
export class AddBackupSettingRetryBackupAt1809283000000
  implements MigrationInterface
{
  public name: string = "AddBackupSettingRetryBackupAt1809283000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "BackupSetting" ADD "retryBackupAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "BackupSetting" DROP COLUMN "retryBackupAt"`,
    );
  }
}
