import type { AnyModelDescriptor } from "./Descriptor";

/*
 * OneUptime's live updates (Common's UI/Utils/Realtime.ts and
 * Server/Utils/Realtime.ts, ou-realtime in Rust): a Socket.IO connection at
 * /realtime/socket that joins rooms - a model's records of one kind of
 * change in a project, one record's every change, a project's usage - and
 * hears each change in its room as {"modelId": "..."}. The socket comes
 * from the factory given (socket.io-client's `io`, or a test's), so the SDK
 * carries no Socket.IO of its own.
 */

// The events of the realtime protocol, as Common's Types/Realtime/EventName names them.
export const RealtimeEventName: {
  readonly ListenToModelEvent: "ListenToModelEvent";
  readonly StopListenToModelEvent: "StopListenToModelEvent";
  readonly ListenToProjectUsage: "ListenToProjectUsage";
  readonly StopListenToProjectUsage: "StopListenToProjectUsage";
  readonly AuthenticationRequired: "AuthenticationRequired";
  readonly SessionExpiring: "SessionExpiring";
  readonly SsoAuthorizationRequired: "SsoAuthorizationRequired";
  readonly ProjectRoomsLeft: "ProjectRoomsLeft";
  readonly JoinPostmortemDocument: "JoinPostmortemDocument";
  readonly PostmortemDocumentUpdate: "PostmortemDocumentUpdate";
  readonly PostmortemDocumentAwareness: "PostmortemDocumentAwareness";
  readonly LeavePostmortemDocument: "LeavePostmortemDocument";
} = {
  ListenToModelEvent: "ListenToModelEvent",
  StopListenToModelEvent: "StopListenToModelEvent",
  ListenToProjectUsage: "ListenToProjectUsage",
  StopListenToProjectUsage: "StopListenToProjectUsage",
  AuthenticationRequired: "AuthenticationRequired",
  SessionExpiring: "SessionExpiring",
  SsoAuthorizationRequired: "SsoAuthorizationRequired",
  ProjectRoomsLeft: "ProjectRoomsLeft",
  JoinPostmortemDocument: "JoinPostmortemDocument",
  PostmortemDocumentUpdate: "PostmortemDocumentUpdate",
  PostmortemDocumentAwareness: "PostmortemDocumentAwareness",
  LeavePostmortemDocument: "LeavePostmortemDocument",
};

// What the server tells a connection about its session, unasked.
export type SessionEventName =
  | "AuthenticationRequired"
  | "SessionExpiring"
  | "SsoAuthorizationRequired"
  | "ProjectRoomsLeft";

// What it says: the project concerned (`tenantId`), or nothing for the whole session.
export interface SessionEvent {
  readonly tenantId?: string;
}

export type ModelEventType = "Create" | "Update" | "Delete";

// The server's answer to a join (Common's ListenToModelEventOutcome).
export type ListenOutcome =
  | "Joined"
  | "AuthenticationRequired"
  | "SsoRequired"
  | "NotAuthorized"
  | "InvalidRequest"
  | "Failed";

// A join's answer, or NoAnswer when none came in time (a server that answers no join).
export type JoinResult = ListenOutcome | "NoAnswer";

// One change in a room: the record changed.
export interface ModelEvent {
  readonly modelId: string;
}

export const REALTIME_SOCKET_PATH: string = "/realtime/socket";

// The longest a join waits for its answer, as the dashboard waits.
export const JOIN_ANSWER_TIMEOUT_IN_MS: number = 10 * 1000;

// What the socket is opened with: straight over a WebSocket, long-polling only where one cannot open.
export interface RealtimeConnectionOptions {
  readonly path: string;
  readonly transports: Array<"websocket" | "polling">;
  readonly tryAllTransports: boolean;
  readonly extraHeaders?: Readonly<Record<string, string>>;
}

