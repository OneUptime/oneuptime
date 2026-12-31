import API from "./API";
import { STATUS_PAGE_API_URL } from "./Config";
import {
  clearAllStatusPageRequestDeepLinks,
  getDeepLinkStorageKey,
  hasPendingStatusPageRequestFollowUp,
  PENDING_HEAD_LINK_STORAGE_KEY,
} from "./StatusPageRequestLinkStorage";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import {
  PublicFormRequest,
  PublicFormRequestAccess,
  PublicFormRequestMessage,
  PublicFormRequestStateChange,
  readFormFollowUpCredential,
} from "Common/Types/Form/FormFollowUp";
import {
  PublicForm,
  PublicFormSubmissionRequest,
  PublicFormSubmissionResult,
} from "Common/Types/Form/FormPublic";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  getStatusPageFormFollowUpAddPersonRoute,
  getStatusPageFormFollowUpReplyRoute,
  getStatusPageFormFollowUpRoute,
  getStatusPageFormFollowUpStopRoute,
  getStatusPageFormRoute,
  getStatusPageFormsListRoute,
  getStatusPageFormSubmitRoute,
  STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER,
  STATUS_PAGE_FORM_ID_PARAMETER,
  STATUS_PAGE_FORM_REQUEST_PARAMETER,
  StatusPageFormsListResponse,
} from "Common/Types/StatusPage/StatusPageForms";

/*
 * Client helpers for the Status Page Requests tab: API calls (going through
 * StatusPage's own API client so private-user cookies, SSO sessions and custom
 * domain refresh work automatically), deep-link credential extraction from
 * email links, and conversation timeline merging.
 */

export interface StatusPageRequestDeepLink {
  formId: string;
  access: PublicFormRequestAccess;
}

export {
  clearAllStatusPageRequestDeepLinks,
  hasPendingStatusPageRequestFollowUp,
};

const isPlainObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return value !== null && typeof value === "object" && !Array.isArray(value);
};

const parseDeepLink: (value: unknown) => StatusPageRequestDeepLink | null = (
  value: unknown,
): StatusPageRequestDeepLink | null => {
  if (!isPlainObject(value) || !isPlainObject(value["access"])) {
    return null;
  }

  const formId: string =
    typeof value["formId"] === "string" ? value["formId"].trim() : "";

  if (!ObjectID.isValidUUID(formId)) {
    return null;
  }

  const access: Record<string, unknown> = value["access"];
  const credential: unknown = access["credential"];
  const submissionId: unknown = access["submissionId"];

  if (
    typeof credential === "string" &&
    readFormFollowUpCredential(credential)
  ) {
    return { formId: formId, access: { credential: credential } };
  }

  if (typeof submissionId === "string" && ObjectID.isValidUUID(submissionId)) {
    return { formId: formId, access: { submissionId: submissionId } };
  }

  return null;
};

export const keepStatusPageRequestDeepLink: (
  statusPageId: string,
  link: StatusPageRequestDeepLink | null,
) => void = (
  statusPageId: string,
  link: StatusPageRequestDeepLink | null,
): void => {
  try {
    const key: string = getDeepLinkStorageKey(statusPageId);

    if (!link) {
      window.sessionStorage.removeItem(key);
      return;
    }

    window.sessionStorage.setItem(key, JSON.stringify(link));
  } catch {
    // Private browsing or blocked storage: keep working in-memory.
  }
};

/*
 * Reads ?formId=...&request=... or ?formId=...&followUp=... from the address
 * bar, immediately strips the query parameters with replaceState so a secret
 * follow-up credential never lingers in the address bar or browser history,
 * and persists it in tab sessionStorage so it survives a login/SSO round trip.
 */
