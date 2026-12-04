import { HOST, HTTP_PROTOCOL } from "../Config";
import API from "./API/API";
import { setOpenLiveConnection } from "./LiveConnection";
import { getRealtimeConnectionOptions } from "./RealtimeConnectionOptions";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import URL from "../../Types/API/URL";
import DatabaseType from "../../Types/BaseDatabase/DatabaseType";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import RealtimeUtil from "../../Utils/Realtime";
import SocketIO, { Socket } from "socket.io-client";
import ModelEventType from "../../Types/Realtime/ModelEventType";
import ListenToModelEventJSON from "../../Types/Realtime/ListenToModelEventJSON";
import EventName from "../../Types/Realtime/EventName";
import ListenToModelEventOutcome, {
  ListenToModelEventAnswer,
} from "../../Types/Realtime/ListenToModelEventOutcome";
import {
  parsePostmortemDocumentEvent,
  PostmortemDocumentEvent,
  PostmortemDocumentJoinAnswer,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateAnswer,
} from "../../Types/Realtime/PostmortemDocumentMessages";

/*
 * What a page holding a postmortem's document is told on its channel
 * (Realtime.openPostmortemDocument, #12071).
 */
export interface PostmortemDocumentChannelHandlers {
  // The page's Yjs state vector of the document, as base64: asked at every join.
  getStateVector: () => string;
  // A join answered: joined, with what the page is missing, or refused.
  onJoined: (answer: PostmortemDocumentJoinAnswer) => void;
  // Someone else's edit or cursor.
  onEvent: (event: PostmortemDocumentEvent) => void;
  // The connection dropped: the channel joins again once it is back.
  onDisconnected: () => void;
}

// A page's way to a postmortem's document, over the realtime connection.
export interface PostmortemDocumentChannel {
  // An edit, as a Yjs update in base64; answered once the server kept it.
  sendUpdate: (update: string) => Promise<PostmortemDocumentUpdateAnswer>;
  // Who is here and where their cursor is, as an awareness update in base64.
  sendAwareness: (update: string) => void;
  // Joins again, with the page's state vector as it is now.
  rejoin: () => void;
  close: () => void;
}

