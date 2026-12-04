import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration, with its CREATE INDEX handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing tables").
 *
 * The source maps that name a stored JSON, found by its hash (#12293). Once
 * maps are deleted, TelemetrySourceMapContentService.forgetUnnamed deletes
 * the JSON they named that no map names any more. It looks for such a map
 * through this index; without it, it would read every map the service has.
 *
 * Built CONCURRENTLY, outside a transaction: every upload and the daily
 * retention purge write "TelemetrySourceMap", and a plain CREATE INDEX
 * would hold those writes for the whole build.
 */
export class AddTelemetrySourceMapContentHashIndex1809188910000
  implements MigrationInterface
{
  public name: string = "AddTelemetrySourceMapContentHashIndex1809188910000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_ddfc31c2f73743ccf5940f69d4" ON "TelemetrySourceMap" ("contentHash") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ddfc31c2f73743ccf5940f69d4"`,
    );
  }
}
