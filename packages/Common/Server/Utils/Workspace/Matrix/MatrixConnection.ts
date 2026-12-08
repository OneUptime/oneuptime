import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import { MATRIX_ROOM_ID_PATTERN } from "../../../../Types/Workspace/WorkspaceChannelLink";
import { MatrixRoomVisibility } from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";

/*
 * WHAT A PROJECT'S MATRIX CONNECTION IS.
 *
 * Unlike SaaS workspaces with a single central API endpoint, Matrix is a
 * federated / self-hosted protocol: each sovereign or enterprise project
 * connects to its own homeserver (for example Synapse, Dendrite, Conduit,
 * Tchap, or BwMessenger) using a dedicated bot account's access token.
 *
 * WorkspaceBase hands providers the project's encrypted server-only
 * `authToken` string. We pack the normalized connection parameters (including
 * the bot's access token and optional Appservice HS token) as JSON inside
 * `WorkspaceProjectAuthToken.authToken` (which is encrypted at rest and never
 * readable via CRUD APIs). Public non-secret metadata (homeserverUrl,
 * botUserId, defaultRoomVisibility, webClientUrl, appserviceConfigured) is
 * stored separately in `miscData` for the Dashboard UI.
 */
export interface MatrixConnectionData {
  // https://matrix.internal.gov, with no trailing slash.
  homeserverUrl: string;
  // The bot's Matrix Client-Server access token (secret).
  accessToken: string;
  // Full Matrix user ID: @oneuptime:internal.gov
  botUserId: string;
  // Optional Appservice hs_token authenticating inbound Synapse/Dendrite transactions (secret).
  appserviceHsToken?: string | undefined;
  // Default room visibility for auto-created incident/alert war rooms ("private" by default).
  defaultRoomVisibility?: MatrixRoomVisibility | undefined;
  // Optional Element / Tchap / BwMessenger web client URL for "Open in Matrix" deep links.
  webClientUrl?: string | undefined;
}

const NOT_A_CONNECTION_MESSAGE: string =
  "This project's Matrix connection could not be read. Please disconnect Matrix in Project Settings and connect it again.";

// Matrix user ID: @localpart:server_name (rejects whitespace, path traversal, and control chars).
const MATRIX_USER_ID_PATTERN: RegExp =
  /^@[A-Za-z0-9._=-]{1,200}:[A-Za-z0-9.-]+(?::\d{1,5})?$/;

// Matrix room alias: #localpart:server_name
const MATRIX_ROOM_ALIAS_PATTERN: RegExp =
  /^#[A-Za-z0-9._=-]{1,200}:[A-Za-z0-9.-]+(?::\d{1,5})?$/;

// Matrix event ID: $opaque (v3+ base64url / v1 $local:server).
const MATRIX_EVENT_ID_PATTERN: RegExp = /^\$[A-Za-z0-9._~:+/=-]{1,255}$/;

const HAS_SCHEME_PATTERN: RegExp = /^[a-z][a-z0-9+.-]*:\/\//i;
const MAX_URL_LENGTH: number = 2048;
const MAX_ACCESS_TOKEN_LENGTH: number = 2048;
const MAX_APPSERVICE_TOKEN_LENGTH: number = 512;

function hasWhitespaceOrControlChar(value: string): boolean {
  for (let i: number = 0; i < value.length; i++) {
    const code: number = value.charCodeAt(i);

    if (code <= 32 || code === 127) {
      return true;
    }
  }

  return false;
}

function stripTrailingSlashes(path: string): string {
  let end: number = path.length;

  while (end > 0 && path[end - 1] === "/") {
    end--;
  }

  return path.substring(0, end);
}

export default class MatrixConnection {
  public static isMatrixUserId(value: unknown): value is string {
    return (
      typeof value === "string" &&
      MATRIX_USER_ID_PATTERN.test(value) &&
      !value.includes("..")
    );
  }

  public static isMatrixRoomId(value: unknown): value is string {
    return (
      typeof value === "string" &&
      MATRIX_ROOM_ID_PATTERN.test(value) &&
      !value.includes("..")
    );
  }

