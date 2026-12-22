import {
  DECLARE_INCIDENT_ACTION_TITLE,
  getDeclareIncidentFromAlertsRoute,
} from "../Alert/BulkIncidentLinkActions";
import { getDeclareIncidentFromAlertsGate } from "../Alert/DeclareIncidentFromAlert";
import { EventPanelAction } from "../EventView/EventStatusPanel";
import AlertEpisodeMember from "Common/Models/DatabaseModels/AlertEpisodeMember";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import { MAX_ALERTS_PER_INCIDENT_LINK_ACTION } from "Common/Types/Incident/IncidentAlertLink";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import {
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";

/*
 * "Declare Incident" in an alert episode's header. Opens the Declare Incident
 * wizard prefilled with the episode's member alerts (up to the 50-alert
 * bulk limit) so responders can escalate a grouped alert episode into one
 * coordinated incident in a single click.
 */

export const DECLARE_INCIDENT_FROM_ALERT_EPISODE_BUTTON_ID: string =
  "alert-episode-declare-incident-btn";

export const openDeclareIncidentFromAlertEpisode: (
  episodeId: ObjectID,
) => Promise<void> = async (episodeId: ObjectID): Promise<void> => {
  try {
    const members: ListResult<AlertEpisodeMember> =
      await ModelAPI.getList<AlertEpisodeMember>({
        modelType: AlertEpisodeMember,
        query: {
          alertEpisodeId: episodeId,
        },
        select: {
          alertId: true,
        },
        sort: {
          addedAt: SortOrder.Ascending,
        },
        limit: MAX_ALERTS_PER_INCIDENT_LINK_ACTION,
        skip: 0,
      });

    const alertIds: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const member of members.data) {
      const id: string = member.alertId?.toString() || "";
      if (id && !seen.has(id)) {
        seen.add(id);
        alertIds.push(id);
      }
    }

    if (alertIds.length > 0) {
      Navigation.navigate(getDeclareIncidentFromAlertsRoute(alertIds));
      return;
    }
  } catch {
    // Fall back to opening the plain Declare Incident form.
  }

  Navigation.navigate(
    RouteUtil.populateRouteParams(RouteMap[PageMap.INCIDENT_CREATE] as Route),
  );
};

export const getDeclareIncidentFromAlertEpisodeAction: (
  episodeId: ObjectID,
  linkOptions?: PermissionGateOptions | undefined,
) => EventPanelAction | null = (
  episodeId: ObjectID,
  linkOptions?: PermissionGateOptions | undefined,
): EventPanelAction | null => {
  const gate: PermissionGateResult =
    getDeclareIncidentFromAlertsGate(linkOptions);

  if (!gate.isAllowed && !gate.disabledReason) {
    return null;
  }

  const action: EventPanelAction = {
    id: DECLARE_INCIDENT_FROM_ALERT_EPISODE_BUTTON_ID,
    label: DECLARE_INCIDENT_ACTION_TITLE,
    icon: IconProp.Alert,
    onClick: () => {
      void openDeclareIncidentFromAlertEpisode(episodeId);
    },
  };

  if (!gate.isAllowed) {
    return {
      ...action,
      isDisabled: true,
      tooltip: gate.disabledReason,
      onClick: () => {
        // Locked: the tooltip says which permission is missing.
      },
    };
  }

  return action;
};
