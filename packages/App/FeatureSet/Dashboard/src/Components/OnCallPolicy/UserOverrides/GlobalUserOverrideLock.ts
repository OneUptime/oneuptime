import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import { HeldPermissions } from "Common/Types/HeldPermissions";
import GlobalUserOverrideAccess, {
  GLOBAL_USER_OVERRIDE_ADD_REFUSAL,
  GLOBAL_USER_OVERRIDE_DELETE_REFUSAL,
  GLOBAL_USER_OVERRIDE_EDIT_REFUSAL,
} from "Common/Types/OnCallDutyPolicy/GlobalUserOverrideAccess";
import Permission from "Common/Types/Permission";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import User from "Common/UI/Utils/User";

/*
 * WHY ADD, EDIT OR DELETE IS LOCKED ON THE GLOBAL USER OVERRIDES PAGE.
 *
 * A global override applies to every on-call policy, so adding, editing or
 * deleting one takes a permission to add (to edit, to delete) user
 * overrides over the whole project (GlobalUserOverrideAccess, which the
 * server holds every write to - issue #5617). Someone whose permission
 * covers only some policies - limited to their team's policies, or to its
 * label - would otherwise fill in Add User Override and be refused on save.
 * The page locks Add, and each row's Edit and Delete, for them instead,
 * saying why and where their overrides go: on each schedule's Overrides page
 * and each policy's own User Overrides page. A global override listed on a
 * schedule locks its Edit the same way.
 *
 * What adds an override from a schedule - its Overrides page, "Skip
 * until..." on a person in one of its layers, "Override this shift", and
 * "Get cover" on an upcoming shift - asks the server instead whether they
 * may add one on the schedule, or on which of the policies that use it, and
 * offers those (getGlobalUserOverrideShortcut, UseScheduleOverrideScopes).
 * Where it allows none they lock too, saying that.
 *
 * React-free, so its tests read the snapshot they hand it.
 */

// Why the reader may add no override from a schedule at all.
export const SCHEDULE_OVERRIDE_ADD_REFUSAL: string = translationKey(
  "Your permission to add user overrides covers neither this schedule nor any on-call policy that uses it.",
);

export type GlobalUserOverrideAction =
  | ModelAction.Create
  | ModelAction.Update
  | ModelAction.Delete;

// The permissions of the table that `action` takes.
const getActionPermissions: (
  model: OnCallDutyPolicyUserOverride,
  action: GlobalUserOverrideAction,
) => Array<Permission> = (
  model: OnCallDutyPolicyUserOverride,
  action: GlobalUserOverrideAction,
): Array<Permission> => {
  if (action === ModelAction.Create) {
    return model.getCreatePermissions() || [];
  }

  if (action === ModelAction.Update) {
    return model.getUpdatePermissions() || [];
  }

  return model.getDeletePermissions() || [];
};

const REFUSALS: Record<GlobalUserOverrideAction, string> = {
  [ModelAction.Create]: GLOBAL_USER_OVERRIDE_ADD_REFUSAL,
  [ModelAction.Update]: GLOBAL_USER_OVERRIDE_EDIT_REFUSAL,
  [ModelAction.Delete]: GLOBAL_USER_OVERRIDE_DELETE_REFUSAL,
};

export interface GlobalUserOverrideLockOptions {
  // The permission snapshot to read; the stored one when left out.
  held?: HeldPermissions | undefined;
}

/*
 * Why `action` is locked on the Global User Overrides page for the reader,
 * in English for the shared components to translate - or null when it is
 * not locked for this reason: the reader may take it, a master admin
 * included, or holds no permission for it at all, which the table's own
 * gate locks, naming the permission (PermissionGate).
 */
export const getGlobalUserOverrideLock: (
  action: GlobalUserOverrideAction,
  options?: GlobalUserOverrideLockOptions,
) => string | null = (
  action: GlobalUserOverrideAction,
  options?: GlobalUserOverrideLockOptions,
): string | null => {
  const model: OnCallDutyPolicyUserOverride =
    new OnCallDutyPolicyUserOverride();

  if (
    User.isMasterAdmin() ||
    !PermissionGate.check(model, action, { held: options?.held }).isAllowed
  ) {
    return null;
  }

  if (
    GlobalUserOverrideAccess.mayChange(
      PermissionGate.getHeldPermissions({ held: options?.held }),
      getActionPermissions(model, action),
    )
  ) {
    return null;
  }

  return REFUSALS[action];
};

/*
 * How far the reader's permission to add overrides reaches, for what adds
 * one from a schedule - "Skip until..." on a person in one of its layers,
 * "Get cover" on an upcoming shift:
 *
 *   - Global: anywhere - on the schedule, on any policy, or a global one -
 *     as a master admin may; or the snapshot has not landed and the server
 *     decides;
 *   - Locked: nowhere. The reader holds no permission to add overrides at
 *     all, and `reason` names the permission it takes (PermissionGate);
 *   - SomePolicies: on some schedules and policies only. The server is asked
 *     whether the schedule is one, and which of the policies that use it
 *     (UserOverrideAddAccess); where none is - or until it has answered -
 *     the shortcut is locked with `reason`. Only the server weighs what a
 *     permission limited to labels or to owned records reaches, so the
 *     Dashboard never guesses.
 */
export enum GlobalUserOverrideShortcutKind {
  Global = "Global",
  Locked = "Locked",
  SomePolicies = "SomePolicies",
}

export interface GlobalUserOverrideShortcut {
  kind: GlobalUserOverrideShortcutKind;
  // Why it is locked, in English for the shared components to translate; null for Global.
  reason: string | null;
}

export const getGlobalUserOverrideShortcut: (
  options?: GlobalUserOverrideLockOptions,
) => GlobalUserOverrideShortcut = (
  options?: GlobalUserOverrideLockOptions,
): GlobalUserOverrideShortcut => {
  const gate: PermissionGateResult = PermissionGate.check(
    new OnCallDutyPolicyUserOverride(),
    ModelAction.Create,
    { held: options?.held },
  );

  // Refused with nothing to say, the gate does not know yet: the server decides.
  if (!gate.isAllowed && gate.disabledReason) {
    return {
      kind: GlobalUserOverrideShortcutKind.Locked,
      reason: gate.disabledReason,
    };
  }

  return getGlobalUserOverrideLock(ModelAction.Create, options)
    ? {
        kind: GlobalUserOverrideShortcutKind.SomePolicies,
        reason: SCHEDULE_OVERRIDE_ADD_REFUSAL,
      }
    : { kind: GlobalUserOverrideShortcutKind.Global, reason: null };
};

/*
 * Why the reader may add an override from no schedule without asking the
 * server, or null when they may from any (getGlobalUserOverrideShortcut):
 * the permission it takes, or - for a reader whose permission covers only
 * some policies and schedules - that it covers none of these.
 */
export const getGlobalUserOverrideShortcutLock: (
  options?: GlobalUserOverrideLockOptions,
) => string | null = (
  options?: GlobalUserOverrideLockOptions,
): string | null => {
  return getGlobalUserOverrideShortcut(options).reason;
};
