import RecommendationDismissal from "Common/Models/DatabaseModels/RecommendationDismissal";
import HeldPermissionsUtil from "Common/Types/HeldPermissions";
import Permission from "Common/Types/Permission";
import PermissionGate, {
  ModelAction,
  PermissionCheckableModel,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHO MAY DISMISS A SUGGESTION, AND BRING IT BACK (#22148).
 *
 * Whoever may do what it asks for - create the monitor, add the check,
 * connect the database, change the record - and whoever the dismissals' own
 * list lets in: the server's rule (RecommendationDismissalUtil), so a button
 * is never locked for somebody it would obey, nor offered to somebody it
 * would refuse. For everybody else the two are locked, and name what the
 * suggestion asks for: with that permission a person can act on it as well
 * as hide it. A team's block on the dismissals keeps its own words.
 */

// What a locked Dismiss and a locked Restore say first.
export interface DismissalLockSentences {
  dismiss: string;
  restore: string;
}

export const SUGGESTION_LOCK_SENTENCES: DismissalLockSentences = {
  dismiss: translationKey("You do not have permission to dismiss suggestions."),
  restore: translationKey("You do not have permission to restore suggestions."),
};

// What doing as a suggestion says takes: a kind of record, and what is done to it.
export interface SuggestionTakes {
  model: PermissionCheckableModel;
  action: ModelAction;
}

export interface DismissalGates {
  dismiss: PermissionGateResult;
  restore: PermissionGateResult;
}

export function getDismissalGates(
  takes: SuggestionTakes,
  sentences: DismissalLockSentences = SUGGESTION_LOCK_SENTENCES,
): DismissalGates {
  const dismissals: RecommendationDismissal = new RecommendationDismissal();

  const getGate: (data: {
    action: ModelAction;
    accepted: Array<Permission>;
    sentence: string;
  }) => PermissionGateResult = (data: {
    action: ModelAction;
    accepted: Array<Permission>;
    sentence: string;
  }): PermissionGateResult => {
    const own: PermissionGateResult = PermissionGate.check(
      dismissals,
      data.action,
      { sentence: data.sentence },
    );

    if (
      own.isAllowed ||
      HeldPermissionsUtil.isBlockedFromAny(
        PermissionGate.getHeldPermissions(),
        data.accepted,
      )
    ) {
      return own;
    }

    return PermissionGate.check(takes.model, takes.action, {
      sentence: data.sentence,
    });
  };

  return {
    dismiss: getGate({
      action: ModelAction.Create,
      accepted: dismissals.getCreatePermissions(),
      sentence: sentences.dismiss,
    }),
    restore: getGate({
      action: ModelAction.Delete,
      accepted: dismissals.getDeletePermissions(),
      sentence: sentences.restore,
    }),
  };
}
