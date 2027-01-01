import { isKnownToBeBelowPlan } from "../../Enterprise/EnterpriseEligibility";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import PermissionGate, {
  ModelAction,
  PermissionGateActionReach,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import {
  getGlobalTranslator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import User from "Common/UI/Utils/User";

/*
 * Whether "Connect GitHub" may be pressed: the dashboard's half of
 * the rule the server asks when a connection starts and again when GitHub
 * sends the browser back (Common/Server/API/GitHubConnectAccess). Connecting
 * imports the installation's repositories as the project's code
 * repositories, so it asks what adding them would ask - on OneUptime Cloud
 * the plan code repositories are sold on, and permission to create code
 * repositories, which is not limited to some labels: what is connected
 * carries none, and the connection is the whole project's.
 *
 * For someone the dashboard knows may not connect, the card stays on screen,
 * locked, and says in one plain sentence what it takes - the plan first, as
 * the server asks it first. Someone it knows nothing about yet (the
 * permissions or the plan not loaded) keeps the card, and the server decides.
 * A team's block row is never a grant, and a block with no labels takes the
 * permission away (PermissionGate). A server admin is never locked out by a
 * permission.
 */

export interface GitHubConnectLock {
  isLocked: boolean;
  // Why it is locked, in the reader's language.
  reason?: string | undefined;
}

// For a plan the project is known to be below.
export const GITHUB_CONNECT_PLAN_REASON: string = translationKey(
  "Connecting GitHub needs the {{planName}} plan.",
);

// For someone who may not create code repositories in the project.
export const GITHUB_CONNECT_PERMISSION_REASON: string = translationKey(
  "Connecting GitHub needs permission to create code repositories.",
);

/*
 * The same two sentences for connecting repositories wherever they are
 * hosted - Code's connect dialog and its first page offer GitLab, Forgejo
 * or Gitea and any Git server beside GitHub, and connecting any of them
 * asks what connecting GitHub asks (the server's CodeRepositoryConnectionAPI
 * asks GitHubConnectAccess).
 */
export const CODE_CONNECT_PLAN_REASON: string = translationKey(
  "Connecting repositories needs the {{planName}} plan.",
);

export const CODE_CONNECT_PERMISSION_REASON: string = translationKey(
  "Connecting repositories needs permission to create code repositories.",
);

/*
 * For someone who may create code repositories, but only with some labels:
 * the server refuses them with the same words, on GitHub and on any other
 * host (CODE_CONNECT_LABELS_MESSAGE of ou-ai's code_connect).
 */
export const CODE_CONNECT_LABELS_REASON: string = translationKey(
  "Repository connections are shared by the whole project, and your permission covers only code repositories with certain labels. Someone whose permission covers every code repository can add or change connections.",
);

const NOT_LOCKED: GitHubConnectLock = { isLocked: false };

/*
 * The plan sentence, in the reader's language, naming the plan code
 * repositories are sold on: what the locked card says, and what the page says
 * when GitHub sends the browser back refused for the plan. Undefined where
 * code repositories need no plan.
 */
export const getGitHubConnectPlanReason: () => string | undefined = ():
  | string
  | undefined => {
  const requiredPlan: PlanType | null =
    new CodeRepository().getCreateBillingPlan() || null;

  if (!requiredPlan) {
    return undefined;
  }

  return getGlobalTranslator().translateTemplate(GITHUB_CONNECT_PLAN_REASON, {
    planName: requiredPlan,
  });
};

export const getGitHubConnectLock: (
  options?: PermissionGateOptions | undefined,
) => GitHubConnectLock = (
  options?: PermissionGateOptions | undefined,
): GitHubConnectLock => {
  return getConnectLock({
    planReason: GITHUB_CONNECT_PLAN_REASON,
    permissionReason: GITHUB_CONNECT_PERMISSION_REASON,
    options,
  });
};

/*
 * Whether repositories may be connected from Code's connect dialog, wherever
 * they are hosted: the same rule as GitHub's, in words that name no host.
 */
export const getCodeConnectLock: (
  options?: PermissionGateOptions | undefined,
) => GitHubConnectLock = (
  options?: PermissionGateOptions | undefined,
): GitHubConnectLock => {
  return getConnectLock({
    planReason: CODE_CONNECT_PLAN_REASON,
    permissionReason: CODE_CONNECT_PERMISSION_REASON,
    options,
  });
};

/*
 * Whether every permission the reader holds to create code repositories is
 * limited to labels. Code repositories have no owners, so one limited to the
 * records they own reaches them all, as the server counts it.
 */
const addsOnlyWithLabels: (repository: CodeRepository) => boolean = (
  repository: CodeRepository,
): boolean => {
  const reach: PermissionGateActionReach = PermissionGate.getActionReach(
    repository,
    ModelAction.Create,
  );

  return (
    !User.isMasterAdmin() &&
    !reach.isProjectWide &&
    !reach.reachesOwned &&
    reach.labelIds.length > 0
  );
};

const getConnectLock: (data: {
  planReason: string;
  permissionReason: string;
  options?: PermissionGateOptions | undefined;
}) => GitHubConnectLock = (data: {
  planReason: string;
  permissionReason: string;
  options?: PermissionGateOptions | undefined;
}): GitHubConnectLock => {
  const options: PermissionGateOptions | undefined = data.options;
  const repository: CodeRepository = new CodeRepository();
  const requiredPlan: PlanType | null =
    repository.getCreateBillingPlan() || null;

  if (requiredPlan && isKnownToBeBelowPlan(requiredPlan)) {
    return {
      isLocked: true,
      reason: getGlobalTranslator().translateTemplate(data.planReason, {
        planName: requiredPlan,
      }),
    };
  }

  const gate: PermissionGateResult = PermissionGate.check(
    repository,
    ModelAction.Create,
    options,
  );

  if (gate.isAllowed) {
    return addsOnlyWithLabels(repository)
      ? {
          isLocked: true,
          reason:
            getGlobalTranslator().translateText(CODE_CONNECT_LABELS_REASON) ||
            CODE_CONNECT_LABELS_REASON,
        }
      : NOT_LOCKED;
  }

  // Nothing to say means not known yet: the server decides.
  if (!gate.disabledReason) {
    return NOT_LOCKED;
  }

  return {
    isLocked: true,
    reason:
      getGlobalTranslator().translateText(data.permissionReason) ||
      data.permissionReason,
  };
};
