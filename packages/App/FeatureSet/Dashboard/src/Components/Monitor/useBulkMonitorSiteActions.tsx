import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import IconProp from "Common/Types/Icon/IconProp";
import { BulkActionButtonSchema } from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import PermissionGate, {
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import {
  PluralTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import { ReactElement } from "react";
import useBulkRelationActions from "../BulkRelation/useBulkRelationActions";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { MONITOR_SITE_FIELD_TITLE } from "./MonitorSiteField";
import Route from "Common/Types/API/Route";

/*
 * "Set Network Site" / "Clear Network Site" on a list of monitors (issue
 * #22009): the shop's server, its till and its website, put at the shop in
 * one go. The devices' Set Site and Clear Site, over the monitors' own
 * column: one dialog, the ordinary update, one monitor at a time, because
 * each move works the health of the site it left and of the one it joined
 * out again.
 */

export const SET_MONITOR_SITE_ACTION_TITLE: string =
  translationKey("Set Network Site");

export const CLEAR_MONITOR_SITE_ACTION_TITLE: string =
  translationKey("Clear Network Site");

export const SET_MONITOR_SITE_DESCRIPTION: string = translationKey(
  "These monitors move to the site, and their status counts toward its health.",
);

export const CLEAR_MONITOR_SITE_CONFIRM_TITLE: PluralTemplate = {
  one: "Remove {{count}} monitor from its site?",
  other: "Remove {{count}} monitors from their sites?",
};

export const CLEAR_MONITOR_SITE_CONFIRM_MESSAGE: PluralTemplate = {
  one: "It stops counting toward its site's health, and goes on checking as before.",
  other:
    "They stop counting toward their sites' health, and go on checking as before.",
};

// A run of their own in Bulk Actions.
const SITE_MENU_GROUP: string = "site";

/*
 * Locked, with the reason on hover, for a reader who may not change where a
 * monitor is, as the server refuses it (BulkDeviceActionGate says why this
 * is asked here).
 */
function gateMonitorSiteAction(
  action: BulkActionButtonSchema<Monitor>,
): BulkActionButtonSchema<Monitor> {
  const gate: PermissionGateResult = PermissionGate.checkColumnUpdate(
    new Monitor(),
    "siteId",
  );
  const grouped: BulkActionButtonSchema<Monitor> = {
    ...action,
    menuGroup: SITE_MENU_GROUP,
  };

  return gate.isAllowed || !gate.disabledReason
    ? grouped
    : { ...grouped, disabled: true, tooltip: gate.disabledReason };
}

export default function useBulkMonitorSiteActions(): {
  bulkActions: Array<BulkActionButtonSchema<Monitor>>;
  modals: ReactElement;
} {
  return useBulkRelationActions<Monitor>({
    modelType: Monitor,
    column: "siteId",
    set: {
      title: SET_MONITOR_SITE_ACTION_TITLE,
      icon: IconProp.BuildingOffice,
      description: SET_MONITOR_SITE_DESCRIPTION,
      submitButtonText: SET_MONITOR_SITE_ACTION_TITLE,
      field: {
        title: MONITOR_SITE_FIELD_TITLE,
        placeholder: "Select a site",
        dropdownModal: {
          type: NetworkSite,
          labelField: "name",
          valueField: "_id",
        },
        sideLink: {
          text: "Manage sites",
          url: RouteUtil.populateRouteParams(
            RouteMap[PageMap.NETWORK_SITES] as Route,
          ),
          openLinkInNewTab: true,
        },
      },
    },
    clear: {
      title: CLEAR_MONITOR_SITE_ACTION_TITLE,
      icon: IconProp.LinkSlash,
      confirmTitle: CLEAR_MONITOR_SITE_CONFIRM_TITLE,
      confirmMessage: CLEAR_MONITOR_SITE_CONFIRM_MESSAGE,
    },
    readRelationId: (monitor: Monitor): string | null => {
      return (monitor.siteId || monitor.site?._id)?.toString() || null;
    },
    alreadySetReason: "Already in this site.",
    notSetReason: "Not in a site.",
    gate: gateMonitorSiteAction,
  });
}
