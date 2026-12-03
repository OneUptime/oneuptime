import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";
import AppMetrics from "../Telemetry/AppMetrics";

/*
 * A SCHEDULED MAINTENANCE EVENT THE WORKER COULD NOT START OR END ON TIME.
 *
 * Every minute the worker moves the events whose start time has passed into
 * their project's ongoing state (ScheduledMaintenance:ChangeStateToOngoing)
 * and those whose end time has passed into its ended state
 * (ScheduledMaintenance:ChangeStateToEnded), one after another, across every
 * project. One event whose move threw used to end the whole run, and the
 * same event threw first again on every run after: no later event of any
 * project was started or ended - their monitors were never held or given
 * back, their subscribers never told.
 *
 * So each event is moved on its own: one that fails is logged with its id
 * and project, counted (AppMetrics.getScheduledMaintenanceStateChangeFailureCounter,
 * by the state it was moving to), and tried again on the next run, while
 * the run goes on to the next event. Never throws.
 */

// The state the worker was moving an event into.
export enum ScheduledMaintenanceStateChange {
  Ongoing = "ongoing",
  Ended = "ended",
}

export const SCHEDULED_MAINTENANCE_STATE_CHANGE_ATTRIBUTE: string =
  "scheduled_maintenance.state_change";

function describeError(error: unknown): string {
  if (error instanceof Error) {
    return error.message || error.name;
  }

  return String(error);
}

export default class ScheduledMaintenanceStateChangeFailures {
  public static report(data: {
    change: ScheduledMaintenanceStateChange;
    eventId: ObjectID | string | undefined;
    projectId: ObjectID | string | undefined;
    error: unknown;
  }): void {
    const eventId: string = data.eventId?.toString() || "";

    try {
      const attributes: LogAttributes = {
        projectId: data.projectId?.toString(),
        scheduledMaintenanceId: eventId,
      };

      logger.error(
        `Scheduled maintenance event ${eventId} of project ${data.projectId?.toString() || ""} could not be ${
          data.change === ScheduledMaintenanceStateChange.Ongoing
            ? "started"
            : "ended"
        } on time; it is tried again on the next run, and the events after it are moved: ${describeError(
          data.error,
        )}`,
        attributes,
      );

      if (data.error instanceof Error) {
        logger.error(data.error, attributes);
      }
    } catch {
      // Logging is best effort: the count below still says it happened.
    }

    try {
      AppMetrics.getScheduledMaintenanceStateChangeFailureCounter().add(1, {
        [SCHEDULED_MAINTENANCE_STATE_CHANGE_ATTRIBUTE]: data.change,
      });
    } catch {
      // A metric is best effort.
    }
  }
}
