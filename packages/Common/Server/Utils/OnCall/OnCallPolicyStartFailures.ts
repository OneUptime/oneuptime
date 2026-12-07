import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";
import AppMetrics from "../Telemetry/AppMetrics";
import NotificationDeliveryLedger from "../Telemetry/NotificationDeliveryLedger";
import {
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryLedgerOutcome,
} from "../../../Types/NotificationDelivery/NotificationDeliveryLedger";
import {
  NotificationMetricAttribute,
  NotificationTriggerType,
} from "../Telemetry/NotificationDeliveryMetrics";

/*
 * AN ON-CALL POLICY A NEW RECORD WAS TO PAGE, WHOSE RUN NEVER STARTED.
 *
 * A new incident, alert or episode pages its on-call policies side by side
 * (the record's on-call fan-out), each by a run of its own
 * (OnCallDutyPolicyService.executePolicy). The run's execution log is the
 * one lasting record of a page, and it is written last: a start that fails
 * before it - the database timing out, the policy deleted a moment before -
 * leaves nothing behind that says the policy paged nobody. The fan-outs
 * waited for every start with Promise.allSettled and read none of the
 * results, so such a failure was not even logged.
 *
 * Each start that fails is now logged, with the record's id and the
 * policy's, and counted (AppMetrics.getOnCallPolicyStartFailureCounter, by
 * the kind of record and whether the policy pages as responders or as
 * observers) so the platform's operator can alert on it. Nothing here pages
 * again: the record's on-call tab shows the runs that did start. Each is
 * counted in Valkey too, with or without an exporter, for OneUptime Health
 * > Delivery and Admin Health (NotificationDeliveryLedger, #12948).
 *
 * Never throws: reporting one failure must never cost another policy its
 * start, or the rest of the record's create.
 */

// Whether a policy's run pages its people as responders or as observers.
export enum OnCallPolicyPageRole {
  Responder = "responder",
  Observer = "observer",
}

// The attribute that says which, beside the record's kind.
export const ON_CALL_PAGE_ROLE_ATTRIBUTE: string = "on_call.page.role";

// The record the runs page about, by the run column that names it.
export interface OnCallPolicyStartRecord {
  triggeredByIncidentId?: ObjectID | undefined;
  triggeredByAlertId?: ObjectID | undefined;
  triggeredByAlertEpisodeId?: ObjectID | undefined;
  triggeredByIncidentEpisodeId?: ObjectID | undefined;
}

export interface OnCallPolicyStartFailure {
  projectId?: ObjectID | undefined;
  record: OnCallPolicyStartRecord;
  policyId: ObjectID | string;
  error: unknown;
  // Left out, the policy paged as responders, as every run always did.
  role?: OnCallPolicyPageRole | undefined;
}

interface RecordKind {
  column: keyof OnCallPolicyStartRecord;
  triggerType: NotificationTriggerType;
  // The log attribute that carries the record's id.
  logAttribute: string;
  // How the log line names the record.
  noun: string;
}

const RECORD_KINDS: ReadonlyArray<RecordKind> = [
  {
    column: "triggeredByIncidentId",
    triggerType: NotificationTriggerType.Incident,
    logAttribute: "incidentId",
    noun: "incident",
  },
  {
    column: "triggeredByAlertId",
    triggerType: NotificationTriggerType.Alert,
    logAttribute: "alertId",
    noun: "alert",
  },
  {
    column: "triggeredByIncidentEpisodeId",
    triggerType: NotificationTriggerType.IncidentEpisode,
    logAttribute: "incidentEpisodeId",
    noun: "incident episode",
  },
  {
    column: "triggeredByAlertEpisodeId",
    triggerType: NotificationTriggerType.AlertEpisode,
    logAttribute: "alertEpisodeId",
    noun: "alert episode",
  },
];

function kindOf(record: OnCallPolicyStartRecord): RecordKind | undefined {
  return RECORD_KINDS.find((kind: RecordKind): boolean => {
    return Boolean(record[kind.column]);
  });
}

function describeError(error: unknown): string {
  if (error instanceof Error) {
    return error.message || error.name;
  }

  return String(error);
}

export default class OnCallPolicyStartFailures {
  /*
   * Reads what Promise.allSettled handed back for the runs started for
   * `policyIds` - one result each, in the same order - and reports every
   * start that was rejected. Hands back the ids of those policies.
   */
  public static reportSettled(data: {
    projectId?: ObjectID | undefined;
    record: OnCallPolicyStartRecord;
    policyIds: ReadonlyArray<ObjectID | string>;
    results: ReadonlyArray<PromiseSettledResult<unknown>>;
    role?: OnCallPolicyPageRole | undefined;
  }): Array<string> {
    const failedPolicyIds: Array<string> = [];

    data.results.forEach(
      (result: PromiseSettledResult<unknown>, index: number): void => {
        if (result.status !== "rejected") {
          return;
        }

        const policyId: string = data.policyIds[index]?.toString() || "";

        failedPolicyIds.push(policyId);

        this.report({
          projectId: data.projectId,
          record: data.record,
          policyId: policyId,
          error: result.reason,
          role: data.role,
        });
      },
    );

    return failedPolicyIds;
  }

  // One run that could not be started: logged, and counted.
  public static report(failure: OnCallPolicyStartFailure): void {
    const kind: RecordKind | undefined = kindOf(failure.record);
    const role: OnCallPolicyPageRole =
      failure.role || OnCallPolicyPageRole.Responder;
    const policyId: string = failure.policyId?.toString() || "";
    const recordId: string = kind
      ? failure.record[kind.column]?.toString() || ""
      : "";

    try {
      const attributes: LogAttributes = {
        projectId: failure.projectId?.toString(),
        onCallDutyPolicyId: policyId,
      };

      if (kind && recordId) {
        attributes[kind.logAttribute] = recordId;
      }

      logger.error(
        `On-call policy ${policyId} could not be started${
          role === OnCallPolicyPageRole.Observer ? " as observers" : ""
        } for ${kind ? kind.noun : "a record"} ${recordId}: it paged nobody about it. ${describeError(
          failure.error,
        )}`,
        attributes,
      );

      if (failure.error instanceof Error) {
        logger.error(failure.error, attributes);
      }
    } catch {
      // Logging is best effort: the count below still says it happened.
    }

    try {
      const metricAttributes: Record<string, string> = {
        [ON_CALL_PAGE_ROLE_ATTRIBUTE]: role,
      };

      if (kind) {
        metricAttributes[NotificationMetricAttribute.TriggerType] =
          kind.triggerType;
      }

      AppMetrics.getOnCallPolicyStartFailureCounter().add(1, metricAttributes);
    } catch {
      // A metric is never worth a page: recording is best effort.
    }

    // Counted for OneUptime Health > Delivery: never throws, never waited for.
    NotificationDeliveryLedger.record({
      channel: NotificationDeliveryLedgerChannel.OnCallPolicy,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.NotStarted,
      reason: "",
      projectId: failure.projectId?.toString(),
    });
  }
}
