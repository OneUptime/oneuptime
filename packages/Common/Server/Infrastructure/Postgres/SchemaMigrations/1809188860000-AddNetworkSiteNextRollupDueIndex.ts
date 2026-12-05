import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration, with its CREATE INDEX handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing tables").
 *
 * The network sites whose rollup is due, the one due longest first, as
 * NetworkSite:RecomputeStaleRollups reads them every five minutes (#12374):
 * as many index entries as it rolls up, where it used to read the sites
 * not rolled up in ten minutes - every site, on a quiet estate.
 *
 * Built CONCURRENTLY, outside a transaction: "NetworkSite" is written by
 * every rollup, and a plain CREATE INDEX would hold those writes for the
 * whole build.
 */
export class AddNetworkSiteNextRollupDueIndex1809188860000
  implements MigrationInterface
{
  public name: string = "AddNetworkSiteNextRollupDueIndex1809188860000";

  // CREATE / DROP INDEX CONCURRENTLY cannot run inside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_e3e2741895b581a80c8743913b" ON "NetworkSite" ("nextRollupDueAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e3e2741895b581a80c8743913b"`,
    );
  }
}
