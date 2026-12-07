import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * A price for the fast model (#12611).
 *
 *  - LlmProvider.fastModelCostPerMillionTokensInUSDCents: what a call on the
 *    provider's Fast Model Name costs per million tokens. AIService charges
 *    a global provider's fast calls this price instead of the provider's
 *    own (getCostPerMillionTokensForCall).
 *  - LlmLog.costPerMillionTokensInUSDCents: the price a billed call was
 *    charged at.
 *
 * The statements are the ones npm run generate-postgres-migration writes for
 * a nullable integer column of each model. Nullable with no default: adding
 * them rewrites no row, and a provider without a fast model price charges
 * its fast calls its own price, as before.
 */
export class AddLlmProviderFastModelCost1809188920000
  implements MigrationInterface
{
  public name: string = "AddLlmProviderFastModelCost1809188920000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "LlmProvider" ADD "fastModelCostPerMillionTokensInUSDCents" integer`,
    );
    await queryRunner.query(
      `ALTER TABLE "LlmLog" ADD "costPerMillionTokensInUSDCents" integer`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "LlmLog" DROP COLUMN "costPerMillionTokensInUSDCents"`,
    );
    await queryRunner.query(
      `ALTER TABLE "LlmProvider" DROP COLUMN "fastModelCostPerMillionTokensInUSDCents"`,
    );
  }
}
