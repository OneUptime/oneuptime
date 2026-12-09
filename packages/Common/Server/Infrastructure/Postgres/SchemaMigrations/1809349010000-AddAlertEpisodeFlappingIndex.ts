import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration alongside
 * AddAlertFlappingAndGroupingControls1809349000000, and moved into a
 * migration of its own: "AlertEpisode" already holds rows, so the partial
 * index on flapping episodes is built online without blocking writers.
 */
export class AddAlertEpisodeFlappingIndex1809349010000
  implements MigrationInterface
{
  public name: string = "AddAlertEpisodeFlappingIndex1809349010000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_d84bc41899fe9bcfd53f60c52e" ON "AlertEpisode" ("projectId", "isFlapping") WHERE "isFlapping" = true AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d84bc41899fe9bcfd53f60c52e"`,
    );
  }
}
