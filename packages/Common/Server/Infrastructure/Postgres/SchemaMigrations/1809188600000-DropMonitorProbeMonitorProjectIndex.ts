import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12208) after
 * @Index(["monitorId", "projectId"]) came off the MonitorProbe model. Every
 * probe claim moves a monitor probe's "nextPingAt", which is indexed, so no
 * claim is a HOT update: each one writes a new entry into every index on
 * the table. ("monitorId", "probeId") leads with the same column, and a
 * monitor has a row for each of its probes - a handful - so it serves every
 * read by the monitor, within its project or not, and the ON DELETE
 * CASCADE of a monitor just as well: this one cost every claim one of its
 * five index writes for nothing.
 *
 * Dropped online (DROP INDEX CONCURRENTLY), outside a transaction: probes
 * claim and store results on "MonitorProbe" all the time, and a plain DROP
 * INDEX would queue every one of them behind it. Safe to run again after a
 * stop part way: an index already gone is left gone.
 */
export class DropMonitorProbeMonitorProjectIndex1809188600000
  implements MigrationInterface
{
  public name: string = "DropMonitorProbeMonitorProjectIndex1809188600000";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ac648c5f1961bc1d5ec1ba21bd"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so the build
   * is a plain one. In the index's own column order, as
   * 1753377161288-MigrationName built it: the generator wrote ("projectId",
   * "monitorId"), as TypeORM reads an index's columns in the table's order.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_ac648c5f1961bc1d5ec1ba21bd" ON "MonitorProbe" ("monitorId", "projectId") `,
    );
  }
}
