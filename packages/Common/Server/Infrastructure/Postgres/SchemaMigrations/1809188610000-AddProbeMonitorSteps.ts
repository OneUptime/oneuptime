import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * THE STEPS A PROBE IS HANDED, KEPT BESIDE THE MONITOR'S OWN (#12302).
 *
 * A probe's claim handed each monitor with its steps read whole - the
 * criteria with their incident and alert templates, usually TOASTed - only
 * to take the criteria out again (ClaimedMonitor.stripCriteriaForProbe).
 * "probeMonitorSteps" keeps the steps as the probe is handed them, and
 * "probeMonitorStepsVersion" which way of making them made them
 * (Monitor.probeMonitorSteps). The claim reads them in place of the whole
 * steps, makes them when they are missing, and writes them back
 * (MonitorProbeService.attachMonitorStepsToClaimedRows).
 *
 * The two columns are generated from the model: nullable, with no default,
 * so adding them rewrites nothing. The rest is written by hand. Postgres
 * empties them, so no write can leave them made from older steps than the
 * monitor holds - hooked or hook-free, a data migration's, a restore's, or
 * one from a server still running the previous release while this one rolls
 * out - in the same statement as the write:
 *
 *   - CLEAR_FUNCTION sets both to NULL on the row being written;
 *   - INSERT_TRIGGER runs it before a monitor is inserted with them set (a
 *     copy of a whole row, a restore); an insert that leaves them out - every
 *     monitor created - does not fire it;
 *   - UPDATE_TRIGGER runs it before an update that changes the monitor's
 *     steps or type while they are set. An UPDATE that writes neither
 *     column - every status, heartbeat and probe result write, and the
 *     claim's own write of these two - does not fire it at all.
 *
 * The claim writes them only onto the version of the row it read the steps
 * from (its xmin), under the row's lock, so a write that lands between its
 * read and its write is never undone.
 *
 * CREATE TRIGGER takes SHARE ROW EXCLUSIVE on "Monitor" only for this short
 * transaction; nothing is backfilled - the claim makes each monitor's on
 * its first check.
 */

export const CLEAR_FUNCTION: string = "clear_probe_monitor_steps_1809188610000";
export const INSERT_TRIGGER: string =
  "TRG_clear_probe_monitor_steps_insert_1809188610000";
export const UPDATE_TRIGGER: string =
  "TRG_clear_probe_monitor_steps_update_1809188610000";

export const CREATE_CLEAR_FUNCTION: string = `CREATE FUNCTION "${CLEAR_FUNCTION}"()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
  NEW."probeMonitorSteps" := NULL;
  NEW."probeMonitorStepsVersion" := NULL;
  RETURN NEW;
END;
$$`;

export const CREATE_INSERT_TRIGGER: string = `CREATE TRIGGER "${INSERT_TRIGGER}"
BEFORE INSERT ON "Monitor"
FOR EACH ROW
WHEN (NEW."probeMonitorSteps" IS NOT NULL OR NEW."probeMonitorStepsVersion" IS NOT NULL)
EXECUTE FUNCTION "${CLEAR_FUNCTION}"()`;

export const CREATE_UPDATE_TRIGGER: string = `CREATE TRIGGER "${UPDATE_TRIGGER}"
BEFORE UPDATE OF "monitorSteps", "monitorType" ON "Monitor"
FOR EACH ROW
WHEN (
  (NEW."probeMonitorSteps" IS NOT NULL OR NEW."probeMonitorStepsVersion" IS NOT NULL)
  AND (
    OLD."monitorSteps" IS DISTINCT FROM NEW."monitorSteps"
    OR OLD."monitorType" IS DISTINCT FROM NEW."monitorType"
  )
)
EXECUTE FUNCTION "${CLEAR_FUNCTION}"()`;

export class AddProbeMonitorSteps1809188610000 implements MigrationInterface {
  public name: string = "AddProbeMonitorSteps1809188610000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Monitor" ADD "probeMonitorSteps" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "Monitor" ADD "probeMonitorStepsVersion" integer`,
    );
    await queryRunner.query(CREATE_CLEAR_FUNCTION);
    await queryRunner.query(CREATE_INSERT_TRIGGER);
    await queryRunner.query(CREATE_UPDATE_TRIGGER);
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`DROP TRIGGER "${UPDATE_TRIGGER}" ON "Monitor"`);
    await queryRunner.query(`DROP TRIGGER "${INSERT_TRIGGER}" ON "Monitor"`);
    await queryRunner.query(`DROP FUNCTION "${CLEAR_FUNCTION}"()`);
    await queryRunner.query(
      `ALTER TABLE "Monitor" DROP COLUMN "probeMonitorStepsVersion"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Monitor" DROP COLUMN "probeMonitorSteps"`,
    );
  }
}