  public static isMatrixRoomAlias(value: unknown): value is string {
    return (
      typeof value === "string" &&
      MATRIX_ROOM_ALIAS_PATTERN.test(value) &&
      !value.includes("..")
    );
  }

  public static isMatrixEventId(value: unknown): value is string {
    return (
      typeof value === "string" &&
      MATRIX_EVENT_ID_PATTERN.test(value) &&
      !value.includes("..")
    );
  }

  public static assertMatrixUserId(value: unknown, what: string): string {
    const trimmed: string = typeof value === "string" ? value.trim() : "";

    if (!MatrixConnection.isMatrixUserId(trimmed)) {
      throw new BadDataException(
        `The Matrix ${what} user ID is not valid. Expected format: @username:homeserver.example.`,
      );
    }

    return trimmed;
  }

  public static assertMatrixRoomId(value: unknown): string {
    const trimmed: string = typeof value === "string" ? value.trim() : "";

    if (!MatrixConnection.isMatrixRoomId(trimmed)) {
      throw new BadDataException(
        "The Matrix room ID is not valid. Expected format: !roomid:homeserver.example.",
      );
    }

    return trimmed;
  }

  public static normalizeHomeserverUrl(value: unknown): string {
    if (typeof value !== "string" || !value.trim()) {
      throw new BadDataException(
        "Please enter the address of your Matrix homeserver, for example https://matrix.internal.gov.",
      );
    }

    let text: string = value.trim();

    if (text.length > MAX_URL_LENGTH) {
      throw new BadDataException("The Matrix homeserver address is too long.");
    }

    if (!HAS_SCHEME_PATTERN.test(text)) {
      text = `https://${text}`;
    }

    let parsed: globalThis.URL;

    try {
      parsed = new globalThis.URL(text);
    } catch {
      throw new BadDataException(
        "The Matrix homeserver address is not a valid web address. Please enter it as https://matrix.internal.gov.",
      );
    }

    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      throw new BadDataException(
        "The Matrix homeserver address must start with https:// or http://.",
      );
    }

    if (parsed.username || parsed.password) {
      throw new BadDataException(
        "Please enter the Matrix homeserver address without a username or password in it.",
      );
    }

    if (parsed.search || parsed.hash) {
      throw new BadDataException(
        "Please enter only the base URL of your Matrix homeserver, without query parameters or fragments.",
      );
    }

    if (!parsed.hostname) {
      throw new BadDataException(
        "The Matrix homeserver address is not a valid web address. Please enter it as https://matrix.internal.gov.",
      );
    }

    const cleanPath: string = stripTrailingSlashes(parsed.pathname);

