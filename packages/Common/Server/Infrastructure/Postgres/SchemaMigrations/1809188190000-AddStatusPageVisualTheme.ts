import { MigrationInterface, QueryRunner } from "typeorm";

export class AddStatusPageVisualTheme1809188190000
  implements MigrationInterface
{
  public name = "AddStatusPageVisualTheme1809188190000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPage" ADD "visualTheme" character varying(100) DEFAULT 'Modern'`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPage" DROP COLUMN "visualTheme"`,
    );
  }
}
