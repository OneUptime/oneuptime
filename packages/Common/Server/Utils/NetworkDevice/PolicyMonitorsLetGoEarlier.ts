import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "../../Services/DatabaseService";
import MonitorService from "../../Services/MonitorService";

/*
 * THE ALERT POLICY A MONITOR WAS LET GO FROM, FOR ONE LET GO BEFORE THAT WAS
 * RECORDED (issue #11541).
 *
 * A person who moves an alert policy's monitor to another template, or
 * unlinks it, makes it theirs, and the policy gives its device no other
 * monitor. Since #11541 the write that lets it go keeps the policy on it
 * (Monitor.releasedFromNetworkAlertPolicyId), and the engine knows it by
 * that whatever template the policy names. A monitor let go before that
 * the engine still knows only by the template it was created from being
 * the policy's: pointed at another template, the policy would give its
 * device a second monitor beside it.
 *
 * So for every monitor a policy's engine counts as moved off it by a person
 * now - a device's monitor no policy owns, created from the template a
 * policy of its project names and no longer linked to it
 * (NetworkAlertPolicyEngineService.isPolicyMonitorMovedByAPerson) - that
 * policy is recorded as the one it was let go from. Nothing else changes:
 * the engine made the same decision for it the day before, and goes on
 * making it once the policy is pointed elsewhere. A monitor whose policy
 * was pointed at another template before this ran names a template no
 * policy names any more, and nothing can tell whose it was: it is left as
 * it is.
 *
 * One statement: only the few monitors a person took are written. Written
 * only while each is still let go and names no policy, so it runs any
 * number of times, and a monitor a policy took back meanwhile is left to it.
 */
export const RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL: string = `UPDATE "Monitor" AS "monitor" SET "releasedFromNetworkAlertPolicyId" = "policy"."_id" FROM "NetworkAlertPolicy" AS "policy" WHERE "monitor"."networkAlertPolicyId" IS NULL AND "monitor"."releasedFromNetworkAlertPolicyId" IS NULL AND "monitor"."autoProvisionedNetworkDeviceId" IS NOT NULL AND "monitor"."createdFromMonitorTemplateId" IS NOT NULL AND "monitor"."monitorTemplateId" IS DISTINCT FROM "monitor"."createdFromMonitorTemplateId" AND "monitor"."deletedAt" IS NULL AND "policy"."projectId" = "monitor"."projectId" AND "policy"."monitorTemplateId" = "monitor"."createdFromMonitorTemplateId" AND "policy"."deletedAt" IS NULL RETURNING "monitor"."_id"`;

// Taken from the service, so a caller in another package shares its typeorm.
type ModelRepository = ReturnType<DatabaseService<BaseModel>["getRepository"]>;

export default class PolicyMonitorsLetGoEarlier {
  // How many monitors had their policy recorded.
  public static async record(): Promise<number> {
    const repository: ModelRepository = (
      MonitorService as unknown as DatabaseService<BaseModel>
    ).getRepository();

    return PolicyMonitorsLetGoEarlier.countRows(
      await repository.manager.query(RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL),
    );
  }

  /*
   * TypeORM answers an UPDATE ... RETURNING on Postgres with [rows, count];
   * a driver that hands back the rows alone is counted by them.
   */
  public static countRows(result: unknown): number {
    if (
      Array.isArray(result) &&
      result.length === 2 &&
      Array.isArray(result[0]) &&
      typeof result[1] === "number"
    ) {
      return result[1];
    }

    return Array.isArray(result) ? result.length : 0;
  }
}