    return `${parsed.protocol}//${parsed.host}${cleanPath}`;
  }

  public static normalizeWebClientUrl(value: unknown): string | undefined {
    if (value === undefined || value === null) {
      return undefined;
    }

    if (typeof value !== "string" || !value.trim()) {
      return undefined;
    }

    let text: string = value.trim();

    if (text.length > MAX_URL_LENGTH) {
      throw new BadDataException("The Matrix web client address is too long.");
    }

    if (!HAS_SCHEME_PATTERN.test(text)) {
      text = `https://${text}`;
    }

    let parsed: globalThis.URL;

    try {
      parsed = new globalThis.URL(text);
    } catch {
      throw new BadDataException(
        "The Matrix web client address is not a valid web address. Please enter it as https://element.internal.gov.",
      );
    }

    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      throw new BadDataException(
        "The Matrix web client address must start with https:// or http://.",
      );
    }

    if (parsed.username || parsed.password || parsed.search || parsed.hash) {
      throw new BadDataException(
        "Please enter only the base URL of your Matrix web client, without credentials, query parameters, or fragments.",
      );
    }

    if (!parsed.hostname) {
      throw new BadDataException(
        "The Matrix web client address is not a valid web address.",
      );
    }

    const cleanPath: string = stripTrailingSlashes(parsed.pathname);

    return `${parsed.protocol}//${parsed.host}${cleanPath}`;
  }

  public static normalizeAccessToken(value: unknown): string {
    const token: string = typeof value === "string" ? value.trim() : "";

    if (!token) {
      throw new BadDataException(
        "Please enter the access token of the Matrix bot account.",
      );
    }

    if (
      token.length > MAX_ACCESS_TOKEN_LENGTH ||
      hasWhitespaceOrControlChar(token)
    ) {
      throw new BadDataException(
        "The Matrix bot access token is not valid. Check that it contains no spaces or line breaks.",
      );
    }

    return token;
  }

  public static normalizeAppserviceHsToken(value: unknown): string | undefined {
    if (value === undefined || value === null) {
      return undefined;
    }

    if (typeof value !== "string" || !value.trim()) {
      return undefined;
    }

    const token: string = value.trim();

    if (
      token.length > MAX_APPSERVICE_TOKEN_LENGTH ||
      hasWhitespaceOrControlChar(token)
    ) {
      throw new BadDataException(
        "The Matrix Appservice HS token is not valid. Check that it contains no spaces or line breaks.",
      );
    }

    return token;
  }

  public static normalizeDefaultRoomVisibility(
    value: unknown,
  ): MatrixRoomVisibility {
    if (value === "public") {
      return "public";
    }

    return "private";
  }

  public static extractLocalpart(userId: string): string {
    const trimmed: string = userId.trim();

    if (!trimmed.startsWith("@")) {
      return trimmed;
    }

    const colonIndex: number = trimmed.indexOf(":");

    return colonIndex > 1
      ? trimmed.substring(1, colonIndex)
      : trimmed.substring(1);
  }

  public static toAuthToken(connection: MatrixConnectionData): string {
    const json: JSONObject = {
      homeserverUrl: MatrixConnection.normalizeHomeserverUrl(
        connection.homeserverUrl,
      ),
      accessToken: MatrixConnection.normalizeAccessToken(
        connection.accessToken,
      ),
      botUserId: MatrixConnection.assertMatrixUserId(
        connection.botUserId,
        "bot",
      ),
      defaultRoomVisibility: MatrixConnection.normalizeDefaultRoomVisibility(
        connection.defaultRoomVisibility,
      ),
    };

    const hsToken: string | undefined =
      MatrixConnection.normalizeAppserviceHsToken(connection.appserviceHsToken);

    if (hsToken) {
      json["appserviceHsToken"] = hsToken;
    }

    const webClientUrl: string | undefined =
      MatrixConnection.normalizeWebClientUrl(connection.webClientUrl);

    if (webClientUrl) {
      json["webClientUrl"] = webClientUrl;
    }

    return JSON.stringify(json);
  }

  public static fromAuthToken(authToken: string): MatrixConnectionData {
    let parsed: unknown;

    try {
      parsed = JSON.parse(authToken);
    } catch {
      throw new BadDataException(NOT_A_CONNECTION_MESSAGE);
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new BadDataException(NOT_A_CONNECTION_MESSAGE);
    }

    const json: JSONObject = parsed as JSONObject;

    try {
      const appserviceHsToken: string | undefined =
        MatrixConnection.normalizeAppserviceHsToken(json["appserviceHsToken"]);
      const webClientUrl: string | undefined =
        MatrixConnection.normalizeWebClientUrl(json["webClientUrl"]);

      return {
        homeserverUrl: MatrixConnection.normalizeHomeserverUrl(
          json["homeserverUrl"],
        ),
        accessToken: MatrixConnection.normalizeAccessToken(json["accessToken"]),
        botUserId: MatrixConnection.assertMatrixUserId(
          json["botUserId"],
          "bot",
        ),
        defaultRoomVisibility: MatrixConnection.normalizeDefaultRoomVisibility(
          json["defaultRoomVisibility"],
        ),
        ...(appserviceHsToken ? { appserviceHsToken: appserviceHsToken } : {}),
        ...(webClientUrl ? { webClientUrl: webClientUrl } : {}),
      };
    } catch {
      throw new BadDataException(NOT_A_CONNECTION_MESSAGE);
    }
  }
}