const isJoinAnswer: (
  value: unknown,
) => value is PostmortemDocumentJoinAnswer = (
  value: unknown,
): value is PostmortemDocumentJoinAnswer => {
  if (!value || typeof value !== "object") {
    return false;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  if (record["isJoined"] === true) {
    return (
      typeof record["canEdit"] === "boolean" &&
      typeof record["update"] === "string" &&
      typeof record["stateVector"] === "string"
    );
  }

  return (
    record["isJoined"] === false &&
    Object.values(PostmortemDocumentRefusal).includes(
      record["refusal"] as PostmortemDocumentRefusal,
    )
  );
};

const isUpdateAnswer: (
  value: unknown,
) => value is PostmortemDocumentUpdateAnswer = (
  value: unknown,
): value is PostmortemDocumentUpdateAnswer => {
  if (!value || typeof value !== "object") {
    return false;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  return (
    record["isSaved"] === true ||
    (record["isSaved"] === false &&
      Object.values(PostmortemDocumentRefusal).includes(
        record["refusal"] as PostmortemDocumentRefusal,
      ))
  );
};

export interface ListenToModelEvent<
  Model extends AnalyticsBaseModel | BaseModel,
> {
  modelType: { new (): Model };
  eventType: ModelEventType;
  tenantId: ObjectID;
  /*
   * One record: the page hears every change of that record (created,
   * changed or deleted) in its own room, and nothing of the model's other
   * records - for a page that shows one, such as a task's conversation.
   * Absent: every record of the model in the project, for `eventType`.
   */
  modelId?: ObjectID | undefined;
}

// What a project's usage room is asked with (EventName.ListenToProjectUsage).
interface ListenToProjectUsageJSON {
  tenantId: string;
}

/*
 * One subscription a caller holds: what the server has to be asked for (again
 * after every reconnect) - the join's event and its request - the event that
 * asks the server to leave the room with the same request once nobody holds
 * it, and the handler listening on its room.
 */
interface RealtimeSubscription {
  joinEvent: EventName;
  leaveEvent: EventName;
  request: ListenToModelEventJSON | ListenToProjectUsageJSON;
  roomId: string;
  handler: (data: JSONObject) => void;
}

// A join sent and not answered yet: the project of its room, lower-cased.
interface PendingJoin {
  project: string;
}

export default abstract class Realtime {
  /*
   * The least time between two refresh-and-reconnects. A reconnect with a
   * freshly refreshed session that the server still refuses (a cookie that
   * does not reach the socket, say) must not turn into a reconnect loop; the
   * next refusal after this long tries again. Far shorter than the 15-minute
   * access token, so a session that genuinely expires again is still renewed.
   */
  public static readonly AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS: number =
    60 * 1000;

  /*
   * The longest wait before trying again after refreshes that did not
   * happen (offline, the identity service restarting). The wait starts at
   * the cool-down and doubles with each attempt that fails, up to this.
   */
  public static readonly MAX_AUTHENTICATION_RETRY_DELAY_IN_MS: number =
    15 * 60 * 1000;

  /*
   * How long a room nothing on the page listens to any more is kept before
   * the server is asked to leave it (#12410). A page that goes and comes
   * back within it - a route change between pages of the same lists, a
   * component mounted twice, a list that subscribes again with new
   * options - listens again in the room the socket is still in. Without
   * the leave, the socket stayed in every room it ever joined until the
   * connection was replaced (the session's renewal, every 15 minutes), and
   * each of those rooms' events cost the server a decision of who may read
   * the record, for this socket's person too.
   */
  public static readonly ROOM_LEAVE_DELAY_IN_MS: number = 10 * 1000;

  private static socket: Socket;

  /*
   * Every subscription still wanted, by identity: two callers asking for the
   * same room are two entries, and each one's stop function removes only its
   * own. The server forgets a socket's rooms when the connection drops, so
   * this is what gets re-sent on every (re)connect.
   */
  private static subscriptions: Set<RealtimeSubscription> = new Set();

  /*
   * The rooms no subscription holds any more, each with its leave waiting
   * for ROOM_LEAVE_DELAY_IN_MS: a subscription to the room meanwhile keeps
   * it, and a new connection, which is in no room, has none to leave.
   */
  private static pendingLeaves: Map<string, ReturnType<typeof setTimeout>> =
    new Map();

  /*
   * How long a join waits for the server's answer (#12589). A server that
   * gives none (an older release, during a rolling deploy) leaves the room
   * unknown when this runs out, and the next listener asks for it again, as
   * every listener did before.
   */
  public static readonly JOIN_ANSWER_TIMEOUT_IN_MS: number = 10 * 1000;

  /*
   * The rooms the server answered this connection's join of with Joined,
   * each with its project, lower-cased as room names write it (#12589). A
   * listener to one of them asks the server for nothing: the socket is in
   * it. Forgotten when the room is left, when the server says the socket
   * left the project's rooms, and with the connection.
   */
  private static joinedRooms: Map<string, string> = new Map();

  /*
   * The rooms whose join waits for the server's answer, each with that join.
   * A listener meanwhile waits for that answer rather than asking again. An
   * answer to a join that is no longer the room's (the room left, the
   * connection replaced) says nothing about the room now.
   */
  private static pendingJoins: Map<string, PendingJoin> = new Map();

  private static isRecoveringAuthentication: boolean = false;

  private static lastAuthenticationRecoveryAt: number | null = null;

  // A recovery waiting for the cool-down, or a retry's wait, to run out.
  private static pendingAuthenticationRecovery: ReturnType<
    typeof setTimeout
  > | null = null;

  // When the waiting recovery starts, as Date.now() counts.
  private static pendingAuthenticationRecoveryAt: number | null = null;

  // Recoveries in a row whose refresh did not happen.
  private static failedAuthenticationRecoveries: number = 0;

  // Who hears that a project's live updates need an SSO sign-in.
  private static ssoAuthorizationRequiredListeners: Set<
    (tenantId: ObjectID) => void
  > = new Set();

  /*
   * Whether the app has opened its live connection. A list that keeps itself
   * current (ModelTable/UseLiveRows) joins the connection the app keeps
   * open - the Dashboard opens it as it starts - and never opens one of its
   * own: drawn where there is none (a preview, an offline page), it stays as
   * it was loaded.
   */
  public static isStarted(): boolean {
    return Boolean(this.socket);
  }

  public static init(): void {
    // Straight over a WebSocket, long-polling only where one cannot open (#12173).
    const socket: Socket = SocketIO(
      new URL(HTTP_PROTOCOL, HOST).toString(),
      getRealtimeConnectionOptions(),
    );

    // Initial connect and every reconnect: the new connection is in no rooms.
    socket.on("connect", (): void => {
      this.forgetPendingLeaves();
      this.forgetJoins();
      this.resubscribeAll();
    });

    socket.on(
      EventName.AuthenticationRequired,
      (payload: JSONObject | undefined): void => {
        // The session ended ({}): the socket has left every room.
        if (!payload || typeof payload !== "object" || !payload["tenantId"]) {
          this.forgetJoins();
        }

        this.onAuthenticationRequired(payload);
      },
    );

    // Who may open a project changed, and the socket left its rooms.
    socket.on(
      EventName.ProjectRoomsLeft,
      (left: JSONObject | undefined): void => {
        this.forgetJoinsOfProject(left);
      },
    );

    /*
     * The socket's access token expires in a minute, and its live updates
     * with it: renew first, so they carry on without a break.
     */
    socket.on(EventName.SessionExpiring, (): void => {
      this.requestAuthenticationRecovery({ mayLetGo: false, isUrgent: true });
    });

    socket.on(
      EventName.SsoAuthorizationRequired,
      (refused: JSONObject | undefined): void => {
        // A refused join, or the project's rooms left: none of them is joined.
        this.forgetJoinsOfProject(refused);
        this.onSsoAuthorizationRequired(refused);
      },
    );

    this.socket = socket;

    // For a part that only joins an open connection (LiveConnection).
    setOpenLiveConnection(this);
  }

  /*
   * Hears that the server refused a subscription because its project
   * requires an SSO sign-in this session does not have - the answer an API
   * request of the same session gets. The listener is given the project,
   * and decides what the person sees (the Dashboard sends them to sign in
   * with SSO, as it does when an API request is refused that way). Returns
   * the function that stops listening.
   */
  public static listenForSsoAuthorizationRequired(
    listener: (tenantId: ObjectID) => void,
  ): () => void {
    this.ssoAuthorizationRequiredListeners.add(listener);

    return (): void => {
      this.ssoAuthorizationRequiredListeners.delete(listener);
    };
  }

  public static listenToModelEvent<Model extends BaseModel>(
    listenToModelEvent: ListenToModelEvent<Model>,
    onEvent: (modelId: ObjectID) => void,
  ): () => void {
    // conver this to json and send it to the server.

    if (!this.socket) {
      this.init();
    }

    if (!listenToModelEvent.tenantId) {
      return (): void => {
        // Do nothing.
      };
    }

    const listenToModelEventJSON: ListenToModelEventJSON =
      this.getListenRequest(listenToModelEvent, DatabaseType.Database);

    const roomId: string = this.getRoomIdOf(listenToModelEvent);

    return this.subscribe(
      EventName.ListenToModalEvent,
      EventName.StopListenToModelEvent,
      listenToModelEventJSON,
      roomId,
      (data: JSONObject): void => {
        const id: ObjectID = ObjectID.fromString(
          data["modelId"]?.toString() as string,
        );
        onEvent(id);
      },
    );
  }

  /*
   * Hears that what a project uses changed (#8626): a product's first
   * record, its last one deleted, a telemetry product's first data - made
   * by anyone, anywhere (the server's ProjectUsageCache). The event says
   * nothing more: the listener asks for the project's products again
   * (the Dashboard's ProjectProductsStore). Kept across reconnects, as
   * every subscription is. Returns the function that stops listening.
   */
  public static listenToProjectUsage(
    tenantId: ObjectID,
    onChange: () => void,
  ): () => void {
    if (!this.socket) {
      this.init();
    }

    if (!tenantId) {
      return (): void => {
        // Do nothing.
      };
    }

    return this.subscribe(
      EventName.ListenToProjectUsage,
      EventName.StopListenToProjectUsage,
      { tenantId: tenantId.toString() },
      RealtimeUtil.getProjectUsageRoomId(tenantId),
      (): void => {
        onChange();
      },
    );
  }

  public static listenToAnalyticsModelEvent<Model extends AnalyticsBaseModel>(
    listenToModelEvent: ListenToModelEvent<Model>,
    onEvent: (model: Model) => void,
  ): () => void {
    if (!this.socket) {
      this.init();
    }

    const listenToModelEventJSON: ListenToModelEventJSON =
      this.getListenRequest(listenToModelEvent, DatabaseType.AnalyticsDatabase);

    const roomId: string = this.getRoomIdOf(listenToModelEvent);

    return this.subscribe(
      EventName.ListenToModalEvent,
      EventName.StopListenToModelEvent,
      listenToModelEventJSON,
      roomId,
      (model: JSONObject): void => {
        onEvent(
          AnalyticsBaseModel.fromJSON(
            model,
            listenToModelEvent.modelType,
          ) as Model,
        );
      },
    );
  }

  /*
   * What the server is asked to join: the model's room for the kind of
   * change - or, for one record, that record's own room (modelId).
   */
  private static getListenRequest<Model extends AnalyticsBaseModel | BaseModel>(
    listenToModelEvent: ListenToModelEvent<Model>,
    modelType: DatabaseType,
  ): ListenToModelEventJSON {
    return {
      eventType: listenToModelEvent.eventType,
      modelType: modelType,
      modelName: this.getModelNameOf(listenToModelEvent),
      tenantId: listenToModelEvent.tenantId.toString(),
      ...(listenToModelEvent.modelId
        ? { modelId: listenToModelEvent.modelId.toString() }
        : {}),
    };
  }

  /*
   * The room the server sends the subscription's events to, named as the
   * server names it (RealtimeUtil): a record's own room hears every change
   * of the record, whatever kind was asked for.
   */
  private static getRoomIdOf<Model extends AnalyticsBaseModel | BaseModel>(
    listenToModelEvent: ListenToModelEvent<Model>,
  ): string {
    if (listenToModelEvent.modelId) {
      return RealtimeUtil.getRecordRoomId(
        listenToModelEvent.tenantId,
        this.getModelNameOf(listenToModelEvent),
        listenToModelEvent.modelId,
      );
    }

    return RealtimeUtil.getRoomId(
      listenToModelEvent.tenantId,
      this.getModelNameOf(listenToModelEvent),
      listenToModelEvent.eventType,
    );
  }

  /*
   * The name the server knows a model by: its table's. The server names a
   * model's rooms by it (RealtimeUtil) and finds the model by it
   * (getModelTypeByName). A class's own name is what the bundler left of
   * it, and it is not the table's for Log (LogItemV3), APIKeyPermission
   * (ApiKeyPermission) and 22 more (#12419).
   */
  private static getModelNameOf<Model extends AnalyticsBaseModel | BaseModel>(
    listenToModelEvent: ListenToModelEvent<Model>,
  ): string {
    return new listenToModelEvent.modelType().tableName || "";
  }

  // How long a join or an edit waits for the server's answer.
  public static readonly POSTMORTEM_DOCUMENT_ANSWER_TIMEOUT_IN_MS: number =
    15 * 1000;

  /*
   * Opens an incident's postmortem document to write it together (#12071):
   * joins its room - again after every reconnect, with the page's state
   * vector as it is then, so the server sends what the page missed and the
   * page sends what the server missed - and hears the others' edits and
   * cursors there. A join refused for an expired session refreshes it and
   * reconnects, as a model event's refused join does; one refused for SSO
   * tells the page's SSO listeners. Close it when the page is done.
   */
  public static openPostmortemDocument(data: {
    tenantId: ObjectID;
    incidentId: ObjectID;
    handlers: PostmortemDocumentChannelHandlers;
  }): PostmortemDocumentChannel {
    if (!this.socket) {
      this.init();
    }

    const socket: Socket = this.socket;
    const tenantId: string = data.tenantId.toString().toLowerCase();
    const incidentId: string = data.incidentId.toString().toLowerCase();
    const roomId: string = RealtimeUtil.getPostmortemDocumentRoomId(
      tenantId,
      incidentId,
    );
    let isClosed: boolean = false;

    const onRoomEvent: (payload: unknown) => void = (
      payload: unknown,
    ): void => {
      const event: PostmortemDocumentEvent | null =
        parsePostmortemDocumentEvent(payload);

      if (event && !isClosed) {
        data.handlers.onEvent(event);
      }
    };

    const join: () => void = (): void => {
      if (isClosed || !socket.connected) {
        return;
      }

      socket.timeout(this.POSTMORTEM_DOCUMENT_ANSWER_TIMEOUT_IN_MS).emit(
        EventName.JoinPostmortemDocument,
        {
          tenantId: tenantId,
          incidentId: incidentId,
          stateVector: data.handlers.getStateVector(),
        },
        (error: Error | null, answer: unknown): void => {
          if (isClosed) {
            return;
          }

          const reply: PostmortemDocumentJoinAnswer =
            !error && isJoinAnswer(answer)
              ? answer
              : { isJoined: false, refusal: PostmortemDocumentRefusal.Failed };

          if (!reply.isJoined) {
            if (
              reply.refusal === PostmortemDocumentRefusal.AuthenticationRequired
            ) {
              this.requestAuthenticationRecovery({
                mayLetGo: false,
                isUrgent: true,
              });
            }

            if (reply.refusal === PostmortemDocumentRefusal.SsoRequired) {
              this.onSsoAuthorizationRequired({ tenantId: tenantId });
            }
          }

          data.handlers.onJoined(reply);
        },
      );
    };

    const onConnect: () => void = (): void => {
      join();
    };

    const onDisconnect: () => void = (): void => {
      if (!isClosed) {
        data.handlers.onDisconnected();
      }
    };

    socket.on(roomId, onRoomEvent);
    socket.on("connect", onConnect);
    socket.on("disconnect", onDisconnect);

    join();

    return {
      sendUpdate: (update: string): Promise<PostmortemDocumentUpdateAnswer> => {
        return new Promise<PostmortemDocumentUpdateAnswer>(
          (resolve: (answer: PostmortemDocumentUpdateAnswer) => void): void => {
            if (isClosed || !socket.connected) {
              resolve({
                isSaved: false,
                refusal: PostmortemDocumentRefusal.Failed,
              });
              return;
            }

            socket
              .timeout(this.POSTMORTEM_DOCUMENT_ANSWER_TIMEOUT_IN_MS)
              .emit(
                EventName.PostmortemDocumentUpdate,
                { tenantId: tenantId, incidentId: incidentId, update: update },
                (error: Error | null, answer: unknown): void => {
                  resolve(
                    !error && isUpdateAnswer(answer)
                      ? answer
                      : {
                          isSaved: false,
                          refusal: PostmortemDocumentRefusal.Failed,
                        },
                  );
                },
              );
          },
        );
      },
      sendAwareness: (update: string): void => {
        if (!isClosed && socket.connected) {
          socket.emit(EventName.PostmortemDocumentAwareness, {
            tenantId: tenantId,
            incidentId: incidentId,
            update: update,
          });
        }
      },
      rejoin: (): void => {
        join();
      },
      close: (): void => {
        if (isClosed) {
          return;
        }

        isClosed = true;

        if (socket.connected) {
          socket.emit(EventName.LeavePostmortemDocument, {
            tenantId: tenantId,
            incidentId: incidentId,
          });
        }

        socket.off(roomId, onRoomEvent);
        socket.off("connect", onConnect);
        socket.off("disconnect", onDisconnect);
      },
    };
  }

  public static emit(eventName: string, data: JSONObject): void {
    if (!this.socket) {
      this.init();
    }

    this.socket.emit(eventName, data);
  }

  private static subscribe(
    joinEvent: EventName,
    leaveEvent: EventName,
    request: ListenToModelEventJSON | ListenToProjectUsageJSON,
    roomId: string,
    handler: (data: JSONObject) => void,
  ): () => void {
    const subscription: RealtimeSubscription = {
      joinEvent: joinEvent,
      leaveEvent: leaveEvent,
      request: request,
      roomId: roomId,
      handler: handler,
    };

    this.subscriptions.add(subscription);

    // Let go a moment ago, and not left yet: the room is kept.
    this.cancelLeave(roomId);

    this.socket.on(roomId, handler);

    /*
     * Not connected yet (or between a disconnect and a reconnect): the
     * 'connect' handler sends every registered subscription, this one
     * included. Emitting now as well would have socket.io buffer this one and
     * send it a second time on connect.
     */
    if (this.socket.connected) {
      this.join(subscription);
    }

    // Stop listening to the event.
    const stopListening: () => void = (): void => {
      // Stopped already: nothing more to let go.
      if (!this.subscriptions.delete(subscription)) {
        return;
      }

      /*
       * Only this subscription's handler. Removing every listener on the room
       * would also silence any other subscription to the same room.
       */
      this.socket.off(roomId, handler);

      // The room's last listener: the server is asked to leave it, a moment later.
      if (!this.isRoomHeld(roomId)) {
        this.leaveLater(subscription);
      }
    };

    return stopListening;
  }

  // Whether a subscription still listens in the room.
  private static isRoomHeld(roomId: string): boolean {
    for (const subscription of this.subscriptions) {
      if (subscription.roomId === roomId) {
        return true;
      }
    }

    return false;
  }

  /*
   * Asks the server to leave the room of the subscription stopped last, once
   * ROOM_LEAVE_DELAY_IN_MS has gone by with nothing listening there, with
   * the request it was joined with (the server names the room from it, as
   * the join did). Disconnected by then, there is nothing to leave: the
   * server let go of every room with the connection, and the next one joins
   * only the rooms still held.
   */
  private static leaveLater(subscription: RealtimeSubscription): void {
    const roomId: string = subscription.roomId;

    this.cancelLeave(roomId);

    this.pendingLeaves.set(
      roomId,
      setTimeout((): void => {
        this.pendingLeaves.delete(roomId);

        if (!this.socket.connected || this.isRoomHeld(roomId)) {
          return;
        }

        // Left: the next listener there asks to join it again.
        this.forgetJoin(roomId);
        this.socket.emit(subscription.leaveEvent, subscription.request);
      }, this.ROOM_LEAVE_DELAY_IN_MS),
    );
  }

  /*
   * Asks the server to join the subscription's room, unless the socket is in
   * it (the server answered Joined) or a join of it waits for its answer
   * (#12589). Every part of a page that listens in a room asked for it once
   * each before, and each join cost the server a full decision of who may
   * hear the room, to change nothing.
   *
   * Asked again after any other answer: one refused, or one the server
   * could not decide (its permission cache down, say), is asked again by the
   * next listener, as it always was. The same goes when no answer comes in
   * JOIN_ANSWER_TIMEOUT_IN_MS (a server that answers no join).
   */
  private static join(subscription: RealtimeSubscription): void {
    const roomId: string = subscription.roomId;

    if (this.joinedRooms.has(roomId) || this.pendingJoins.has(roomId)) {
      return;
    }

    // This join, by identity: the room's for as long as its answer means something.
    const pendingJoin: PendingJoin = {
      project: String(subscription.request.tenantId).toLowerCase(),
    };
    this.pendingJoins.set(roomId, pendingJoin);

    this.socket
      .timeout(this.JOIN_ANSWER_TIMEOUT_IN_MS)
      .emit(
        subscription.joinEvent,
        subscription.request,
        (error: Error | null, answer?: ListenToModelEventAnswer): void => {
          // The room left, or the connection replaced, since it was asked.
          if (this.pendingJoins.get(roomId) !== pendingJoin) {
            return;
          }

          this.pendingJoins.delete(roomId);

          if (
            !error &&
            answer &&
            answer.outcome === ListenToModelEventOutcome.Joined
          ) {
            this.joinedRooms.set(roomId, pendingJoin.project);
          }
        },
      );
  }

  // The room's join, answered or waiting, is forgotten: the room is asked for again.
  private static forgetJoin(roomId: string): void {
    this.joinedRooms.delete(roomId);
    this.pendingJoins.delete(roomId);
  }

  // A new connection is in no room, and an ended session left them all.
  private static forgetJoins(): void {
    this.joinedRooms.clear();
    this.pendingJoins.clear();
  }

  // The socket is in no room of the project the payload names (tenantId).
  private static forgetJoinsOfProject(payload: JSONObject | undefined): void {
    const tenantId: unknown =
      payload && typeof payload === "object" ? payload["tenantId"] : undefined;

    if (typeof tenantId !== "string" || !tenantId) {
      return;
    }

    const project: string = tenantId.toLowerCase();

    for (const [roomId, roomProject] of Array.from(this.joinedRooms)) {
      if (roomProject === project) {
        this.joinedRooms.delete(roomId);
      }
    }

    // A join still waiting may have been decided before the change: its answer is not kept.
    for (const [roomId, pendingJoin] of Array.from(this.pendingJoins)) {
      if (pendingJoin.project === project) {
        this.pendingJoins.delete(roomId);
      }
    }
  }

  // The room's leave, if one is waiting, is not asked.
  private static cancelLeave(roomId: string): void {
    const pendingLeave: ReturnType<typeof setTimeout> | undefined =
      this.pendingLeaves.get(roomId);

    if (pendingLeave !== undefined) {
      clearTimeout(pendingLeave);
      this.pendingLeaves.delete(roomId);
    }
  }

  // A new connection is in no room: no leave waiting is asked.
  private static forgetPendingLeaves(): void {
    for (const pendingLeave of this.pendingLeaves.values()) {
      clearTimeout(pendingLeave);
    }

    this.pendingLeaves.clear();
  }

  // Every room a subscription holds, asked for once (join keeps each to one).
  private static resubscribeAll(): void {
    for (const subscription of this.subscriptions) {
      this.join(subscription);
    }
  }

  private static onSsoAuthorizationRequired(
    refused: JSONObject | undefined,
  ): void {
    const tenantId: unknown =
      refused && typeof refused === "object" ? refused["tenantId"] : undefined;

    if (typeof tenantId !== "string" || !tenantId) {
      return;
    }

    for (const listener of Array.from(this.ssoAuthorizationRequiredListeners)) {
      try {
        listener(new ObjectID(tenantId));
      } catch {
        // One listener failing does not keep the others from hearing it.
      }
    }
  }

  /*
   * The server refused a subscription because this socket's handshake carries
   * no access token, or an expired one - or the session the socket joined
   * with has ended (its access token expired, or it was signed out or
   * revoked), and the socket has left every room. The cookie is read once,
   * when the socket connects, so an HTTP request refreshing the session does
   * nothing for the socket: refresh (or reuse a refresh another request or
   * tab just did), then reconnect so the new handshake carries the new
   * cookie. The reconnect's 'connect' re-sends every subscription, including
   * the refused one. A session that cannot be refreshed (signed out,
   * revoked, blocked) sends the person to sign in instead.
   *
   * A burst of refusals (a page subscribing to several rooms at once) is one
   * recovery: the first starts it, the rest arrive while it is in flight or
   * inside the cool-down.
   *
   * A refusal carries the refused request; an ended session carries {}. A
   * refusal inside the cool-down is let go, so a server that keeps refusing
   * a freshly refreshed session is not answered with a reconnect loop. An
   * ended session is never let go: the server says it once, and a page
   * that let it go would have no live updates left. Inside the cool-down it
   * waits for the cool-down to run out instead.
   */
  private static onAuthenticationRequired(payload?: JSONObject): void {
    const isRefusal: boolean = Boolean(
      payload && typeof payload === "object" && payload["tenantId"],
    );

    this.requestAuthenticationRecovery(
      isRefusal
        ? { mayLetGo: true, isUrgent: false }
        : { mayLetGo: false, isUrgent: true },
    );
  }

  /*
   * Starts a refresh-and-reconnect, unless one is in flight (it covers this
   * too). Otherwise it waits: for the cool-down after the last attempt, or,
   * after refreshes that did not happen, for the longer wait between
   * retries. A refused subscription that may be let go is let go instead of
   * waiting. An urgent request - the session ended, or ends in a minute -
   * waits no longer than the cool-down, however many refreshes failed: it
   * brings a retry that waits longer forward, and never pushes one back.
   */
  private static requestAuthenticationRecovery(options: {
    mayLetGo: boolean;
    isUrgent: boolean;
  }): void {
    if (this.isRecoveringAuthentication) {
      return;
    }

    const waitMs: number = options.isUrgent
      ? this.getCooldownWaitMs()
      : this.getAuthenticationRecoveryWaitMs();

    if (this.pendingAuthenticationRecovery) {
      const startsAt: number = Date.now() + waitMs;

      if (
        this.pendingAuthenticationRecoveryAt !== null &&
        startsAt < this.pendingAuthenticationRecoveryAt
      ) {
        this.scheduleAuthenticationRecovery(waitMs);
      }

      return;
    }

    if (waitMs > 0) {
      if (options.mayLetGo) {
        return;
      }

      this.scheduleAuthenticationRecovery(waitMs);
      return;
    }

    this.startAuthenticationRecovery();
  }

  // The one waiting recovery: starts after `waitMs`, replacing any other.
  private static scheduleAuthenticationRecovery(waitMs: number): void {
    if (this.pendingAuthenticationRecovery) {
      clearTimeout(this.pendingAuthenticationRecovery);
    }

    this.pendingAuthenticationRecoveryAt = Date.now() + waitMs;

    this.pendingAuthenticationRecovery = setTimeout((): void => {
      this.pendingAuthenticationRecovery = null;
      this.pendingAuthenticationRecoveryAt = null;

      if (!this.isRecoveringAuthentication) {
        this.startAuthenticationRecovery();
      }
    }, waitMs);
  }

  private static startAuthenticationRecovery(): void {
    this.isRecoveringAuthentication = true;
    this.lastAuthenticationRecoveryAt = Date.now();

    this.recoverAuthentication().catch(() => {
      // recoverAuthentication settles every outcome itself.
    });
  }

  // How long until the cool-down after the last attempt runs out.
  private static getCooldownWaitMs(): number {
    if (this.lastAuthenticationRecoveryAt === null) {
      return 0;
    }

    return Math.max(
      0,
      this.lastAuthenticationRecoveryAt +
        this.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS -
        Date.now(),
    );
  }

  /*
   * How long until the next recovery may start: the cool-down after the
   * last one, and twice as long after each refresh in a row that did not
   * happen, up to MAX_AUTHENTICATION_RETRY_DELAY_IN_MS.
   */
  private static getAuthenticationRecoveryWaitMs(): number {
    if (this.lastAuthenticationRecoveryAt === null) {
      return 0;
    }

    const delayMs: number = Math.min(
      this.AUTHENTICATION_RECOVERY_COOLDOWN_IN_MS *
        Math.pow(2, Math.max(0, this.failedAuthenticationRecoveries - 1)),
      this.MAX_AUTHENTICATION_RETRY_DELAY_IN_MS,
    );

    return Math.max(
      0,
      this.lastAuthenticationRecoveryAt + delayMs - Date.now(),
    );
  }

  private static async recoverAuthentication(): Promise<void> {
    let reconnected: boolean = false;

    try {
      /*
       * Without a new cookie a reconnect would only be refused again. When
       * the refresh failed because the session is over, the refresh request
       * has already sent the user to the login page.
       */
      const refreshed: boolean = await API.refreshSession();

      if (refreshed) {
        this.socket.disconnect();
        this.socket.connect();
        reconnected = true;
      }
    } catch {
      // A refresh that could not complete (offline, say) did not happen.
    } finally {
      this.isRecoveringAuthentication = false;
      // The cool-down runs from the end of the attempt, however long it took.
      this.lastAuthenticationRecoveryAt = Date.now();
    }

    if (reconnected) {
      this.failedAuthenticationRecoveries = 0;
      return;
    }

    /*
     * The refresh did not happen (offline, the identity service restarting).
     * Nothing else would bring the live updates back: the server does not
     * repeat itself to a socket whose session has ended, and a page that
     * subscribes to nothing new sends it nothing to refuse. So the page tries
     * again once the wait runs out, waiting longer after each attempt that
     * fails.
     */
    this.failedAuthenticationRecoveries++;
    this.requestAuthenticationRecovery({ mayLetGo: false, isUrgent: false });
  }
}
