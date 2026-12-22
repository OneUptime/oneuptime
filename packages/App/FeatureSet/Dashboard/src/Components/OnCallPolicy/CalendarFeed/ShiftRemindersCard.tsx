import ShiftReminderLeadChips from "./ShiftReminderLeadChips";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import NotificationSettingsTab, {
  NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR,
  getNotificationSettingsTabQuery,
} from "Common/Types/NotificationSetting/NotificationSettingsTab";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import Link from "Common/UI/Components/Link/Link";
import useTranslateValue from "Common/UI/Utils/Translation";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * "Remind me before shifts": one chip per lead time, backed by one
 * UserOnCallShiftReminder row each (ShiftReminderLeadChips). Clicking a chip
 * that is off creates the row; clicking one that is on deletes it. "Custom"
 * opens a modal for a lead time that is not on the chip row, and a custom row
 * shows up as its own chip so it can be removed the same way.
 *
 * The reminder itself is delivered by the worker through the reader's
 * Notification Settings (the two "Before my on-call shift starts" and "My
 * upcoming on-call shift is reassigned" rows), so the card links there rather
 * than duplicating the channel switches.
 */
export interface ComponentProps {
  projectId: ObjectID | null;
  userId: ObjectID | null;
}

const ShiftRemindersCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();

  const notificationSettingsBaseRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS] as Route,
  ).addQueryParams(
    getNotificationSettingsTabQuery(NotificationSettingsTab.OnCall),
  );
  const notificationSettingsRoute: Route = new Route(
    `${notificationSettingsBaseRoute.toString()}#${NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR}`,
  );

  return (
    <Card
      title="Remind me before shifts"
      description="Pick how far ahead OneUptime should remind you of a shift that is about to start. Calendar apps drop the reminders inside a subscribed calendar, so these come from OneUptime instead."
    >
      <div className="space-y-3">
        <ShiftReminderLeadChips
          projectId={props.projectId}
          userId={props.userId}
        />
        <div className="text-sm text-gray-500">
          {translateString(
            "You will also be told if a shift inside these windows is reassigned to someone else.",
          )}{" "}
          <Link
            to={notificationSettingsRoute}
            className="text-indigo-600 hover:underline"
          >
            {translateString("Choose how reminders reach you")}
          </Link>
        </div>
      </div>
    </Card>
  );
};

export default ShiftRemindersCard;