export const takeStatusPageRequestDeepLink: (
  statusPageId: string,
) => StatusPageRequestDeepLink | null = (
  statusPageId: string,
): StatusPageRequestDeepLink | null => {
  let fromUrl: StatusPageRequestDeepLink | null = null;

  try {
    const address: globalThis.URL = new globalThis.URL(window.location.href);
    const formId: string | null = address.searchParams.get(
      STATUS_PAGE_FORM_ID_PARAMETER,
    );
    const credential: string | null = address.searchParams.get(
      STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER,
    );
    const submissionId: string | null = address.searchParams.get(
      STATUS_PAGE_FORM_REQUEST_PARAMETER,
    );

    if (formId !== null || credential !== null || submissionId !== null) {
      address.searchParams.delete(STATUS_PAGE_FORM_ID_PARAMETER);
      address.searchParams.delete(STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER);
      address.searchParams.delete(STATUS_PAGE_FORM_REQUEST_PARAMETER);
      window.history.replaceState(
        window.history.state,
        "",
        `${address.pathname}${address.search}${address.hash}`,
      );

      if (formId && credential !== null) {
        fromUrl = parseDeepLink({
          formId: formId,
          access: { credential: credential },
        });
      } else if (formId && submissionId !== null) {
        fromUrl = parseDeepLink({
          formId: formId,
          access: { submissionId: submissionId },
        });
      }
    }
  } catch {
    fromUrl = null;
  }

  if (fromUrl) {
    keepStatusPageRequestDeepLink(statusPageId, fromUrl);
    return fromUrl;
  }

  try {
    const pendingRaw: string | null = window.sessionStorage.getItem(
      PENDING_HEAD_LINK_STORAGE_KEY,
    );
    if (pendingRaw) {
      window.sessionStorage.removeItem(PENDING_HEAD_LINK_STORAGE_KEY);
      const pending: unknown = JSON.parse(pendingRaw);
      if (isPlainObject(pending)) {
        const formId: unknown = pending["formId"];
        const followUp: unknown = pending["followUp"];
        const request: unknown = pending["request"];
        let fromHead: StatusPageRequestDeepLink | null = null;
        if (typeof formId === "string" && typeof followUp === "string") {
          fromHead = parseDeepLink({
            formId: formId,
            access: { credential: followUp },
          });
        } else if (typeof formId === "string" && typeof request === "string") {
          fromHead = parseDeepLink({
            formId: formId,
            access: { submissionId: request },
          });
        }
        if (fromHead) {
          keepStatusPageRequestDeepLink(statusPageId, fromHead);
          return fromHead;
        }
      }
    }
  } catch {
    // Ignore malformed stashed link.
  }

  try {
    const stored: string | null = window.sessionStorage.getItem(
      getDeepLinkStorageKey(statusPageId),
    );

    if (!stored) {
      return null;
    }

    return parseDeepLink(JSON.parse(stored));
  } catch {
    return null;
  }
};

export type StatusPageRequestConversationEntry =
  | { kind: "message"; message: PublicFormRequestMessage }
  | { kind: "stateChange"; change: PublicFormRequestStateChange };

export const mergeStatusPageRequestConversation: (
  request: Pick<PublicFormRequest, "messages" | "stateChanges">,
) => Array<StatusPageRequestConversationEntry> = (
  request: Pick<PublicFormRequest, "messages" | "stateChanges">,
): Array<StatusPageRequestConversationEntry> => {
  interface TimedEntry {
    when: string;
    order: number;
    entry: StatusPageRequestConversationEntry;
  }

  const entries: Array<TimedEntry> = [];

  request.messages.forEach(
    (message: PublicFormRequestMessage, index: number) => {
      entries.push({
        when: message.createdAt,
        order: index,
        entry: { kind: "message", message: message },
      });
    },
  );

  const messageCount: number = request.messages.length;

  request.stateChanges.forEach(
    (change: PublicFormRequestStateChange, index: number) => {
      entries.push({
        when: change.changedAt,
        order: messageCount + index,
        entry: { kind: "stateChange", change: change },
      });
    },
  );

  entries.sort((a: TimedEntry, b: TimedEntry): number => {
    const byTime: number = a.when.localeCompare(b.when);

    if (byTime !== 0) {
      return byTime;
    }

    return a.order - b.order;
  });

  return entries.map((item: TimedEntry): StatusPageRequestConversationEntry => {
    return item.entry;
  });
};

const apiUrl: (route: string) => URL = (route: string): URL => {
  return URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(route);
};

