import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  PRODUCT_FEEDBACK_ADMIN_LIST_ROUTE,
  PRODUCT_FEEDBACK_ADMIN_SUMMARY_ROUTE,
  ProductFeedbackAdminSummary,
  ProductFeedbackKind,
  ProductFeedbackListPage,
  getProductFeedbackAdminAnswerRoute,
} from "Common/Types/ProductFeedback/ProductFeedback";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";

/*
 * The Feedback page's reads (issue #6832): what people told this server,
 * from ProductFeedbackAPI's master-admin routes - and deleting one answer
 * (#7366).
 */

const getJson: (url: URL) => Promise<JSONObject> = async (
  url: URL,
): Promise<JSONObject> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({ url: url });

  if (response instanceof HTTPErrorResponse || response.isFailure()) {
    throw response;
  }

  return response.data;
};

export const fetchFeedbackSummary: () => Promise<ProductFeedbackAdminSummary> =
  async (): Promise<ProductFeedbackAdminSummary> => {
    return (await getJson(
      URL.fromString(APP_API_URL.toString()).addRoute(
        PRODUCT_FEEDBACK_ADMIN_SUMMARY_ROUTE,
      ),
    )) as unknown as ProductFeedbackAdminSummary;
  };

export const fetchFeedbackList: (data: {
  kind: ProductFeedbackKind | null;
  skip: number;
  limit: number;
  topic?: string | null | undefined;
  onlyWithDetails?: boolean | undefined;
  onlyNeedsAttention?: boolean | undefined;
  search?: string | null | undefined;
}) => Promise<ProductFeedbackListPage> = async (data: {
  kind: ProductFeedbackKind | null;
  skip: number;
  limit: number;
  topic?: string | null | undefined;
  onlyWithDetails?: boolean | undefined;
  onlyNeedsAttention?: boolean | undefined;
  search?: string | null | undefined;
}): Promise<ProductFeedbackListPage> => {
  const topic: string = (data.topic || "").trim();
  const search: string = (data.search || "").trim();

  return (await getJson(
    URL.fromString(APP_API_URL.toString())
      .addRoute(PRODUCT_FEEDBACK_ADMIN_LIST_ROUTE)
      .addQueryParams({
        ...(data.kind ? { kind: data.kind } : {}),
        ...(topic ? { topic } : {}),
        ...(data.onlyWithDetails ? { withDetails: "true" } : {}),
        ...(data.onlyNeedsAttention ? { needsAttention: "true" } : {}),
        ...(search ? { search } : {}),
        skip: String(data.skip),
        limit: String(data.limit),
      }),
  )) as unknown as ProductFeedbackListPage;
};

/*
 * Deletes one answer for good (#7366): DELETE
 * /product-feedback/admin/answer/:answerId. Throws what the server said
 * when it refused, for the dialog to show in place.
 */
export const deleteFeedbackAnswer: (answerId: string) => Promise<void> = async (
  answerId: string,
): Promise<void> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.delete<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        getProductFeedbackAdminAnswerRoute(answerId),
      ),
    });

  if (response instanceof HTTPErrorResponse || response.isFailure()) {
    throw response;
  }
};
