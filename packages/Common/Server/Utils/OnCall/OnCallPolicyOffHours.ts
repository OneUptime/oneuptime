import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import { OffHoursAt } from "../../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyScheduleService, {
  ScheduleLayerProps,
  ScheduleLayerReads,
} from "../../Services/OnCallDutyPolicyScheduleService";
import logger, { LogAttributes } from "../Logger";

/*
 * THE SCHEDULE OF A POLICY WHOSE ON-CALL HOURS BEGIN FIRST, OF THOSE IN
 * THEIR OFF HOURS NOW (#12654).
 *
 * A run that went through its policy's levels and reached nobody used to
 * end having notified nobody. When one of the policy's schedules covers
 * only its layers' active hours and is outside them - nobody is meant to be
 * on call in it now - the run waits for its on-call hours to begin instead,
 * and pages again from its first level then (OnCallEscalationAdvance). The
 * schedules are the ones its escalation rules page, by their on-call person
 * or the next in their rotation; when several are in their off hours, the
 * run waits for the first whose hours begin. If nobody is on call then
 * either, it waits for the next one's.
 *
 * Never throws: a schedule that cannot be read is not in its off hours, and
 * a run that cannot tell ends as it did - it does not wait for hours nobody
 * can say begin.
 */

export interface OnCallPolicyScheduleOffHours {
  scheduleId: ObjectID;
  scheduleName: string;
  // The zone the schedule's hours are told in; none for server time.
  timezone: string | undefined;
  // When its on-call hours begin: after `at`.
  onCallHoursBeginAt: Date;
}

export default class OnCallPolicyOffHours {
  public static async getFirstToBegin(data: {
    projectId: ObjectID;
    onCallDutyPolicyId: ObjectID;
    at: Date;
  }): Promise<OnCallPolicyScheduleOffHours | null> {
    let rows: Array<OnCallDutyPolicyEscalationRuleSchedule> = [];

    try {
      rows = await OnCallDutyPolicyEscalationRuleScheduleService.findBy({
        query: {
          projectId: data.projectId,
          onCallDutyPolicyId: data.onCallDutyPolicyId,
        },
        select: {
          onCallDutyPolicyScheduleId: true,
          onCallDutyPolicySchedule: {
            name: true,
            timezone: true,
          },
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      logger.error(
        `Could not read the schedules of on-call policy ${data.onCallDutyPolicyId.toString()} to tell whether they are in their off hours.`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      logger.error(err as Error);
      return null;
    }

    // Each schedule once, however many of its rules page it.
    const seen: Set<string> = new Set<string>();
    const layerReads: ScheduleLayerReads = new Map<
      string,
      Promise<ScheduleLayerProps>
    >();
    let first: OnCallPolicyScheduleOffHours | null = null;

    for (const row of rows) {
      const scheduleId: ObjectID | undefined = row.onCallDutyPolicyScheduleId;

      if (!scheduleId || seen.has(scheduleId.toString().toLowerCase())) {
        continue;
      }

      seen.add(scheduleId.toString().toLowerCase());

      let offHours: OffHoursAt;

      try {
        offHours = await OnCallDutyPolicyScheduleService.getOffHoursInSchedule(
          scheduleId,
          { at: data.at, layerReads: layerReads },
        );
      } catch (err) {
        logger.error(
          `Could not tell whether on-call schedule ${scheduleId.toString()} is in its off hours; taking it as not.`,
          {
            projectId: data.projectId.toString(),
            onCallDutyPolicyScheduleId: scheduleId.toString(),
          } as LogAttributes,
        );
        logger.error(err as Error);
        continue;
      }

      if (
        !offHours.isOffHours ||
        !offHours.onCallHoursBeginAt ||
        offHours.onCallHoursBeginAt.getTime() <= data.at.getTime()
      ) {
        continue;
      }

      if (
        !first ||
        offHours.onCallHoursBeginAt.getTime() <
          first.onCallHoursBeginAt.getTime()
      ) {
        first = {
          scheduleId: scheduleId,
          scheduleName: row.onCallDutyPolicySchedule?.name || "",
          timezone:
            row.onCallDutyPolicySchedule?.timezone?.toString() || undefined,
          onCallHoursBeginAt: offHours.onCallHoursBeginAt,
        };
      }
    }

    return first;
  }
}