// The part of a socket.io-client Socket the client uses.
export interface RealtimeSocket {
  readonly connected: boolean;
  on(event: string, listener: (...args: Array<any>) => void): unknown;
  off(event: string, listener: (...args: Array<any>) => void): unknown;
  emit(event: string, ...args: Array<any>): unknown;
  disconnect(): unknown;
}

// Opens a socket: `(url, options) => io(url, options)` with socket.io-client.
export type SocketFactory = (
  url: string,
  options: RealtimeConnectionOptions,
) => RealtimeSocket;

export interface RealtimeClientOptions {
  // OneUptime's address: https://oneuptime.com, or your own installation's.
  readonly url: string;
  readonly socketFactory: SocketFactory;
  /*
   * A session's access token, sent as `Authorization: Bearer` with the
   * socket's handshake (where the transport can send headers: Node). A
   * browser sends its session's cookie instead. Realtime takes a person's
   * session, not an API key.
   */
  readonly accessToken?: string;
  readonly joinAnswerTimeoutInMs?: number;
}

// What a model's events are asked for with: every record of a kind of change, or one record's every change.
export interface ModelEventRequest {
  readonly model: AnyModelDescriptor;
  readonly eventType: ModelEventType;
  readonly projectId: string;
  readonly modelId?: string;
}

// The host's timers - a browser's, Node's - read when used: ES itself has none.
interface Timers {
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

function timers(): Timers {
  return globalThis as unknown as Timers;
}

const TRAILING_SLASHES: RegExp = /\/+$/;

// A model's room for one kind of change in a project: `<project>-<table>-<kind>`.
export function getModelRoomId(
  projectId: string,
  tableName: string,
  eventType: ModelEventType,
): string {
  return `${projectId}-${tableName}-${eventType}`;
}

// One record's room, which hears its every change: named Create, whatever the change.
export function getRecordRoomId(
  projectId: string,
  tableName: string,
  modelId: string,
): string {
  return `${getModelRoomId(projectId, tableName, "Create")}-${modelId.toLowerCase()}`;
}

// A project's usage room: where the products a project uses changing is heard.
export function getProjectUsageRoomId(projectId: string): string {
  return `${projectId.toLowerCase()}-ProjectUsage`;
}

interface Subscription {
  readonly joinEvent: string;
  readonly leaveEvent: string;
  readonly request: Readonly<Record<string, string>>;
  readonly roomId: string;
  readonly handler: (payload: unknown) => void;
  readonly onJoin: ((result: JoinResult) => void) | undefined;
}

// A room's join, waiting for its answer or answered Joined, and the project it is in.
interface RoomJoin {
  isJoined: boolean;
  readonly project: string;
}

function tenantIdOf(payload: unknown): string | undefined {
  if (payload === null || typeof payload !== "object") {
    return undefined;
  }

  const tenantId: unknown = (payload as Record<string, unknown>)["tenantId"];

  return typeof tenantId === "string" && tenantId !== "" ? tenantId : undefined;
}

function outcomeOf(answer: unknown): ListenOutcome {
  const outcome: unknown =
    answer !== null && typeof answer === "object"
      ? (answer as Record<string, unknown>)["outcome"]
      : undefined;

  return typeof outcome === "string" ? (outcome as ListenOutcome) : "Failed";
}

export class RealtimeClient {
  private readonly options: RealtimeClientOptions;
  private socket: RealtimeSocket | null = null;

  /*
   * Every subscription held, by identity: two to the same room are two
   * entries, each stopped on its own. The server forgets a connection's
   * rooms when it drops, so these are joined again on every connect.
   */
  private readonly subscriptions: Set<Subscription> = new Set<Subscription>();

  // The rooms joined or being joined on this connection, each asked once.
  private readonly rooms: Map<string, RoomJoin> = new Map<string, RoomJoin>();

  private readonly sessionListeners: Map<
    SessionEventName,
    Set<(event: SessionEvent) => void>
  > = new Map<SessionEventName, Set<(event: SessionEvent) => void>>();

  public constructor(options: RealtimeClientOptions) {
    this.options = options;
  }

