import RecommendationDismissal from "Common/Models/DatabaseModels/RecommendationDismissal";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import RecommendationType from "Common/Types/Recommendation/RecommendationType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * What the project dismissed of what OneUptime suggests to it, kept out of
 * the components so that a page and its menu's badge ask the same: a badge
 * that counts dismissed cards and a page that hides them would disagree by
 * exactly the number of times the feature was used.
 *
 * It is asked of routes of its own, not of the dismissals' table (#22148).
 * That table is every product's, so it lets in the project's roles and
 * nobody who has a role in one product only: their Suggested Checks were an
 * error, and what they may add they could not dismiss. The server decides
 * by the record the suggestion is about instead
 * (rust/crates/ou-domain-platform/src/recommendation_dismissals.rs):
 * whoever opens it reads what was dismissed on it, and whoever may do as
 * the suggestion says dismisses it and brings it back. The buttons are
 * locked by the same rule (RecommendationDismissalGate).
 */

// The most records one request asks about: the server answers for 1,000.
export const DISMISSALS_RESOURCES_PER_READ: number = 500;

/*
 * What the server tells somebody whose permission is limited to other
 * records than this one, by its labels or its owners (NOT_REACHED there).
 */
export const DISMISSAL_NOT_REACHED_MESSAGE: string = translationKey(
  "Your permissions do not reach this record.",
);

async function ask(path: string, data: JSONObject): Promise<JSONObject> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString())
        .addRoute(new RecommendationDismissal().getCrudApiPath()!)
        .addRoute(path),
      data: data,
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return response.data || {};
}

export default class RecommendationDismissalUtil {
  /*
   * Every dismissal recorded for one resource.
   *
   * Scoped by resourceId rather than by resource identifier string: a cluster
   * renamed after a dismissal keeps its dismissals, which is what a user who
   * dismissed something expects.
   */
  public static async getDismissals(data: {
    resourceType: string;
    resourceId: ObjectID;
    recommendationType?: RecommendationType | undefined;
  }): Promise<Array<RecommendationDismissal>> {
    return await RecommendationDismissalUtil.getDismissalsOfResources({
      resourceType: data.resourceType,
      resourceIds: [data.resourceId],
      recommendationType: data.recommendationType,
    });
  }

  /*
   * Every dismissal recorded for several resources of one type, a few
   * hundred resources at a time. A read that fails fails the answer: a
   * dismissed recommendation read as not dismissed would be offered again.
   */
  public static async getDismissalsOfResources(data: {
    resourceType: string;
    resourceIds: Array<ObjectID>;
    recommendationType?: RecommendationType | undefined;
  }): Promise<Array<RecommendationDismissal>> {
    const recommendationType: RecommendationType =
      data.recommendationType || RecommendationType.Monitor;
    const dismissals: Array<RecommendationDismissal> = [];

    for (
      let start: number = 0;
      start < data.resourceIds.length;
      start += DISMISSALS_RESOURCES_PER_READ
    ) {
      const answer: JSONObject = await ask("/read", {
        recommendationType: recommendationType,
        resourceType: data.resourceType,
        resourceIds: data.resourceIds
          .slice(start, start + DISMISSALS_RESOURCES_PER_READ)
          .map((id: ObjectID): string => {
            return id.toString();
          }),
      });

      for (const row of (answer["dismissals"] || []) as Array<JSONObject>) {
        const dismissal: RecommendationDismissal =
          new RecommendationDismissal();

        dismissal._id = row["_id"] as string;
        dismissal.recommendationType = recommendationType;
        dismissal.recommendationId = row["recommendationId"] as string;
        dismissal.resourceType = data.resourceType;
        dismissal.resourceId = new ObjectID(row["resourceId"] as string);

        if (row["dismissalReason"]) {
          dismissal.dismissalReason = row["dismissalReason"] as string;
        }

        dismissals.push(dismissal);
      }
    }

    return dismissals;
  }

  /*
   * Records the dismissal and returns nothing: the page reads the list again
   * to offer Restore, from the same source it already trusts. Somebody else
   * may have dismissed it a moment before, which is no error.
   */
  public static async dismiss(data: {
    recommendationId: string;
    recommendationType: RecommendationType;
    resourceType: string;
    resourceId: ObjectID;
    dismissalReason?: string | undefined;
  }): Promise<void> {
    const dismissal: JSONObject = {
      recommendationId: data.recommendationId,
      recommendationType: data.recommendationType,
      resourceType: data.resourceType,
      resourceId: data.resourceId.toString(),
    };

    /*
     * Only sent when the user actually typed something: "" would make the
     * dismissed card render an empty reason block, which reads as a
     * rendering bug rather than as "no reason given".
     */
    const trimmedReason: string = (data.dismissalReason || "").trim();

    if (trimmedReason) {
      dismissal["dismissalReason"] = trimmedReason;
    }

    await ask("/dismiss", dismissal);
  }

  /*
   * Restores a dismissed recommendation. Its row is deleted rather than
   * flagged, so it can be dismissed again cleanly; one that is gone already
   * was restored by somebody else.
   */
  public static async restore(dismissalId: ObjectID): Promise<void> {
    await ask("/restore", { dismissalId: dismissalId.toString() });
  }
}
