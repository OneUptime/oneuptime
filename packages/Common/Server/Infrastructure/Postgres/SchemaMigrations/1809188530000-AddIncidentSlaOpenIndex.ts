import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated for the model (TypeORM's migration:generate statement): the
 * index of the open SLAs, which the SLA jobs page through every minute
 * (IncidentSlaDue, #12331). IncidentSla:CheckSlaBreaches and both reads of
 * IncidentSla:SendNoteReminders each read, a page at a time in _id order,
 * the open SLAs with something due:
 * `"resolvedAt" IS NULL AND "deletedAt" IS NULL AND <due> AND _id > $cursor
 * ORDER BY _id LIMIT 500`.
 *
 * Without it, the reminder reads, which filter on resolvedAt alone, scanned
 * every SLA ever written twice a minute: OneUptime Cloud keeps SLAs three
 * years, a self-hosted server for good. With it, each read goes through the
 * open SLAs only.
 *
 * Partial: an SLA leaves the index when its incident is resolved.
 *
 * IncidentSla already holds data, so the index is built online
 * (Docs/migrations/README.md): CONCURRENTLY, blocking no read or write. The
 * name and definition are the generated ones, so the drift check still
 * matches.
 */
export class AddIncidentSlaOpenIndex1809188530000
  implements MigrationInterface
{
  public name: string = "AddIncidentSlaOpenIndex1809188530000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_dfca55f7f9bd562088866fe209" ON "IncidentSla" ("_id") WHERE "resolvedAt" IS NULL AND "deletedAt" IS NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dfca55f7f9bd562088866fe209"`,
    );
  }
}
