import crypto from "crypto";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import Dictionary from "../../../../Types/Dictionary";
import APIException from "../../../../Types/Exception/ApiException";
import BadDataException from "../../../../Types/Exception/BadDataException";
import BadRequestException from "../../../../Types/Exception/BadRequestException";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceMessagePayload, {
  WorkspaceCheckboxBlock,
  WorkspaceDatePickerBlock,
  WorkspaceDateTimePickerBlock,
  WorkspaceDropdownBlock,
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspaceModalBlock,
  WorkspaceNumberInputBlock,
  WorkspacePayloadButtons,
  WorkspacePayloadContext,
  WorkspacePayloadHeader,
  WorkspacePayloadImage,
  WorkspacePayloadMarkdown,
  WorkspaceTextAreaBlock,
  WorkspaceTextBoxBlock,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceRefusal from "../../../../Utils/Workspace/WorkspaceRefusal";
import logger, { LogAttributes } from "../../Logger";
import SafeWebhookRequest, {
  WEBHOOK_MAX_RESPONSE_BYTES,
  WebhookAnswerTooLargeException,
  WebhookTarget,
} from "../../SafeWebhookRequest";
import { WebhookTargetValidationOptions } from "../../SSRFProtection";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceBase, {
  WorkspaceChannel,
  WorkspaceDirectMessageLocation,
  WorkspaceMessageLocation,
  WorkspaceSendMessageResponse,
  WorkspaceThread,
} from "../WorkspaceBase";
import WorkspaceChannelNotFound from "../WorkspaceChannelNotFound";
import {
  WorkspaceChannelPost,
  WorkspaceChannelPosts,
} from "../WorkspaceDeliveryMetrics";
import WorkspacePostRefusalUtil, {
  WorkspacePostRefusal,
} from "../WorkspacePostRefusal";
import MatrixConnection, { MatrixConnectionData } from "./MatrixConnection";
import MatrixMarkdown, {
  MatrixFormattedContent,
  MatrixRenderedPiece,
} from "./MatrixMarkdown";
import MatrixRefusal, {
  MatrixAnswer,
  MatrixChannelRefusedException,
} from "./MatrixRefusal";

export interface MatrixWhoAmIResult {
  userId: string;
  deviceId?: string | undefined;
  displayName?: string | undefined;
}

export interface MatrixJoinedMember {
  userId: string;
  displayName?: string | undefined;
}

export class MatrixRequestError extends BadRequestException {
  public readonly statusCode: number;
  public readonly errcode: string;

  public constructor(data: {
    message: string;
    statusCode: number;
    errcode: string;
  }) {
    super(data.message);
    this.statusCode = data.statusCode;
    this.errcode = data.errcode;
  }
}

export default class MatrixUtil extends WorkspaceBase {
  public static readonly REQUEST_TIMEOUT_IN_MS: number = 15000;
  public static readonly SERVER_MAX_RESPONSE_BYTES: number =
    WEBHOOK_MAX_RESPONSE_BYTES;
  public static readonly MAX_JOINED_ROOMS_TO_INSPECT: number = 200;

  private static readonly SERVER_METHODS: ReadonlyArray<HTTPMethod> = [
    HTTPMethod.GET,
    HTTPMethod.POST,
    HTTPMethod.PUT,
    HTTPMethod.DELETE,
  ];

  public static readonly SERVER_TARGET_VALIDATION: WebhookTargetValidationOptions =
    {
      allowPrivateNetworkTargets: true,
      targetLabel: "Matrix homeserver address",
    };

  public static scrubSecrets(
    text: string,
    secrets: Array<string | undefined>,
  ): string {
    let result: string = text || "";

    for (const secret of secrets) {
      if (secret && secret.length >= 4 && result.includes(secret)) {
        result = result.split(secret).join("[REDACTED]");
      }
    }

    return result;
  }

  public static async resolveServerTarget(url: string): Promise<WebhookTarget> {
    try {
      return await SafeWebhookRequest.resolveTarget(
        url,
        MatrixUtil.SERVER_TARGET_VALIDATION,
      );
    } catch (err) {
      throw new BadDataException(WorkspaceBase.getSendErrorMessage(err));
    }
  }

  public static getRequestError(
    response: HTTPErrorResponse,
    secrets?: Array<string | undefined>,
  ): MatrixRequestError {
    const body: JSONObject =
      response.jsonData &&
      typeof response.jsonData === "object" &&
      !Array.isArray(response.jsonData)
        ? (response.jsonData as JSONObject)
        : {};

    const errcode: string =
      typeof body["errcode"] === "string" ? (body["errcode"] as string) : "";
    const rawMessage: string =
      (typeof body["error"] === "string" && (body["error"] as string)) ||
      response.message ||
      "";
    const safeMessage: string = MatrixUtil.scrubSecrets(
      rawMessage,
      secrets || [],
    );

    const described: string = WorkspaceRefusal.describeMatrixRefusal({
      statusCode: response.statusCode,
      errcode: errcode,
      message: safeMessage,
    });

    return new MatrixRequestError({
      message: described,
      statusCode: response.statusCode,
      errcode: errcode,
    });
  }

  @CaptureSpan()
  public static async callServer<T extends JSONObject | JSONArray>(data: {
    homeserverUrl: string;
    accessToken: string;
    method: HTTPMethod;
    path: string;
    body?: JSONObject | JSONArray | undefined;
    query?: Dictionary<string> | undefined;
    retry?: boolean | undefined;
  }): Promise<T> {
    if (!MatrixUtil.SERVER_METHODS.includes(data.method)) {
      throw new BadDataException(`Matrix is not called with ${data.method}.`);
    }

    const baseUrl: string = MatrixConnection.normalizeHomeserverUrl(
      data.homeserverUrl,
    );
    const target: WebhookTarget = await MatrixUtil.resolveServerTarget(
      `${baseUrl}${data.path}`,
    );

    let response: HTTPResponse<T> | HTTPErrorResponse;

    try {
      response = await SafeWebhookRequest.send<T>(target, {
        method: data.method,
        headers: {
          Authorization: `Bearer ${data.accessToken}`,
          "Content-Type": "application/json",
        },
        params: data.query,
        data: data.body,
        retries: data.retry ? 2 : 0,
        exponentialBackoff: true,
        retryOnlyOnRetryableErrors: true,
        timeout: MatrixUtil.REQUEST_TIMEOUT_IN_MS,
        maxContentLength: MatrixUtil.SERVER_MAX_RESPONSE_BYTES,
      });
    } catch (err) {
      if (err instanceof WebhookAnswerTooLargeException) {
        throw new APIException(err.describe("Matrix homeserver's answer"), err);
      }

      const scrubbed: string = MatrixUtil.scrubSecrets(
        WorkspaceBase.getSendErrorMessage(err),
        [data.accessToken],
      );

      throw new APIException(scrubbed);
    }

    if (response instanceof HTTPErrorResponse) {
      throw MatrixUtil.getRequestError(response, [data.accessToken]);
    }

    return (response.jsonData || {}) as T;
  }

  public static createTxnId(): string {
    return `ou_${Date.now()}_${crypto.randomBytes(8).toString("hex")}`;
  }

  @CaptureSpan()
  public static async whoAmI(data: {
    homeserverUrl: string;
    accessToken: string;
  }): Promise<MatrixWhoAmIResult> {
    const result: JSONObject = await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: data.homeserverUrl,
      accessToken: data.accessToken,
      method: HTTPMethod.GET,
      path: "/_matrix/client/v3/account/whoami",
      retry: true,
    });

    const userId: string = MatrixConnection.assertMatrixUserId(
      result["user_id"],
      "bot",
    );
    const deviceId: string | undefined =
      typeof result["device_id"] === "string"
        ? (result["device_id"] as string)
        : undefined;

    let displayName: string | undefined = undefined;

    try {
      const profile: JSONObject = await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: data.homeserverUrl,
        accessToken: data.accessToken,
        method: HTTPMethod.GET,
        path: `/_matrix/client/v3/profile/${encodeURIComponent(userId)}/displayname`,
        retry: true,
      });

      if (
        typeof profile["displayname"] === "string" &&
        (profile["displayname"] as string).trim()
      ) {
        displayName = (profile["displayname"] as string).trim();
      }
    } catch {
      // Display name lookup is optional; whoami already confirmed the bot identity.
    }

    return {
      userId: userId,
      ...(deviceId ? { deviceId: deviceId } : {}),
      ...(displayName ? { displayName: displayName } : {}),
    };
  }

  @CaptureSpan()
  public static async getJoinedRoomIds(data: {
    homeserverUrl: string;
    accessToken: string;
  }): Promise<Array<string>> {
    const result: JSONObject = await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: data.homeserverUrl,
      accessToken: data.accessToken,
      method: HTTPMethod.GET,
      path: "/_matrix/client/v3/joined_rooms",
      retry: true,
    });

    const rawRooms: unknown = result["joined_rooms"];

    if (!Array.isArray(rawRooms)) {
      return [];
    }

    return rawRooms.filter((roomId: unknown): roomId is string => {
      return MatrixConnection.isMatrixRoomId(roomId);
    });
  }

  @CaptureSpan()
  public static async getRoomName(data: {
    connection: MatrixConnectionData;
    roomId: string;
  }): Promise<string | null> {
    const roomId: string = MatrixConnection.assertMatrixRoomId(data.roomId);

    try {
      const state: JSONObject = await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: data.connection.homeserverUrl,
        accessToken: data.connection.accessToken,
        method: HTTPMethod.GET,
        path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/state/m.room.name`,
        retry: true,
      });

      if (typeof state["name"] === "string" && state["name"].trim()) {
        return state["name"].trim();
      }
    } catch {
      // Room may have no m.room.name state event; fall through to canonical alias.
    }

    try {
      const aliasState: JSONObject = await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: data.connection.homeserverUrl,
        accessToken: data.connection.accessToken,
        method: HTTPMethod.GET,
        path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/state/m.room.canonical_alias`,
        retry: true,
      });

      if (
        typeof aliasState["alias"] === "string" &&
        aliasState["alias"].trim()
      ) {
        return aliasState["alias"].trim();
      }
    } catch {
      // No canonical alias either.
    }

    return null;
  }

  @CaptureSpan()
  public static async resolveRoomAlias(data: {
    connection: MatrixConnectionData;
    roomAlias: string;
  }): Promise<string | null> {
    if (!MatrixConnection.isMatrixRoomAlias(data.roomAlias)) {
      return null;
    }

    try {
      const response: JSONObject = await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: data.connection.homeserverUrl,
        accessToken: data.connection.accessToken,
        method: HTTPMethod.GET,
        path: `/_matrix/client/v3/directory/room/${encodeURIComponent(data.roomAlias)}`,
        retry: true,
      });

      return MatrixConnection.isMatrixRoomId(response["room_id"])
        ? (response["room_id"] as string)
        : null;
    } catch {
      return null;
    }
  }

  @CaptureSpan()
  public static async getRoomMembers(data: {
    authToken: string;
    roomId: string;
  }): Promise<Array<MatrixJoinedMember>> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(data.roomId);

    const response: JSONObject = await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.GET,
      path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/joined_members`,
      retry: true,
    });

    const joined: unknown = response["joined"];

    if (!joined || typeof joined !== "object" || Array.isArray(joined)) {
      return [];
    }

    const members: Array<MatrixJoinedMember> = [];

    for (const [userId, info] of Object.entries(joined as JSONObject)) {
      if (!MatrixConnection.isMatrixUserId(userId)) {
        continue;
      }

      const displayName: string | undefined =
        info &&
        typeof info === "object" &&
        !Array.isArray(info) &&
        typeof (info as JSONObject)["display_name"] === "string" &&
        ((info as JSONObject)["display_name"] as string).trim()
          ? ((info as JSONObject)["display_name"] as string).trim()
          : undefined;

      members.push({
        userId: userId,
        ...(displayName ? { displayName: displayName } : {}),
      });
    }

    return members;
  }

  public static override describeError(err: unknown): string {
    const answer: MatrixAnswer | null = MatrixRefusal.getAnswer(err);

    if (answer && err instanceof Error && err.message) {
      return err.message;
    }

    if (answer) {
      return WorkspaceRefusal.describeMatrixRefusal({
        statusCode: answer.statusCode,
        errcode: answer.errcode,
      });
    }

    return WorkspaceBase.getSendErrorMessage(err);
  }

  public static override isMessageGoneError(error: unknown): boolean {
    const answer: MatrixAnswer | null = MatrixRefusal.getAnswer(error);

    return Boolean(
      answer && (answer.statusCode === 404 || answer.errcode === "M_NOT_FOUND"),
    );
  }

  public static override isChannelNameTakenError(error: unknown): boolean {
    const answer: MatrixAnswer | null = MatrixRefusal.getAnswer(error);

    return Boolean(answer && answer.errcode === "M_ROOM_IN_USE");
  }

  public static isUnauthorizedError(error: unknown): boolean {
    const answer: MatrixAnswer | null = MatrixRefusal.getAnswer(error);

    return Boolean(
      answer &&
        (answer.statusCode === 401 ||
          answer.errcode === "M_UNKNOWN_TOKEN" ||
          answer.errcode === "M_MISSING_TOKEN"),
    );
  }

  @CaptureSpan()
  public static override async getUsernameFromUserId(data: {
    authToken: string;
    userId: string;
    projectId: ObjectID;
  }): Promise<string | null> {
    const userId: string = (data.userId || "").trim();

    if (!MatrixConnection.isMatrixUserId(userId)) {
      return null;
    }

    try {
      const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
        data.authToken,
      );
      const profile: JSONObject = await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: connection.homeserverUrl,
        accessToken: connection.accessToken,
        method: HTTPMethod.GET,
        path: `/_matrix/client/v3/profile/${encodeURIComponent(userId)}/displayname`,
        retry: true,
      });

      if (
        typeof profile["displayname"] === "string" &&
        (profile["displayname"] as string).trim()
      ) {
        return (profile["displayname"] as string).trim();
      }
    } catch {
      // Fall back to Matrix localpart so message posts never fail on profile lookups.
    }

    return MatrixConnection.extractLocalpart(userId);
  }

  @CaptureSpan()
  public static override async getAllWorkspaceChannels(data: {
    authToken: string;
    projectId: ObjectID;
  }): Promise<Dictionary<WorkspaceChannel>> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomIds: Array<string> = (
      await MatrixUtil.getJoinedRoomIds({
        homeserverUrl: connection.homeserverUrl,
        accessToken: connection.accessToken,
      })
    ).slice(0, MatrixUtil.MAX_JOINED_ROOMS_TO_INSPECT);

    const channels: Dictionary<WorkspaceChannel> = {};

    for (const roomId of roomIds) {
      const roomName: string =
        (await MatrixUtil.getRoomName({
          connection: connection,
          roomId: roomId,
        })) || roomId;

      channels[roomName] = {
        id: roomId,
        name: roomName,
        workspaceType: WorkspaceType.Matrix,
      };
    }

    return channels;
  }

  @CaptureSpan()
  public static override async getWorkspaceChannelFromChannelId(data: {
    authToken: string;
    channelId: string;
  }): Promise<WorkspaceChannel> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(data.channelId);
    const name: string =
      (await MatrixUtil.getRoomName({
        connection: connection,
        roomId: roomId,
      })) || roomId;

    return {
      id: roomId,
      name: name,
      workspaceType: WorkspaceType.Matrix,
    };
  }

  @CaptureSpan()
  public static override async getWorkspaceChannelFromChannelName(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
  }): Promise<WorkspaceChannel> {
    const target: string = (data.channelName || "").trim();

    if (!target) {
      throw new BadDataException("Matrix room name or room ID is required.");
    }

    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );

    if (MatrixConnection.isMatrixRoomId(target)) {
      return {
        id: target,
        name:
          (await MatrixUtil.getRoomName({
            connection: connection,
            roomId: target,
          })) || target,
        workspaceType: WorkspaceType.Matrix,
      };
    }

    if (MatrixConnection.isMatrixRoomAlias(target)) {
      const resolvedRoomId: string | null = await MatrixUtil.resolveRoomAlias({
        connection: connection,
        roomAlias: target,
      });

      if (resolvedRoomId) {
        return {
          id: resolvedRoomId,
          name: target,
          workspaceType: WorkspaceType.Matrix,
        };
      }
    }

    const allChannels: Dictionary<WorkspaceChannel> =
      await MatrixUtil.getAllWorkspaceChannels({
        authToken: data.authToken,
        projectId: data.projectId,
      });

    const normalizedTarget: string = (data.channelName || "")
      .trim()
      .toLowerCase();

    for (const channel of Object.values(allChannels)) {
      if (
        channel.name.toLowerCase() === normalizedTarget ||
        channel.id.toLowerCase() === normalizedTarget
      ) {
        return channel;
      }
    }

    throw new BadDataException(
      WorkspaceChannelNotFound.getReason({
        workspaceType: WorkspaceType.Matrix,
        channelName: target,
      }),
    );
  }

  @CaptureSpan()
  public static override async doesChannelExist(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
  }): Promise<boolean> {
    try {
      await MatrixUtil.getWorkspaceChannelFromChannelName(data);
      return true;
    } catch {
      return false;
    }
  }

  @CaptureSpan()
  public static override async createChannel(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
    isPrivate?: boolean;
  }): Promise<WorkspaceChannel> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const channelName: string = (data.channelName || "").trim();

    if (!channelName) {
      throw new BadDataException("Matrix room name is required.");
    }

    const effectivePrivate: boolean =
      data.isPrivate !== undefined
        ? data.isPrivate
        : connection.defaultRoomVisibility !== "public";

    const response: JSONObject = await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.POST,
      path: "/_matrix/client/v3/createRoom",
      body: {
        name: channelName,
        preset: effectivePrivate ? "private_chat" : "public_chat",
        visibility: effectivePrivate ? "private" : "public",
      },
    });

    const roomId: string = MatrixConnection.assertMatrixRoomId(
      response["room_id"],
    );

    return {
      id: roomId,
      name: channelName,
      workspaceType: WorkspaceType.Matrix,
    };
  }

  @CaptureSpan()
  public static override async createChannelsIfDoesNotExist(data: {
    authToken: string;
    channelNames: Array<string>;
    projectId: ObjectID;
  }): Promise<Array<WorkspaceChannel>> {
    const results: Array<WorkspaceChannel> = [];

    for (const channelName of data.channelNames) {
      try {
        const existing: WorkspaceChannel =
          await MatrixUtil.getWorkspaceChannelFromChannelName({
            authToken: data.authToken,
            channelName: channelName,
            projectId: data.projectId,
          });

        results.push(existing);
      } catch {
        const created: WorkspaceChannel = await MatrixUtil.createChannel({
          authToken: data.authToken,
          channelName: channelName,
          projectId: data.projectId,
        });

        results.push(created);
      }
    }

    return results;
  }

  @CaptureSpan()
  public static override async joinChannel(data: {
    authToken: string;
    channelId: string;
  }): Promise<void> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const target: string = (data.channelId || "").trim();

    if (
      !MatrixConnection.isMatrixRoomId(target) &&
      !MatrixConnection.isMatrixRoomAlias(target)
    ) {
      throw new BadDataException("The Matrix room ID or alias is not valid.");
    }

    await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.POST,
      path: `/_matrix/client/v3/join/${encodeURIComponent(target)}`,
      body: {},
    });
  }

  @CaptureSpan()
  public static override async inviteUserToChannelByChannelId(data: {
    authToken: string;
    channelId: string;
    workspaceUserId: string;
  }): Promise<void> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(data.channelId);
    const userId: string = MatrixConnection.assertMatrixUserId(
      data.workspaceUserId,
      "member",
    );

    if (userId === connection.botUserId) {
      return;
    }

    try {
      await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: connection.homeserverUrl,
        accessToken: connection.accessToken,
        method: HTTPMethod.POST,
        path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/invite`,
        body: {
          user_id: userId,
        },
      });
    } catch (err) {
      if (
        err instanceof MatrixRequestError &&
        err.statusCode === 403 &&
        err.message.toLowerCase().includes("already in the room")
      ) {
        return;
      }

      throw err;
    }
  }

  @CaptureSpan()
  public static override async inviteUserToChannelByChannelName(data: {
    authToken: string;
    channelName: string;
    workspaceUserId: string;
    projectId: ObjectID;
  }): Promise<void> {
    const channel: WorkspaceChannel =
      await MatrixUtil.getWorkspaceChannelFromChannelName({
        authToken: data.authToken,
        channelName: data.channelName,
        projectId: data.projectId,
      });

    await MatrixUtil.inviteUserToChannelByChannelId({
      authToken: data.authToken,
      channelId: channel.id,
      workspaceUserId: data.workspaceUserId,
    });
  }

  @CaptureSpan()
  public static override async isUserInChannel(data: {
    authToken: string;
    channelId: string;
    userId: string;
  }): Promise<boolean> {
    const members: Array<MatrixJoinedMember> = await MatrixUtil.getRoomMembers({
      authToken: data.authToken,
      roomId: data.channelId,
    });

    return members.some((member: MatrixJoinedMember): boolean => {
      return member.userId === data.userId;
    });
  }

  @CaptureSpan()
  public static override async archiveChannels(data: {
    channelIds: Array<string>;
    authToken: string;
    userId: string;
    sendMessageBeforeArchiving: WorkspacePayloadMarkdown;
    projectId: ObjectID;
  }): Promise<void> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );

    for (const channelId of data.channelIds) {
      if (!MatrixConnection.isMatrixRoomId(channelId)) {
        continue;
      }

      try {
        await MatrixUtil.sendPayloadBlocksToChannel({
          authToken: data.authToken,
          workspaceChannel: {
            id: channelId,
            name: channelId,
            workspaceType: WorkspaceType.Matrix,
          },
          blocks: MatrixUtil.getBlocksFromWorkspaceMessagePayload({
            messageBlocks: [data.sendMessageBeforeArchiving],
          }),
        });
      } catch (err) {
        logger.warn(
          `Could not post closing message to Matrix room ${channelId} before leaving.`,
          { projectId: data.projectId?.toString() } as LogAttributes,
        );
        logger.warn(err, {
          projectId: data.projectId?.toString(),
        } as LogAttributes);
      }

      await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: connection.homeserverUrl,
        accessToken: connection.accessToken,
        method: HTTPMethod.POST,
        path: `/_matrix/client/v3/rooms/${encodeURIComponent(channelId)}/leave`,
        body: {},
      });
    }
  }

  public static toMatrixEventBody(data: {
    blocks: Array<JSONObject>;
    text?: string | undefined;
    replyToMessageId?: string | undefined;
  }): JSONObject {
    const pieces: Array<MatrixRenderedPiece> = data.blocks.map(
      (block: JSONObject): MatrixRenderedPiece => {
        return block as unknown as MatrixRenderedPiece;
      },
    );

    const rendered: MatrixFormattedContent = MatrixMarkdown.renderPieces(
      pieces,
      data.text,
    );

    const payload: JSONObject = {
      msgtype: "m.text",
      body: rendered.body,
      format: "org.matrix.custom.html",
      formatted_body: rendered.formattedBody,
    };

    if (rendered.mentionedUserIds.length > 0) {
      payload["m.mentions"] = {
        user_ids: rendered.mentionedUserIds,
      };
    }

    if (
      data.replyToMessageId &&
      MatrixConnection.isMatrixEventId(data.replyToMessageId)
    ) {
      payload["m.relates_to"] = {
        rel_type: "m.thread",
        event_id: data.replyToMessageId,
        is_falling_back: true,
        "m.in_reply_to": {
          event_id: data.replyToMessageId,
        },
      };
    }

    return payload;
  }

  @CaptureSpan()
  public static override async sendPayloadBlocksToChannel(data: {
    authToken: string;
    workspaceChannel: WorkspaceChannel;
    blocks: Array<JSONObject>;
    text?: string | undefined;
    replyToMessageId?: string | undefined;
  }): Promise<WorkspaceThread> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(
      data.workspaceChannel.id,
    );
    const txnId: string = MatrixUtil.createTxnId();
    const content: JSONObject = MatrixUtil.toMatrixEventBody({
      blocks: data.blocks,
      text: data.text,
      replyToMessageId: data.replyToMessageId,
    });

    const response: JSONObject = await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.PUT,
      path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/send/m.room.message/${encodeURIComponent(txnId)}`,
      body: content,
      retry: true,
    });

    const eventId: string =
      typeof response["event_id"] === "string"
        ? (response["event_id"] as string)
        : txnId;

    return {
      channel: data.workspaceChannel,
      threadId: eventId,
    };
  }

  @CaptureSpan()
  public static override async updateMessage(data: {
    authToken: string;
    projectId: ObjectID;
    location: WorkspaceMessageLocation;
    messageId: string;
    messageBlocks: Array<WorkspaceMessageBlock>;
    text?: string | undefined;
  }): Promise<void> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(
      data.location.channelId,
    );
    const targetEventId: string = (data.messageId || "").trim();

    if (!MatrixConnection.isMatrixEventId(targetEventId)) {
      throw new BadDataException("The Matrix event ID to edit is not valid.");
    }

    const blocks: Array<JSONObject> =
      MatrixUtil.getBlocksFromWorkspaceMessagePayload({
        messageBlocks: data.messageBlocks,
      });
    const newContent: JSONObject = MatrixUtil.toMatrixEventBody({
      blocks: blocks,
      text: data.text,
    });
    const txnId: string = MatrixUtil.createTxnId();

    await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.PUT,
      path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/send/m.room.message/${encodeURIComponent(txnId)}`,
      body: {
        msgtype: "m.text",
        body: `* ${String(newContent["body"] || "")}`,
        format: "org.matrix.custom.html",
        formatted_body: `* ${String(newContent["formatted_body"] || "")}`,
        "m.new_content": newContent,
        "m.relates_to": {
          rel_type: "m.replace",
          event_id: targetEventId,
        },
      },
      retry: true,
    });
  }

  @CaptureSpan()
  public static override async deleteMessage(data: {
    authToken: string;
    projectId: ObjectID;
    location: WorkspaceMessageLocation;
    messageId: string;
  }): Promise<void> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(
      data.location.channelId,
    );
    const targetEventId: string = (data.messageId || "").trim();

    if (!MatrixConnection.isMatrixEventId(targetEventId)) {
      throw new BadDataException("The Matrix event ID to redact is not valid.");
    }

    const txnId: string = MatrixUtil.createTxnId();

    try {
      await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: connection.homeserverUrl,
        accessToken: connection.accessToken,
        method: HTTPMethod.PUT,
        path: `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/redact/${encodeURIComponent(targetEventId)}/${encodeURIComponent(txnId)}`,
        body: {
          reason: "Removed by OneUptime",
        },
        retry: true,
      });
    } catch (err) {
      if (MatrixUtil.isMessageGoneError(err)) {
        return;
      }

      throw err;
    }
  }

  @CaptureSpan()
  public static override async sendDirectMessageToUser(data: {
    authToken: string;
    workspaceUserId: string;
    messageBlocks: Array<WorkspaceMessageBlock>;
  }): Promise<WorkspaceDirectMessageLocation | null> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const targetUserId: string = MatrixConnection.assertMatrixUserId(
      data.workspaceUserId,
      "recipient",
    );

    const created: JSONObject = await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.POST,
      path: "/_matrix/client/v3/createRoom",
      body: {
        is_direct: true,
        preset: "trusted_private_chat",
        invite: [targetUserId],
      },
    });

    const roomId: string = MatrixConnection.assertMatrixRoomId(
      created["room_id"],
    );
    const blocks: Array<JSONObject> =
      MatrixUtil.getBlocksFromWorkspaceMessagePayload({
        messageBlocks: data.messageBlocks,
      });
    const thread: WorkspaceThread = await MatrixUtil.sendPayloadBlocksToChannel(
      {
        authToken: data.authToken,
        workspaceChannel: {
          id: roomId,
          name: targetUserId,
          workspaceType: WorkspaceType.Matrix,
        },
        blocks: blocks,
      },
    );

    return {
      channelId: roomId,
      messageId: thread.threadId,
    };
  }

  @CaptureSpan()
  public static override async sendMessage(data: {
    workspaceMessagePayload: WorkspaceMessagePayload;
    authToken: string;
    userId: string;
    projectId: ObjectID;
    teamId?: string;
  }): Promise<WorkspaceSendMessageResponse> {
    const payload: WorkspaceMessagePayload = data.workspaceMessagePayload;
    const delivery: WorkspaceChannelPosts = new WorkspaceChannelPosts({
      workspaceType: WorkspaceType.Matrix,
      payload: payload,
    });

    const threads: Array<WorkspaceThread> = [];
    const errors: Array<{
      channel: WorkspaceChannel;
      error: string;
      refusal?: WorkspacePostRefusal | undefined;
    }> = [];

    const exceptChannelIds: Set<string> = new Set<string>(
      payload.exceptChannelIds || [],
    );

    const resolvedChannels: Array<WorkspaceChannel> = [];
    const seenIds: Set<string> = new Set<string>();

    const blocks: Array<JSONObject> =
      MatrixUtil.getBlocksFromWorkspaceMessagePayload({
        messageBlocks: payload.messageBlocks || [],
      });

    for (const channelId of payload.channelIds || []) {
      const trimmedId: string = (channelId || "").trim();

      if (
        !trimmedId ||
        exceptChannelIds.has(trimmedId) ||
        seenIds.has(trimmedId)
      ) {
        continue;
      }

      if (!MatrixConnection.isMatrixRoomId(trimmedId)) {
        delivery.recordChannelNotFound(trimmedId);
        errors.push({
          channel: {
            id: trimmedId,
            name: trimmedId,
            workspaceType: WorkspaceType.Matrix,
          },
          error: "The Matrix room ID is not valid.",
        });
        continue;
      }

      seenIds.add(trimmedId);
      resolvedChannels.push({
        id: trimmedId,
        name: trimmedId,
        workspaceType: WorkspaceType.Matrix,
      });
    }

    for (const channelName of payload.channelNames || []) {
      const trimmedName: string = (channelName || "").trim();

      if (!trimmedName) {
        continue;
      }

      try {
        const found: WorkspaceChannel =
          await MatrixUtil.getWorkspaceChannelFromChannelName({
            authToken: data.authToken,
            channelName: trimmedName,
            projectId: data.projectId,
          });

        if (exceptChannelIds.has(found.id) || seenIds.has(found.id)) {
          continue;
        }

        seenIds.add(found.id);
        resolvedChannels.push(found);
      } catch (err) {
        delivery.recordChannelNotFound();
        const refusal: WorkspacePostRefusal | null =
          WorkspacePostRefusalUtil.ofMatrix(err);

        errors.push({
          channel: {
            id: "",
            name: trimmedName,
            workspaceType: WorkspaceType.Matrix,
          },
          error: MatrixUtil.describeError(err),
          ...(refusal ? { refusal: refusal } : {}),
        });
      }
    }

    for (const channel of resolvedChannels) {
      const post: WorkspaceChannelPost = delivery.startPost();

      try {
        const replyToMessageId: string | undefined =
          payload.replyToMessageIdByChannelId?.[channel.id] ||
          payload.replyToMessageId;

        let thread: WorkspaceThread;

        try {
          thread = await MatrixUtil.sendPayloadBlocksToChannel({
            authToken: data.authToken,
            workspaceChannel: channel,
            blocks: blocks,
            text: payload.text,
            replyToMessageId: replyToMessageId,
          });
        } catch (replyErr) {
          if (!replyToMessageId || !MatrixUtil.isMessageGoneError(replyErr)) {
            throw replyErr;
          }

          logger.warn(
            `Matrix thread root ${replyToMessageId} in room ${channel.id} was not found; posting top-level instead.`,
            {
              projectId: data.projectId.toString(),
              channelId: channel.id,
            },
          );

          thread = {
            ...(await MatrixUtil.sendPayloadBlocksToChannel({
              authToken: data.authToken,
              workspaceChannel: channel,
              blocks: blocks,
              text: payload.text,
            })),
            fellBackFromDeletedThread: true,
          };
        }

        post.succeeded();
        threads.push(thread);
      } catch (err) {
        post.failed();
        const refusal: WorkspacePostRefusal | null =
          WorkspacePostRefusalUtil.ofMatrix(err);

        errors.push({
          channel: channel,
          error: MatrixUtil.describeError(err),
          ...(refusal ? { refusal: refusal } : {}),
        });
      }
    }

    return {
      workspaceType: WorkspaceType.Matrix,
      threads: threads,
      ...(errors.length > 0 ? { errors: errors } : {}),
    };
  }

  public static override getHeaderBlock(data: {
    payloadHeaderBlock: WorkspacePayloadHeader;
  }): JSONObject {
    const piece: MatrixRenderedPiece = {
      kind: "header",
      text: data.payloadHeaderBlock.text,
    };

    return piece as unknown as JSONObject;
  }

  public static override getDividerBlock(): JSONObject {
    const piece: MatrixRenderedPiece = {
      kind: "divider",
    };

    return piece as unknown as JSONObject;
  }

  public static override getMarkdownBlock(data: {
    payloadMarkdownBlock: WorkspacePayloadMarkdown;
  }): JSONObject {
    const piece: MatrixRenderedPiece = {
      kind: "markdown",
      text: data.payloadMarkdownBlock.text,
      ...(data.payloadMarkdownBlock.mentions
        ? { mentions: data.payloadMarkdownBlock.mentions }
        : {}),
    };

    return piece as unknown as JSONObject;
  }

  public static override getContextBlock(data: {
    payloadContextBlock: WorkspacePayloadContext;
  }): JSONObject {
    const piece: MatrixRenderedPiece = {
      kind: "markdown",
      text: data.payloadContextBlock.text,
    };

    return piece as unknown as JSONObject;
  }

  public static override getButtonsBlock(data: {
    payloadButtonsBlock: WorkspacePayloadButtons;
  }): JSONObject {
    const links: Array<{ title: string; url: string }> = [];

    for (const button of data.payloadButtonsBlock.buttons || []) {
      const url: string | undefined = button.url?.toString();

      if (url && MatrixMarkdown.isSafeLinkUrl(url)) {
        links.push({
          title: button.title,
          url: url,
        });
      }
    }

    const piece: MatrixRenderedPiece = {
      kind: "links",
      links: links,
    };

    return piece as unknown as JSONObject;
  }

  public static override getButtonBlock(data: {
    payloadButtonBlock: WorkspaceMessagePayloadButton;
  }): JSONObject {
    const url: string | undefined = data.payloadButtonBlock.url?.toString();
    const piece: MatrixRenderedPiece = {
      kind: "links",
      links:
        url && MatrixMarkdown.isSafeLinkUrl(url)
          ? [{ title: data.payloadButtonBlock.title, url: url }]
          : [],
    };

    return piece as unknown as JSONObject;
  }

  public static override getImageBlock(data: {
    payloadImageBlock: WorkspacePayloadImage;
  }): JSONObject {
    const piece: MatrixRenderedPiece = {
      kind: "image",
      imageUrl: data.payloadImageBlock.imageUrl?.toString(),
      altText: data.payloadImageBlock.altText,
    };

    return piece as unknown as JSONObject;
  }

  public static override getTextAreaBlock(_data: {
    payloadTextAreaBlock: WorkspaceTextAreaBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getTextBoxBlock(_data: {
    payloadTextBoxBlock: WorkspaceTextBoxBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getDropdownBlock(_data: {
    payloadDropdownBlock: WorkspaceDropdownBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getCheckboxBlock(_data: {
    payloadCheckboxBlock: WorkspaceCheckboxBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getModalBlock(_data: {
    payloadModalBlock: WorkspaceModalBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getDateTimePickerBlock(_data: {
    payloadDateTimePickerBlock: WorkspaceDateTimePickerBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getDatePickerBlock(_data: {
    payloadDatePickerBlock: WorkspaceDatePickerBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static override getNumberInputBlock(_data: {
    payloadNumberInputBlock: WorkspaceNumberInputBlock;
  }): JSONObject {
    return { kind: "markdown", text: "" };
  }

  public static getChannelRefusedError(data: {
    message: string;
    statusCode: number;
    errcode: string;
  }): MatrixChannelRefusedException {
    return new MatrixChannelRefusedException(data);
  }
}
