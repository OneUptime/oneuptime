import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * LlmProvider gained fastModelName (#12383): a smaller model of the same
 * provider for OneUptime AI's short, bounded calls - the confidence
 * classification and the grade after an investigation, a postmortem
 * template pick, an Ask AI title, and Data Security's group names, owner
 * proposals and field suggestions (AILogRequest.useFastModel). The
 * statement is the one npm run generate-postgres-migration writes for a
 * nullable short text column of the model, as it wrote AIRun.modelName's
 * (AddAIRunModelName).
 *
 * Nullable with no default: adding it rewrites no row, and every provider
 * that has none sends those calls to its Model Name, as before.
 */
export class AddLlmProviderFastModelName1809188660000
  implements MigrationInterface
{
  public name: string = "AddLlmProviderFastModelName1809188660000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "LlmProvider" ADD "fastModelName" character varying(100)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "LlmProvider" DROP COLUMN "fastModelName"`,
    );
  }
}
