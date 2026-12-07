import ServerAlertDestinationPost, {
  ServerAlertDestinationPostResult,
} from "./ServerAlertDestinationPost";
import AlertService from "../../Services/AlertService";
import AlertSeverityService from "../../Services/AlertSeverityService";
import AlertStateService from "../../Services/AlertStateService";
import LabelService from "../../Services/LabelService";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import Label from "../../../Models/DatabaseModels/Label";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { Red500 } from "../../../Types/BrandColors";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ServerAlertDestinationEvents, {
  ServerAlertDestinationEvent,
} from "../../../Types/ServerSending/ServerAlertDestinationEvents";
import {
  ONEUPTIME_SERVER_ALERT_LABEL,
  ServerAlertDestination,
  ServerAlertDestinationKind,
} from "../../../Types/ServerSending/ServerAlertDestinations";

/*
 * A ONEUPTIME PROJECT AS AN ALERT DESTINATION (#12789).
 *
 * OneUptime is an alerting product, with on-call policies, escalation and
 * acknowledgement: its own alerts can page the rota that owns the
 * platform. Each finding that opens - each subject that stops working -
 * opens an alert in the project, labelled oneuptime-server, at the
 * project's most severe alert severity: the project's alert on-call rules
 * page whom they say, and the on-call policy the destination names is
 * paged too. When it clears, the alert is resolved.
 *
 * Another OneUptime, or OneUptime Cloud, through its API with a project
 * API key (`apikey`: the key names the project) - what the card
 * recommends, as a project on this server goes down with it. A project on
 * this server, through its services, as OneUptime itself.
 */

export interface ServerAlertOpened {
  alertId: string | null;
  // Why no alert was opened; null when one was.
  said: string | null;
}

export interface ServerAlertResolved {
  took: boolean;
  said: string | null;
}

// What a OneUptime project is asked: open an alert, and resolve it.
export interface ServerAlertOneUptimeTarget {
  open(event: ServerAlertDestinationEvent): Promise<ServerAlertOpened>;
  resolve(alertId: string): Promise<ServerAlertResolved>;
}

// An ID as an API answers it: a string, or an ObjectID's JSON.
const readId: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value === "string" && value) {
    return value;
  }

  if (value && typeof value === "object" && !Array.isArray(value)) {
    const inner: unknown = (value as Record<string, unknown>)["value"];

    return typeof inner === "string" && inner ? inner : null;
  }

  return null;
};

const getErrorMessage: (error: unknown) => string = (
  error: unknown,
): string => {
  return error instanceof Error && error.message
    ? error.message
    : String(error);
};

// A project on this server, as OneUptime itself.
export class ProjectOnThisServerTarget implements ServerAlertOneUptimeTarget {
  private readonly projectId: ObjectID;
  private readonly onCallPolicyId: ObjectID | null;

  public constructor(destination: ServerAlertDestination) {
    this.projectId = new ObjectID(destination.projectId || "");
    this.onCallPolicyId = destination.onCallPolicyId
      ? new ObjectID(destination.onCallPolicyId)
      : null;
  }

  public async open(
    event: ServerAlertDestinationEvent,
  ): Promise<ServerAlertOpened> {
    try {
      const severity: AlertSeverity | null =
        await AlertSeverityService.findOneBy({
          query: { projectId: this.projectId },
          select: { _id: true },
          sort: { order: SortOrder.Ascending },
          props: { isRoot: true },
        });

      if (!severity?.id) {
        return {
          alertId: null,
          said: "The project has no alert severity to open the alert at.",
        };
      }

      const alert: Alert = new Alert();
      alert.projectId = this.projectId;
      alert.title = ServerAlertDestinationEvents.toAlertTitle(event);
      alert.description =
        ServerAlertDestinationEvents.toAlertDescription(event);
      alert.alertSeverityId = severity.id;
      alert.isCreatedAutomatically = true;

      const label: Label | null = await this.getLabel();

      if (label) {
        alert.labels = [label];
      }

      if (this.onCallPolicyId) {
        const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
        policy.id = this.onCallPolicyId;
        alert.onCallDutyPolicies = [policy];
      }

      const created: Alert = await AlertService.create({
        data: alert,
        props: { isRoot: true },
      });

      return { alertId: created.id?.toString() || null, said: null };
    } catch (error) {
      return { alertId: null, said: getErrorMessage(error) };
    }
  }

  public async resolve(alertId: string): Promise<ServerAlertResolved> {
    try {
      const alert: Alert | null = await AlertService.findOneById({
        id: new ObjectID(alertId),
        select: { _id: true, projectId: true },
        props: { isRoot: true },
      });

      // Deleted meanwhile: nothing is left to resolve.
      if (!alert?.projectId) {
        return { took: true, said: null };
      }

      const resolved: AlertState =
        await AlertStateService.getResolvedAlertState({
          projectId: alert.projectId,
          props: { isRoot: true },
        });

      await AlertService.changeAlertState({
        projectId: alert.projectId,
        alertId: new ObjectID(alertId),
        alertStateId: resolved.id!,
        notifyOwners: true,
        rootCause: undefined,
        stateChangeLog: undefined,
        props: { isRoot: true },
      });

      return { took: true, said: null };
    } catch (error) {
      return { took: false, said: getErrorMessage(error) };
    }
  }

