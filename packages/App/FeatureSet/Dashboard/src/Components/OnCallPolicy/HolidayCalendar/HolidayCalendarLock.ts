import Holiday from "Common/Models/DatabaseModels/Holiday";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "Common/Types/HeldPermissions";
import Permission from "Common/Types/Permission";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import User from "Common/UI/Utils/User";

/*
 * WHY A HOLIDAY CALENDAR IS LOCKED FOR SOMEBODY WHO MAY CHANGE SCHEDULES.
 *
 * Every team's schedules, on-call rules and service hours can follow a
 * holiday calendar: a holiday added to one takes their people off call. It
 * has no owner and no labels a narrower permission could be held to, so
 * changing one - or a holiday in it, or reading its link now - takes a
 * permission over the whole project, as a global user override does
 * (GlobalUserOverrideLock). The server refuses with the same words
 * (HOLIDAY_CALENDAR_CHANGE_REFUSAL of ou-domain-incidents), and the pages
 * lock their buttons with them instead of refusing on save. Everybody who
 * may read schedules still reads the calendars, and picks one for a layer of
 * their own.
 *
 * React-free, so its tests read the snapshot they hand it.
 */

export const HOLIDAY_CALENDAR_CHANGE_REFUSAL: string = translationKey(
  "Holiday calendars are shared by the whole project, and your permission covers only some of its on-call schedules. Someone whose permission covers every on-call schedule can add or change holiday calendars.",
);

export type HolidayCalendarAction =
  | ModelAction.Create
  | ModelAction.Update
  | ModelAction.Delete;

export interface HolidayCalendarLockOptions {
  // The permission snapshot to read; the stored one when left out.
  held?: HeldPermissions | undefined;
}

// The permissions of the table that `action` takes.
const getActionPermissions: (
  model: HolidayCalendar | Holiday,
  action: HolidayCalendarAction,
) => Array<Permission> = (
  model: HolidayCalendar | Holiday,
  action: HolidayCalendarAction,
): Array<Permission> => {
  if (action === ModelAction.Create) {
    return model.getCreatePermissions() || [];
  }

  if (action === ModelAction.Update) {
    return model.getUpdatePermissions() || [];
  }

  return model.getDeletePermissions() || [];
};

/*
 * Why `action` on `model` is locked for the reader, in English for the
 * shared components to translate - or undefined when it is not locked for
 * this reason: the reader may take it, a master admin included, or holds no
 * permission for it at all, which the page's own gate locks, naming the
 * permission (PermissionGate).
 */
export const getHolidayCalendarLock: (
  model: HolidayCalendar | Holiday,
  action: HolidayCalendarAction,
  options?: HolidayCalendarLockOptions,
) => string | undefined = (
  model: HolidayCalendar | Holiday,
  action: HolidayCalendarAction,
  options?: HolidayCalendarLockOptions,
): string | undefined => {
  if (
    User.isMasterAdmin() ||
    !PermissionGate.check(model, action, { held: options?.held }).isAllowed
  ) {
    return undefined;
  }

  return HeldPermissionsUtil.holdsAnyOf(
    PermissionGate.getHeldPermissions({ held: options?.held }),
    getActionPermissions(model, action),
    { projectWideOnly: true, labelledBlocksRefuse: true },
  )
    ? undefined
    : HOLIDAY_CALENDAR_CHANGE_REFUSAL;
};