  /*
   * Hears the changes of a model's records in a project - those of one kind,
   * or every change of one record (modelId). `onJoin` hears the server's
   * answer to each join. Returns the function that stops listening.
   */
  public listenToModelEvent(
    request: ModelEventRequest,
    onEvent: (event: ModelEvent) => void,
    onJoin?: (result: JoinResult) => void,
  ): () => void {
    const tableName: string = request.model.tableName;

    return this.subscribe({
      joinEvent: RealtimeEventName.ListenToModelEvent,
      leaveEvent: RealtimeEventName.StopListenToModelEvent,
      request: {
        eventType: request.eventType,
        modelType: request.model.kind,
        modelName: tableName,
        tenantId: request.projectId,
        ...(request.modelId ? { modelId: request.modelId } : {}),
      },
      roomId: request.modelId
        ? getRecordRoomId(request.projectId, tableName, request.modelId)
        : getModelRoomId(request.projectId, tableName, request.eventType),
      handler: (payload: unknown): void => {
        const modelId: unknown =
          payload !== null && typeof payload === "object"
            ? (payload as Record<string, unknown>)["modelId"]
            : undefined;

        if (typeof modelId === "string") {
          onEvent({ modelId: modelId });
        }
      },
      onJoin: onJoin,
    });
  }

  /*
   * Hears that what a project uses changed (a product's first record, its
   * last deleted): ask for the project's products again. Returns the
   * function that stops listening.
   */
  public listenToProjectUsage(
    projectId: string,
    onChange: () => void,
    onJoin?: (result: JoinResult) => void,
  ): () => void {
    return this.subscribe({
      joinEvent: RealtimeEventName.ListenToProjectUsage,
      leaveEvent: RealtimeEventName.StopListenToProjectUsage,
      request: { tenantId: projectId },
      roomId: getProjectUsageRoomId(projectId),
      handler: (): void => {
        onChange();
      },
      onJoin: onJoin,
    });
  }

  /*
   * Hears what the server says of the session: that it needs signing in
   * again (AuthenticationRequired), expires in a minute (SessionExpiring),
   * needs an SSO sign-in for a project (SsoAuthorizationRequired), or left
   * a project's rooms (ProjectRoomsLeft). Returns the function that stops.
   */
  public onSessionEvent(
    event: SessionEventName,
    listener: (event: SessionEvent) => void,
  ): () => void {
    this.connect();

    const listeners: Set<(event: SessionEvent) => void> =
      this.sessionListeners.get(event) ||
      new Set<(event: SessionEvent) => void>();

    listeners.add(listener);
    this.sessionListeners.set(event, listeners);

    return (): void => {
      listeners.delete(listener);
    };
  }

  // Closes the connection and forgets every subscription.
  public close(): void {
    const socket: RealtimeSocket | null = this.socket;

    this.socket = null;
    this.subscriptions.clear();
    this.rooms.clear();
    this.sessionListeners.clear();
    socket?.disconnect();
  }

  // The connection, opened on first use.
  private connect(): RealtimeSocket {
    if (this.socket) {
      return this.socket;
    }

    const socket: RealtimeSocket = this.options.socketFactory(
      this.options.url.replace(TRAILING_SLASHES, ""),
      {
        path: REALTIME_SOCKET_PATH,
        transports: ["websocket", "polling"],
        tryAllTransports: true,
        ...(this.options.accessToken
          ? {
              extraHeaders: {
                Authorization: `Bearer ${this.options.accessToken}`,
              },
            }
          : {}),
      },
    );

    // The first connect and every reconnect: a new connection is in no room.
    socket.on("connect", (): void => {
      // A socket closed (close()) is no longer the client's.
      if (this.socket !== socket) {
        return;
      }

      this.rooms.clear();

      for (const subscription of this.subscriptions) {
        this.join(socket, subscription);
      }
    });

    for (const event of [
      RealtimeEventName.AuthenticationRequired,
      RealtimeEventName.SessionExpiring,
      RealtimeEventName.SsoAuthorizationRequired,
      RealtimeEventName.ProjectRoomsLeft,
    ]) {
      socket.on(event, (payload: unknown): void => {
        if (this.socket === socket) {
          this.onSession(event, payload);
        }
      });
    }

    this.socket = socket;

    return socket;
  }