  // The project's oneuptime-server label, made the first time.
  private async getLabel(): Promise<Label | null> {
    const found: Label | null = await LabelService.findOneBy({
      query: { projectId: this.projectId, name: ONEUPTIME_SERVER_ALERT_LABEL },
      select: { _id: true },
      props: { isRoot: true },
    });

    if (found) {
      return found;
    }

    try {
      const label: Label = new Label();
      label.projectId = this.projectId;
      label.name = ONEUPTIME_SERVER_ALERT_LABEL;
      label.color = Red500;
      label.description =
        "Alerts OneUptime opens about the server it runs on (Outage Notifications).";

      return await LabelService.create({
        data: label,
        props: { isRoot: true },
      });
    } catch {
      // The alert is opened without it: its words and its title say what it is.
      return null;
    }
  }
}

// Another OneUptime, or OneUptime Cloud, through its API with a project API key.
export class RemoteOneUptimeTarget implements ServerAlertOneUptimeTarget {
  private readonly baseUrl: string;
  private readonly apiKey: string;
  private readonly onCallPolicyId: string | null;

  public constructor(destination: ServerAlertDestination) {
    this.baseUrl = (destination.url || "").replace(/\/+$/, "");
    this.apiKey = destination.key || "";
    this.onCallPolicyId = destination.onCallPolicyId || null;
  }

  public async open(
    event: ServerAlertDestinationEvent,
  ): Promise<ServerAlertOpened> {
    const severities: ServerAlertDestinationPostResult = await this.call(
      "/alert-severity/get-list",
      {
        query: {},
        select: { _id: true, order: true },
        sort: { order: SortOrder.Ascending },
        limit: 1,
        skip: 0,
      },
    );

    if (!severities.took) {
      return { alertId: null, said: severities.said };
    }

    const severityId: string | null = readId(
      this.readList(severities.data)[0]?.["_id"],
    );

    if (!severityId) {
      return {
        alertId: null,
        said: "The project has no alert severity to open the alert at.",
      };
    }

    const labelId: string | null = await this.getLabelId();

    const data: JSONObject = {
      title: ServerAlertDestinationEvents.toAlertTitle(event),
      description: ServerAlertDestinationEvents.toAlertDescription(event),
      alertSeverityId: severityId,
    };

    if (labelId) {
      data["labels"] = [{ _id: labelId }];
    }

    if (this.onCallPolicyId) {
      data["onCallDutyPolicies"] = [{ _id: this.onCallPolicyId }];
    }

    const created: ServerAlertDestinationPostResult = await this.call(
      "/alert",
      { data: data },
    );

    if (!created.took) {
      return { alertId: null, said: created.said };
    }

    const alertId: string | null = readId(
      (created.data as JSONObject | null)?.["_id"],
    );

    return alertId
      ? { alertId: alertId, said: null }
      : {
          alertId: null,
          said: "The OneUptime did not say which alert it opened.",
        };
  }

  public async resolve(alertId: string): Promise<ServerAlertResolved> {
    const states: ServerAlertDestinationPostResult = await this.call(
      "/alert-state/get-list",
      {
        query: { isResolvedState: true },
        select: { _id: true, order: true },
        sort: { order: SortOrder.Ascending },
        limit: 1,
        skip: 0,
      },
    );

    if (!states.took) {
      return { took: false, said: states.said };
    }

    const stateId: string | null = readId(
      this.readList(states.data)[0]?.["_id"],
    );

    if (!stateId) {
      return {
        took: false,
        said: "The project has no resolved alert state.",
      };
    }

    const timeline: ServerAlertDestinationPostResult = await this.call(
      "/alert-state-timeline",
      { data: { alertId: alertId, alertStateId: stateId } },
    );

    return { took: timeline.took, said: timeline.said };
  }

  // The project's oneuptime-server label, made the first time; null when it cannot be.
  private async getLabelId(): Promise<string | null> {
    const found: ServerAlertDestinationPostResult = await this.call(
      "/label/get-list",
      {
        query: { name: ONEUPTIME_SERVER_ALERT_LABEL },
        select: { _id: true },
        limit: 1,
        skip: 0,
      },
    );

    const foundId: string | null = found.took
      ? readId(this.readList(found.data)[0]?.["_id"])
      : null;

    if (foundId) {
      return foundId;
    }

    const created: ServerAlertDestinationPostResult = await this.call(
      "/label",
      {
        data: {
          name: ONEUPTIME_SERVER_ALERT_LABEL,
          color: Red500.toString(),
          description:
            "Alerts OneUptime opens about a server it runs on (Outage Notifications).",
        },
      },
    );

    return created.took
      ? readId((created.data as JSONObject | null)?.["_id"])
      : null;
  }

  private async call(
    route: string,
    body: JSONObject,
  ): Promise<ServerAlertDestinationPostResult> {
    return await ServerAlertDestinationPost.send({
      url: `${this.baseUrl}/api${route}`,
      body: body,
      headers: { apikey: this.apiKey },
    });
  }

  private readList(data: JSONObject | JSONArray | null): Array<JSONObject> {
    const list: unknown =
      data && !Array.isArray(data) ? (data as JSONObject)["data"] : null;

    return Array.isArray(list)
      ? (list.filter((item: unknown): boolean => {
          return Boolean(item) && typeof item === "object";
        }) as Array<JSONObject>)
      : [];
  }
}

export const getServerAlertOneUptimeTarget: (
  destination: ServerAlertDestination,
) => ServerAlertOneUptimeTarget | null = (
  destination: ServerAlertDestination,
): ServerAlertOneUptimeTarget | null => {
  switch (destination.kind) {
    case ServerAlertDestinationKind.ProjectOnThisServer:
      return new ProjectOnThisServerTarget(destination);
    case ServerAlertDestinationKind.RemoteOneUptime:
      return new RemoteOneUptimeTarget(destination);
    default:
      return null;
  }
};
