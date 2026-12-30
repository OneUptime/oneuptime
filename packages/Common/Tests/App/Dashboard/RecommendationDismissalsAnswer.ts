import RecommendationDismissal from "../../../Models/DatabaseModels/RecommendationDismissal";
import Includes from "../../../Types/BaseDatabase/Includes";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import Query from "../../../Types/BaseDatabase/Query";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import RecommendationType from "../../../Types/Recommendation/RecommendationType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";

/*
 * WHAT WAS DISMISSED OF THE SUGGESTIONS ABOUT SOME RECORDS, ANSWERED AS THE
 * SERVER ANSWERS IT (#22148).
 *
 * The pages that suggest things - a resource's Recommendations and its
 * menu's badge, a part's alerts card, a cloud account's recommendations, a
 * table's suggested checks, the databases to connect - read the dismissals'
 * table through ModelAPI before, which every page suite stands in for. They
 * ask POST /recommendation-dismissal/read since, so jest.setup.ts hands this
 * to the Dashboard's RecommendationDismissalUtil in every suite: the answer
 * is what the suite's ModelAPI lists of the table. The client's own suite
 * tests the real request (jest.unmock).
 */
export async function answerDismissalsFromModelApi(data: {
  resourceType: string;
  resourceIds: Array<ObjectID>;
  recommendationType?: RecommendationType | undefined;
}): Promise<Array<RecommendationDismissal>> {
  if (data.resourceIds.length === 0) {
    return [];
  }

  const list: ListResult<RecommendationDismissal> | undefined =
    await ModelAPI.getList<RecommendationDismissal>({
      modelType: RecommendationDismissal,
      query: {
        recommendationType:
          data.recommendationType || RecommendationType.Monitor,
        resourceType: data.resourceType,
        resourceId:
          data.resourceIds.length === 1
            ? data.resourceIds[0]
            : new Includes(data.resourceIds),
      } as Query<RecommendationDismissal>,
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        recommendationId: true,
        recommendationType: true,
        resourceType: true,
        resourceId: true,
        dismissalReason: true,
      },
      sort: {},
    });

  return list?.data || [];
}