export const loadStatusPageFormsList: (
  statusPageId: ObjectID,
) => Promise<StatusPageFormsListResponse> = async (
  statusPageId: ObjectID,
): Promise<StatusPageFormsListResponse> => {
  const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
    url: apiUrl(getStatusPageFormsListRoute(statusPageId.toString())),
  });

  if (response.isFailure()) {
    throw response;
  }

  const data: Record<string, unknown> = response.data || {};

  return {
    forms: Array.isArray(data["forms"])
      ? (data["forms"] as StatusPageFormsListResponse["forms"])
      : [],
    signedInAs:
      typeof data["signedInAs"] === "string" && data["signedInAs"].trim()
        ? data["signedInAs"].trim()
        : undefined,
    requests: Array.isArray(data["requests"])
      ? (data["requests"] as StatusPageFormsListResponse["requests"])
      : [],
    includesSharedRequests: data["includesSharedRequests"] === true,
    hasOlderRequests: data["hasOlderRequests"] === true,
  };
};

export const loadStatusPageForm: (
  statusPageId: ObjectID,
  formId: string,
) => Promise<PublicForm> = async (
  statusPageId: ObjectID,
  formId: string,
): Promise<PublicForm> => {
  const response: HTTPResponse<JSONObject> = await API.get<JSONObject>({
    url: apiUrl(getStatusPageFormRoute(statusPageId.toString(), formId)),
  });

  if (response.isFailure()) {
    throw response;
  }

  return response.data as unknown as PublicForm;
};

export const submitStatusPageForm: (
  statusPageId: ObjectID,
  formId: string,
  request: PublicFormSubmissionRequest,
) => Promise<PublicFormSubmissionResult> = async (
  statusPageId: ObjectID,
  formId: string,
  request: PublicFormSubmissionRequest,
): Promise<PublicFormSubmissionResult> => {
  const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
    url: apiUrl(getStatusPageFormSubmitRoute(statusPageId.toString(), formId)),
    data: request as unknown as JSONObject,
  });

  if (response.isFailure()) {
    throw response;
  }

  return response.data as unknown as PublicFormSubmissionResult;
};

export const loadStatusPageFollowUpRequest: (
  statusPageId: ObjectID,
  formId: string,
  access: PublicFormRequestAccess,
) => Promise<PublicFormRequest> = async (
  statusPageId: ObjectID,
  formId: string,
  access: PublicFormRequestAccess,
): Promise<PublicFormRequest> => {
  const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
    url: apiUrl(
      getStatusPageFormFollowUpRoute(statusPageId.toString(), formId),
    ),
    data: { access: access } as unknown as JSONObject,
  });

  if (response.isFailure()) {
    throw response;
  }

  return response.data as unknown as PublicFormRequest;
};

export const replyToStatusPageFollowUpRequest: (data: {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
  answers: Record<string, unknown>;
}) => Promise<PublicFormRequest> = async (data: {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
  answers: Record<string, unknown>;
}): Promise<PublicFormRequest> => {
  const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
    url: apiUrl(
      getStatusPageFormFollowUpReplyRoute(
        data.statusPageId.toString(),
        data.formId,
      ),
    ),
    data: {
      access: data.access,
      answers: data.answers,
    } as unknown as JSONObject,
  });

  if (response.isFailure()) {
    throw response;
  }

  return response.data as unknown as PublicFormRequest;
};

export const addPersonToStatusPageFollowUpRequest: (data: {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
  email: string;
  name?: string | undefined;
}) => Promise<PublicFormRequest> = async (data: {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
  email: string;
  name?: string | undefined;
}): Promise<PublicFormRequest> => {
  const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
    url: apiUrl(
      getStatusPageFormFollowUpAddPersonRoute(
        data.statusPageId.toString(),
        data.formId,
      ),
    ),
    data: {
      access: data.access,
      email: data.email,
      ...(data.name ? { name: data.name } : {}),
    } as unknown as JSONObject,
  });

  if (response.isFailure()) {
    throw response;
  }

  return response.data as unknown as PublicFormRequest;
};

export const stopFollowingStatusPageRequest: (data: {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
}) => Promise<void> = async (data: {
  statusPageId: ObjectID;
  formId: string;
  access: PublicFormRequestAccess;
}): Promise<void> => {
  const response: HTTPResponse<JSONObject> = await API.post<JSONObject>({
    url: apiUrl(
      getStatusPageFormFollowUpStopRoute(
        data.statusPageId.toString(),
        data.formId,
      ),
    ),
    data: {
      access: data.access,
    } as unknown as JSONObject,
  });

  if (response.isFailure()) {
    throw response;
  }
};
