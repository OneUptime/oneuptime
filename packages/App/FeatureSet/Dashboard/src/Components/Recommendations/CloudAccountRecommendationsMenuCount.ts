import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import CloudAccountRecommendationPlan from "./CloudAccountRecommendationPlan";
import {
  CloudAccountRecommendationCoverage,
  CloudAccountRecommendationResources,
  loadCloudAccountRecommendationCoverage,
  loadCloudAccountRecommendationResources,
} from "./CloudAccountRecommendationData";

/*
 * WHAT A CLOUD ACCOUNT'S RECOMMENDATIONS ENTRY COUNTS
 * (CloudAccountRecommendationsMenuItem).
 *
 * The count is built from the recommendation catalog, which imports every
 * monitor type's alert templates. Every page of a cloud account draws the
 * entry in its side menu, so the entry loads this module when it first
 * counts, rather than with the page (#12704). It counts as it always did.
 *
 * Answers undefined where the entry shows no count: no project, an account
 * without a provider or an id, or anything failing.
 */
export async function countAvailableCloudAccountRecommendations(
  accountId: ObjectID,
): Promise<number | undefined> {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return undefined;
  }

  const account: CloudAccount | null = await ModelAPI.getItem<CloudAccount>({
    modelType: CloudAccount,
    id: accountId,
    select: { provider: true, accountId: true },
  });

  if (!account?.provider || !account.accountId) {
    return undefined;
  }

  const read: CloudAccountRecommendationResources =
    await loadCloudAccountRecommendationResources({
      projectId: projectId,
      provider: account.provider as string,
      cloudAccountId: account.accountId as string,
    });

  // Asked of the server about these resources' recommendations (#11074).
  const coverage: CloudAccountRecommendationCoverage =
    await loadCloudAccountRecommendationCoverage(read.resources);

  return CloudAccountRecommendationPlan.getCounts(
    CloudAccountRecommendationPlan.buildGroups({
      resources: read.resources,
      coveredMonitorIds: coverage.coveredMonitorIds,
      dismissals: coverage.dismissals,
    }),
  ).available;
}
