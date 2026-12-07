import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import AlertService from "../../../Server/Services/AlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import MonitorCreateAdditionsUtil, {
  MonitorCreateAdditions,
} from "../../../Server/Utils/Monitor/MonitorCreateAdditions";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

// The owners a create hands over, as its chain adds them.
interface HandedOverOwners {
  userIds: Array<ObjectID>;
  teamIds: Array<ObjectID>;
  notify: boolean;
}

/*
 * What a new incident's or alert's chain adds of what the monitor that
 * opened it handed over with its create (#12533), for suites that stand in
 * for IncidentService.create or AlertService.create and so never run its
 * chain. The monitor adds nothing once the create has returned: its
 * criteria's and its network device's owners, notified, go with the create,
 * and so does the rest (MonitorCreateAdditions) - what the rules on an
 * OpenStack project or domain add, who is to be told of an incident, its
 * criteria's member roles, what a data alert is about.
 *
 * Added here as the chain's first steps add them, in its order (the
 * services' onCreateSuccess): the rest first, then the owners handed over.
 * As there, the rest is read only from a root create, and its owners are
 * notified only at a root create's ask.
 */
export default class MonitorHandOver {
  public static async applyToIncident(
    createBy: CreateBy<Incident>,
    incident: Incident,
  ): Promise<void> {
    const additions: MonitorCreateAdditions | null =
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: createBy.miscDataProps,
        props: createBy.props,
      });

    if (additions) {
      await MonitorCreateAdditionsUtil.applyToIncident({
        projectId: incident.projectId!,
        incidentId: incident.id!,
        additions: additions,
      });
    }

    const owners: HandedOverOwners | null = this.ownersOf(createBy);

    if (owners) {
      await IncidentService.addOwners(
        incident.projectId!,
        incident.id!,
        owners.userIds,
        owners.teamIds,
        owners.notify,
        createBy.props,
        true,
      );
    }
  }

  public static async applyToAlert(
    createBy: CreateBy<Alert>,
    alert: Alert,
  ): Promise<void> {
    const additions: MonitorCreateAdditions | null =
      MonitorCreateAdditionsUtil.fromCreate({
        miscDataProps: createBy.miscDataProps,
        props: createBy.props,
      });

    if (additions) {
      await MonitorCreateAdditionsUtil.applyToAlert({
        projectId: alert.projectId!,
        alertId: alert.id!,
        additions: additions,
      });
    }

    const owners: HandedOverOwners | null = this.ownersOf(createBy);

    if (owners) {
      await AlertService.addOwners(
        alert.projectId!,
        alert.id!,
        owners.userIds,
        owners.teamIds,
        owners.notify,
        createBy.props,
        true,
      );
    }
  }

  // The owners handed over, as the chain reads them: notified only at a root create's ask.
  private static ownersOf(
    createBy: CreateBy<Incident> | CreateBy<Alert>,
  ): HandedOverOwners | null {
    const miscDataProps: JSONObject = createBy.miscDataProps || {};
    const userIds: Array<ObjectID> =
      (miscDataProps["ownerUsers"] as Array<ObjectID> | undefined) || [];
    const teamIds: Array<ObjectID> =
      (miscDataProps["ownerTeams"] as Array<ObjectID> | undefined) || [];

    if (userIds.length === 0 && teamIds.length === 0) {
      return null;
    }

    return {
      userIds: userIds,
      teamIds: teamIds,
      notify:
        createBy.props.isRoot === true &&
        miscDataProps["notifyOwners"] === true,
    };
  }
}
