import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered.
 *
 * The newest OneUptime version whose migrations completed on this
 * installation (#12864): the migrate Job reads it before it migrates
 * anything and refuses an upgrade that skips a major version from it
 * (Utils/Database/MigratedVersion.ts). Nullable, with no default: nothing
 * to fill, and GlobalConfig holds one row.
 */
export class AddLastMigratedVersionToGlobalConfig1809254000000
  implements MigrationInterface
{
  public name: string = "AddLastMigratedVersionToGlobalConfig1809254000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "lastMigratedVersion" character varying(100)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "lastMigratedVersion"`,
    );
  }
}
