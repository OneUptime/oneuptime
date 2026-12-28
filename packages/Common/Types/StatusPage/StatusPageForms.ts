import {
  FORM_FOLLOW_UP_PARAMETER,
  FORM_REQUEST_PARAMETER,
  PublicFormRequestSummary,
} from "../Form/FormFollowUp";

/*
 * FORMS ATTACHED TO A STATUS PAGE.
 *
 * A status page may attach one or more of its project's forms
 * (StatusPage.forms). When it does, the status page shows a Requests tab
 * where visitors submit requests and follow up on them without leaving the
 * status page — and on a private status page, without a second sign-in or a
 * second SSO setup: their verified StatusPagePrivateUser session carries
 * straight over.
 *
 * Kept free of anything server-side, so StatusPageAPI, the StatusPage app
 * and the test suites share the exact same routes and response shapes.
 */

export const STATUS_PAGE_FORMS_API_PREFIX: string = "/forms";
export const STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER: string =
  FORM_FOLLOW_UP_PARAMETER;
export const STATUS_PAGE_FORM_REQUEST_PARAMETER: string =
  FORM_REQUEST_PARAMETER;
export const STATUS_PAGE_FORM_ID_PARAMETER: string = "formId";

/*
 * What the forms routes answer an address whose status page id is not an id
 * at all, so names no status page. A form id that is not one gets the
 * answer every form a visitor may not use gets (FORM_NOT_AVAILABLE_MESSAGE,
 * FormService), and a page that is not there - archived, say - the answer
 * every public route gives it (STATUS_PAGE_NOT_FOUND_MESSAGE).
 */
export const STATUS_PAGE_FORMS_PAGE_NOT_FOUND_MESSAGE: string =
  "This status page could not be found. Check the link and open it again.";

export interface StatusPageAttachedFormSummary {
  formId: string;
  name: string;
  description?: string | undefined;
  enableFollowUps: boolean;
  allowSignedInVisitorsToSeeAllRequests: boolean;
  requireSignIn: boolean;
}

export interface StatusPageFormRequestSummary extends PublicFormRequestSummary {
  formId: string;
  formName: string;
  isFollowing: boolean;
}

export interface StatusPageFormsListResponse {
  // The attached forms that take submissions.
  forms: Array<StatusPageAttachedFormSummary>;
  // Present only when signed in as an individual StatusPagePrivateUser.
  signedInAs?: string | undefined;
  // Requests across attached forms with follow-ups enabled, also those that take no more (when signedInAs is present).
  requests: Array<StatusPageFormRequestSummary>;
  // True when at least one attached form shares all requests with signed-in visitors.
  includesSharedRequests?: boolean | undefined;
  // True when a form has older requests, which the list leaves out.
  hasOlderRequests?: boolean | undefined;
}

export type StatusPageFormRouteBuilder = (statusPageId: string) => string;
export type StatusPageSpecificFormRouteBuilder = (
  statusPageId: string,
  formId: string,
) => string;

export const getStatusPageFormsListRoute: StatusPageFormRouteBuilder = (
  statusPageId: string,
): string => {
  return `${STATUS_PAGE_FORMS_API_PREFIX}/${encodeURIComponent(statusPageId)}`;
};

export const getStatusPageFormRoute: StatusPageSpecificFormRouteBuilder = (
  statusPageId: string,
  formId: string,
): string => {
  return `${STATUS_PAGE_FORMS_API_PREFIX}/${encodeURIComponent(statusPageId)}/${encodeURIComponent(formId)}`;
};

export const getStatusPageFormSubmitRoute: StatusPageSpecificFormRouteBuilder =
  (statusPageId: string, formId: string): string => {
    return `${getStatusPageFormRoute(statusPageId, formId)}/submit`;
  };

export const getStatusPageFormFollowUpRoute: StatusPageSpecificFormRouteBuilder =
  (statusPageId: string, formId: string): string => {
    return `${getStatusPageFormRoute(statusPageId, formId)}/follow-up`;
  };

export const getStatusPageFormFollowUpReplyRoute: StatusPageSpecificFormRouteBuilder =
  (statusPageId: string, formId: string): string => {
    return `${getStatusPageFormRoute(statusPageId, formId)}/follow-up/reply`;
  };

export const getStatusPageFormFollowUpAddPersonRoute: StatusPageSpecificFormRouteBuilder =
  (statusPageId: string, formId: string): string => {
    return `${getStatusPageFormRoute(statusPageId, formId)}/follow-up/people`;
  };

export const getStatusPageFormFollowUpStopRoute: StatusPageSpecificFormRouteBuilder =
  (statusPageId: string, formId: string): string => {
    return `${getStatusPageFormRoute(statusPageId, formId)}/follow-up/stop`;
  };
