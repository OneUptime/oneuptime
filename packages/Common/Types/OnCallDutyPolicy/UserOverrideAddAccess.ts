import { JSONObject } from "../JSON";

/*
 * WHERE THE CALLER MAY ADD A USER OVERRIDE.
 *
 * Adding a global user override - one that names no on-call policy and no
 * on-call schedule - takes a permission to add user overrides held over the
 * whole project (GlobalUserOverrideAccess, issue #5617). A member whose
 * permission is limited to their team's label, or to what their team owns,
 * still adds overrides on those policies and those schedules. Which ones
 * those are is the server's to say: a permission limited to labels reaches
 * a policy or a schedule carrying one of them, one limited to what is owned
 * a policy or a schedule their team owns, and a team's block with labels
 * takes some away again. The ones a member can read are no guide: with
 * Viewer over the whole project they read every one.
 *
 * So whatever adds an override away from a policy's own page - a schedule's
 * Overrides, Skip until... on a person in one of its layers, Get cover on an
 * upcoming shift, and the mobile app's cover sheet - asks the server where
 * the caller may add one, of the policies and the schedules it would reach:
 *
 *   POST /on-call-duty-policy-user-override/add-access
 *   { "onCallDutyPolicyIds": ["<id>"], "onCallDutyPolicyScheduleIds": ["<id>"] }
 *   -> { "global": false, "onCallDutyPolicyIds": [],
 *        "onCallDutyPolicyScheduleIds": ["<id>"] }
 *
 * `global` says whether they may add a global override, and the ids are
 * those asked about that they may add an override on. The server runs a
 * create's own checks on an override it would add on each, and on a global
 * one, and adds none.
 *
 * Read by the Dashboard, so it imports nothing that needs React. The mobile
 * app, built without Common's runtime code, reads the answer itself
 * (MobileApp/src/api/onCallOverrides).
 */

// What is asked about: the policies and the schedules an override might go on.
export interface UserOverrideAddAccessRequest {
  onCallDutyPolicyIds: Array<string>;
  onCallDutyPolicyScheduleIds: Array<string>;
}

export interface UserOverrideAddAccess {
  // Whether the caller may add a global override, one on every policy.
  global: boolean;
  // Of the policies asked about, those the caller may add an override on.
  onCallDutyPolicyIds: Array<string>;
  // Of the schedules asked about, those the caller may add an override on.
  onCallDutyPolicyScheduleIds: Array<string>;
}

const sameId: (a: string, b: string) => boolean = (
  a: string,
  b: string,
): boolean => {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
};

const isListed: (ids: Array<string>, id: string) => boolean = (
  ids: Array<string>,
  id: string,
): boolean => {
  return ids.some((listed: string): boolean => {
    return sameId(listed, id);
  });
};

// The ids an answer lists: anything but an id names nothing.
const readIds: (value: unknown) => Array<string> = (
  value: unknown,
): Array<string> => {
  return Array.isArray(value)
    ? value.filter((id: unknown): id is string => {
        return typeof id === "string" && id.trim().length > 0;
      })
    : [];
};

export default class UserOverrideAddAccessUtil {
  public static requestToJSON(
    request: UserOverrideAddAccessRequest,
  ): JSONObject {
    return {
      onCallDutyPolicyIds: [...request.onCallDutyPolicyIds],
      onCallDutyPolicyScheduleIds: [...request.onCallDutyPolicyScheduleIds],
    };
  }

  /*
   * The answer as the Dashboard reads it. Read strictly in what it grants:
   * anything but `true` adds no global override, and anything but an id
   * names no policy and no schedule.
   */
  public static resultFromJSON(json: unknown): UserOverrideAddAccess {
    const record: Record<string, unknown> =
      json && typeof json === "object" && !Array.isArray(json)
        ? (json as Record<string, unknown>)
        : {};

    return {
      global: record["global"] === true,
      onCallDutyPolicyIds: readIds(record["onCallDutyPolicyIds"]),
      onCallDutyPolicyScheduleIds: readIds(
        record["onCallDutyPolicyScheduleIds"],
      ),
    };
  }

  // Whether the answer lets the caller add an override on the policy `onCallDutyPolicyId`.
  public static mayAddOnPolicy(
    access: UserOverrideAddAccess,
    onCallDutyPolicyId: string,
  ): boolean {
    return isListed(access.onCallDutyPolicyIds, onCallDutyPolicyId);
  }

  // Whether it lets them add one on the schedule `onCallDutyPolicyScheduleId`.
  public static mayAddOnSchedule(
    access: UserOverrideAddAccess,
    onCallDutyPolicyScheduleId: string,
  ): boolean {
    return isListed(
      access.onCallDutyPolicyScheduleIds,
      onCallDutyPolicyScheduleId,
    );
  }
}
