import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Project.callMessageTemplate (#12547): the project's own call message,
 * which every on-call page's call says about its incident, alert or episode
 * where it said the title, filled in from the record
 * (Utils/Call/OnCallPageCallMessage). Who calls, the headline, the keys and
 * the goodbye stay OneUptime's.
 *
 * Nullable with no default, and nothing is backfilled: no project has a
 * message, so every call says its title exactly as it did. Adding a
 * nullable column with no default rewrites nothing.
 */
export class AddProjectCallMessageTemplate1809188610000
  implements MigrationInterface
{
  public name: string = "AddProjectCallMessageTemplate1809188610000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "callMessageTemplate" character varying(500)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "callMessageTemplate"`,
    );
  }
}
