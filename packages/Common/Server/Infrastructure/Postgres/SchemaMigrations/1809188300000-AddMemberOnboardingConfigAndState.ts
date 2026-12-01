import { MigrationInterface, QueryRunner } from "typeorm";

export class AddMemberOnboardingConfigAndState1809188300000
  implements MigrationInterface
{
  public name = "AddMemberOnboardingConfigAndState1809188300000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "memberOnboardingConfig" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "ProjectUserPreference" ADD "memberOnboardingState" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ProjectUserPreference" DROP COLUMN "memberOnboardingState"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "memberOnboardingConfig"`,
    );
  }
}
