import ObjectID from "../ObjectID";
import { isBase64 } from "../../Utils/CollaborativeDocument/DocumentBase64";

/*
 * WHAT A PAGE AND THE SERVER SAY TO EACH OTHER ABOUT A POSTMORTEM BEING
 * WRITTEN TOGETHER (#12071), over the Dashboard's realtime connection
 * (EventName.JoinPostmortemDocument and the events after it).
 *
 * Yjs updates, state vectors and awareness updates travel as base64: the
 * realtime cluster between the App servers carries JSON only. Everything a
 * page sends is read here first, by the server and by the tests, so a
 * malformed message is refused before anything is done with it.
 */

// The largest edit one message may carry, decoded.
export const MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES: number = 4 * 1024 * 1024;

// The largest awareness update (who is here, their cursor), decoded.
export const MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES: number = 64 * 1024;

// The largest a postmortem's document may grow to, all its history merged.
export const MAX_POSTMORTEM_DOCUMENT_BYTES: number = 16 * 1024 * 1024;

// Why the server did not do what a page asked.
export enum PostmortemDocumentRefusal {
  // The page sent something that is not a message of this kind.
  InvalidRequest = "InvalidRequest",
  // Its session cannot be used: the page refreshes it and joins again.
  AuthenticationRequired = "AuthenticationRequired",
  // The project needs an SSO sign-in the session does not have.
  SsoRequired = "SsoRequired",
  // The person may not read the incident (or it is gone).
  NotAuthorized = "NotAuthorized",
  // The person may read the postmortem, but not change it.
  ReadOnly = "ReadOnly",
  // The page sent an edit to a postmortem it has not joined.
  NotJoined = "NotJoined",
  // The edit, or the document with it, is larger than is kept.
  TooLarge = "TooLarge",
  // Something failed on the server; the page tries again.
  Failed = "Failed",
}

export interface PostmortemDocumentJoinRequest {
  tenantId: string;
  incidentId: string;
  // The Yjs state vector of the document the page holds, as base64.
  stateVector: string;
}

export type PostmortemDocumentJoinAnswer =
  | {
      isJoined: true;
      // Whether the person may change the postmortem.
      canEdit: boolean;
      // What the page is missing of the document, as a Yjs update in base64.
      update: string;
      // The server's state vector, so the page sends what the server is missing.
      stateVector: string;
    }
  | { isJoined: false; refusal: PostmortemDocumentRefusal };

export interface PostmortemDocumentUpdateRequest {
  tenantId: string;
  incidentId: string;
  // A Yjs update, as base64.
  update: string;
}

export type PostmortemDocumentUpdateAnswer =
  | { isSaved: true }
  | { isSaved: false; refusal: PostmortemDocumentRefusal };

export interface PostmortemDocumentAwarenessRequest {
  tenantId: string;
  incidentId: string;
  // A Yjs awareness update, as base64.
  update: string;
}

export interface PostmortemDocumentLeaveRequest {
  tenantId: string;
  incidentId: string;
}

export enum PostmortemDocumentEventKind {
  // An edit someone else made (or a note written elsewhere, merged in).
  Update = "Update",
  /*
   * Who is here and where their cursor is - and who left: a page that goes
   * is said to have left by an update of its clients with no state.
   */
  Awareness = "Awareness",
}

// What the server sends to the document's room, under the room's name.
export interface PostmortemDocumentEvent {
  kind: PostmortemDocumentEventKind;
  // The Yjs update or awareness update, as base64.
  update: string;
}

const isId: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return typeof value === "string" && ObjectID.isValidUUID(value);
};

// The decoded size of base64 text, without decoding it.
export const getBase64DecodedLength: (text: string) => number = (
  text: string,
): number => {
  let padding: number = 0;

  if (text.endsWith("==")) {
    padding = 2;
  } else if (text.endsWith("=")) {
    padding = 1;
  }

  return Math.floor((text.length * 3) / 4) - padding;
};

const readTarget: (
  data: unknown,
) => { tenantId: string; incidentId: string } | null = (
  data: unknown,
): { tenantId: string; incidentId: string } | null => {
  if (!data || typeof data !== "object") {
    return null;
  }

  const record: Record<string, unknown> = data as Record<string, unknown>;

  if (!isId(record["tenantId"]) || !isId(record["incidentId"])) {
    return null;
  }

  return {
    tenantId: record["tenantId"].toLowerCase(),
    incidentId: record["incidentId"].toLowerCase(),
  };
};

const readBase64Field: (
  data: unknown,
  name: string,
  maxBytes: number,
) => string | null = (
  data: unknown,
  name: string,
  maxBytes: number,
): string | null => {
  const value: unknown = (data as Record<string, unknown>)[name];

  if (!isBase64(value) || getBase64DecodedLength(value) > maxBytes) {
    return null;
  }

  return value;
};

export const parsePostmortemDocumentJoinRequest: (
  data: unknown,
) => PostmortemDocumentJoinRequest | null = (
  data: unknown,
): PostmortemDocumentJoinRequest | null => {
  const target: { tenantId: string; incidentId: string } | null =
    readTarget(data);

  if (!target) {
    return null;
  }

  // A state vector is a few bytes per person who ever edited.
  const stateVector: string | null = readBase64Field(
    data,
    "stateVector",
    65536,
  );

  if (stateVector === null) {
    return null;
  }

  return { ...target, stateVector: stateVector };
};

export const parsePostmortemDocumentUpdateRequest: (
  data: unknown,
) => PostmortemDocumentUpdateRequest | null = (
  data: unknown,
): PostmortemDocumentUpdateRequest | null => {
  const target: { tenantId: string; incidentId: string } | null =
    readTarget(data);

  if (!target) {
    return null;
  }

  const update: string | null = readBase64Field(
    data,
    "update",
    MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
  );

  if (!update) {
    return null;
  }

  return { ...target, update: update };
};

export const parsePostmortemDocumentAwarenessRequest: (
  data: unknown,
) => PostmortemDocumentAwarenessRequest | null = (
  data: unknown,
): PostmortemDocumentAwarenessRequest | null => {
  const target: { tenantId: string; incidentId: string } | null =
    readTarget(data);

  if (!target) {
    return null;
  }

  const update: string | null = readBase64Field(
    data,
    "update",
    MAX_POSTMORTEM_DOCUMENT_AWARENESS_BYTES,
  );

  if (!update) {
    return null;
  }

  return { ...target, update: update };
};

export const parsePostmortemDocumentLeaveRequest: (
  data: unknown,
) => PostmortemDocumentLeaveRequest | null = (
  data: unknown,
): PostmortemDocumentLeaveRequest | null => {
  return readTarget(data);
};

// An event the page heard, read as one (or null when it is not one).
export const parsePostmortemDocumentEvent: (
  data: unknown,
) => PostmortemDocumentEvent | null = (
  data: unknown,
): PostmortemDocumentEvent | null => {
  if (!data || typeof data !== "object") {
    return null;
  }

  const record: Record<string, unknown> = data as Record<string, unknown>;
  const kind: unknown = record["kind"];

  if (
    (kind === PostmortemDocumentEventKind.Update ||
      kind === PostmortemDocumentEventKind.Awareness) &&
    isBase64(record["update"])
  ) {
    return { kind: kind, update: record["update"] };
  }

  return null;
};
