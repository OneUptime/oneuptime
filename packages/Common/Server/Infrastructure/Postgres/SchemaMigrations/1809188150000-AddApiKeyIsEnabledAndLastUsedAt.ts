import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Adds a kill-switch (`isEnabled`, default true) and last-used visibility
 * (`lastUsedAt`, nullable) to project API keys (#11686), matching
 * TelemetryIngestionKey so administrators can safely pause or retire keys
 * without breaking existing keys during upgrade.
 */
export class AddApiKeyIsEnabledAndLastUsedAt1809188150000
  implements MigrationInterface
{
  public name: string = "AddApiKeyIsEnabledAndLastUsedAt1809188150000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ApiKey" ADD "isEnabled" boolean NOT NULL DEFAULT true`,
    );
    await queryRunner.query(
      `ALTER TABLE "ApiKey" ADD "lastUsedAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "ApiKey" DROP COLUMN "lastUsedAt"`);
    await queryRunner.query(`ALTER TABLE "ApiKey" DROP COLUMN "isEnabled"`);
  }
}
