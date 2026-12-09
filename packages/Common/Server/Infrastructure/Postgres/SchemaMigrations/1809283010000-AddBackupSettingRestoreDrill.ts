import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The weekly restore drill (#12907, BackupSetting.isDrillEnabled and
 * nextDrillAt): the Enterprise Edition's scheduler restores the newest
 * backup into scratch databases, checks it and drops them. Off for every
 * existing installation, as for a new one; when it runs next is the
 * scheduler's bookkeeping, nullable, with no index, on a table of one row.
 */
export class AddBackupSettingRestoreDrill1809283010000
  implements MigrationInterface
{
  public name: string = "AddBackupSettingRestoreDrill1809283010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "BackupSetting" ADD "isDrillEnabled" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "BackupSetting" ADD "nextDrillAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "BackupSetting" DROP COLUMN "nextDrillAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "BackupSetting" DROP COLUMN "isDrillEnabled"`,
    );
  }
}