  /*
   * What the server said of the session, and the rooms it means the socket
   * is no longer in: every room when the session ended (AuthenticationRequired
   * naming no project), a project's when the socket left its rooms or needs
   * an SSO sign-in for it. Those rooms are asked for again by their next
   * listener.
   */
  private onSession(event: SessionEventName, payload: unknown): void {
    const tenantId: string | undefined = tenantIdOf(payload);

    if (
      event === RealtimeEventName.AuthenticationRequired &&
      tenantId === undefined
    ) {
      this.rooms.clear();
    }

    if (
      (event === RealtimeEventName.ProjectRoomsLeft ||
        event === RealtimeEventName.SsoAuthorizationRequired) &&
      tenantId !== undefined
    ) {
      const project: string = tenantId.toLowerCase();

      for (const [roomId, join] of Array.from(this.rooms)) {
        if (join.project === project) {
          this.rooms.delete(roomId);
        }
      }
    }

    for (const listener of this.sessionListeners.get(event) || []) {
      listener(tenantId ? { tenantId: tenantId } : {});
    }
  }

  private subscribe(subscription: Subscription): () => void {
    const socket: RealtimeSocket = this.connect();

    this.subscriptions.add(subscription);
    socket.on(subscription.roomId, subscription.handler);

    // Not connected yet: the connect handler joins every subscription, this one too.
    if (socket.connected) {
      this.join(socket, subscription);
    }

    return (): void => {
      if (!this.subscriptions.delete(subscription)) {
        return;
      }

      socket.off(subscription.roomId, subscription.handler);

      const isRoomHeld: boolean = Array.from(this.subscriptions).some(
        (other: Subscription): boolean => {
          return other.roomId === subscription.roomId;
        },
      );

      // The room's last listener: the server is asked to leave it.
      if (!isRoomHeld && socket.connected) {
        this.rooms.delete(subscription.roomId);
        socket.emit(subscription.leaveEvent, subscription.request);
      }
    };
  }

  /*
   * Asks the server to join the subscription's room, unless the connection
   * is in it or waits for its answer. A join answered with anything but
   * Joined, or not answered in time, is asked again by the next listener.
   */
  private join(socket: RealtimeSocket, subscription: Subscription): void {
    const roomId: string = subscription.roomId;
    const existing: RoomJoin | undefined = this.rooms.get(roomId);

    if (existing) {
      if (existing.isJoined) {
        subscription.onJoin?.("Joined");
      }

      return;
    }

    const join: RoomJoin = {
      isJoined: false,
      project: String(subscription.request["tenantId"]).toLowerCase(),
    };

    this.rooms.set(roomId, join);

    let isAnswered: boolean = false;

    const answer: (result: JoinResult) => void = (result: JoinResult): void => {
      if (isAnswered) {
        return;
      }

      isAnswered = true;
      timers().clearTimeout(timeout);

      // The room was left, or the connection replaced, since it was asked.
      if (this.rooms.get(roomId) !== join) {
        return;
      }

      if (result === "Joined") {
        join.isJoined = true;
      } else {
        this.rooms.delete(roomId);
      }

      for (const held of this.subscriptions) {
        if (held.roomId === roomId) {
          held.onJoin?.(result);
        }
      }
    };

    const timeout: unknown = timers().setTimeout((): void => {
      answer("NoAnswer");
    }, this.options.joinAnswerTimeoutInMs ?? JOIN_ANSWER_TIMEOUT_IN_MS);

    socket.emit(
      subscription.joinEvent,
      subscription.request,
      (reply: unknown): void => {
        answer(outcomeOf(reply));
      },
    );
  }
}
