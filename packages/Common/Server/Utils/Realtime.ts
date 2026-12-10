import { ReceivesIngressTraffic } from "../EnvironmentConfig";
import Redis, { ClientType } from "../Infrastructure/Redis";
import IO, { Socket, SocketServer } from "../Infrastructure/SocketIO";
import { SOCKET_IO_CLUSTER_CHANNEL } from "../Infrastructure/SocketIOCluster";
import logger, { EXTERNAL_FAULT, LogAttributes } from "./Logger";
import AppMetrics from "./Telemetry/AppMetrics";
import TelemetryContext from "./Telemetry/TelemetryContext";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseType from "../../Types/BaseDatabase/DatabaseType";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import RealtimeUtil from "../../Utils/Realtime";
import Permission, {
  UserTenantAccessPermission,
  instanceOfUserTenantAccessPermission,
} from "../../Types/Permission";
import { getModelTypeByName } from "../../Models/DatabaseModels/Index";
import { getModelTypeByName as getAnalyticsModelTypeByname } from "../../Models/AnalyticsModels/Index";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../Types/HeldPermissions";
import ModelEventType from "../../Types/Realtime/ModelEventType";
import ListenToModelEventJSON from "../../Types/Realtime/ListenToModelEventJSON";
import EventName from "../../Types/Realtime/EventName";
import ListenToModelEventOutcome, {
  ListenToModelEventAnswer,
} from "../../Types/Realtime/ListenToModelEventOutcome";
import CaptureSpan from "./Telemetry/CaptureSpan";
import {
  NO_READER_ACCESS,
  RealtimeReadAccess,
  RealtimeReader,
  normalizeRealtimeId,
} from "./Realtime/RealtimeReadAccess";
import RealtimeReaders, {
  RealtimeReaderIdentity,
} from "./Realtime/RealtimeReaders";
import RealtimeAudience from "./Realtime/RealtimeAudience";
import RealtimeJoinAccess, {
  RealtimeJoinDecision,
  RealtimeJoinRefusal,
} from "./Realtime/RealtimeJoinAccess";
import RealtimeSessions, {
  RealtimeSocketSession,
  SESSION_OF_SOCKET_KEY,
} from "./Realtime/RealtimeSessions";
import RealtimeAccessChanges from "./Realtime/RealtimeAccessChanges";
import RealtimeMetrics, {
  BeforeWriteDecisionOutcome,
} from "./Realtime/RealtimeMetrics";
import EnterpriseEdition from "../Enterprise/EnterpriseEdition";
import { SessionLengths } from "../../Types/UserSession/SessionLength";
import {
  PostmortemDocumentAccess,
  PostmortemDocumentDelivery,
  PostmortemDocumentMembership,
  PostmortemDocumentOpening,
  PostmortemDocumentRealtimeHandler,
  PostmortemDocumentRefusedException,
} from "./Realtime/PostmortemDocumentRealtime";
import {
  parsePostmortemDocumentAwarenessRequest,
  parsePostmortemDocumentJoinRequest,
  parsePostmortemDocumentLeaveRequest,
  parsePostmortemDocumentUpdateRequest,
  PostmortemDocumentAwarenessRequest,
  PostmortemDocumentEvent,
  PostmortemDocumentEventKind,
  PostmortemDocumentJoinAnswer,
  PostmortemDocumentJoinRequest,
  PostmortemDocumentLeaveRequest,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateAnswer,
  PostmortemDocumentUpdateRequest,
} from "../../Types/Realtime/PostmortemDocumentMessages";
import {
  base64ToBytes,
  bytesToBase64,
} from "../../Utils/CollaborativeDocument/DocumentYjs";

/*
 * The table name a postmortem document's room is tracked under in the
 * cluster's active rooms (RealtimeUtil.getPostmortemDocumentRoomId names
 * it so), so a server with no page in such a room is not asked about it.
 */
const POSTMORTEM_DOCUMENT_ROOM_TABLE: string = "IncidentPostmortemDocument";

/*
 * The name each listener's answer to "may they read this incident" is kept
 * under with their reader, between a postmortem room's deliveries (#12169).
 */
export const POSTMORTEM_DOCUMENT_READ_REMEMBERED_AS: string =
  "postmortem-document-read";

// Calls a socket.io acknowledgement, when the page asked for one.
const answerWith: <T>(answer: unknown, reply: T) => T = <T>(
  answer: unknown,
  reply: T,
): T => {
  if (typeof answer === "function") {
    (answer as (reply: T) => void)(reply);
  }

  return reply;
};

// What became of one ListenToModelEvent (or ListenToProjectUsage) request.
export { ListenToModelEventOutcome };

/*
 * Answers a join with its outcome, when the page asked for an answer
 * (#12589). A page that knows it is in a room does not ask for it again for
 * each part of it that listens there, and asks again only when this was not
 * Joined.
 */
const answerJoin: (
  answer: unknown,
  outcome: ListenToModelEventOutcome,
) => void = (answer: unknown, outcome: ListenToModelEventOutcome): void => {
  try {
    answerWith<ListenToModelEventAnswer>(answer, { outcome: outcome });
  } catch (err) {
    /*
     * socket.io's acknowledgement throws nothing, a closed connection's
     * included. Were it to, the promise it is answered from would reject
     * with nobody to hear it, which ends the process.
     */
    logger.error(err);
  }
};

// One event waiting for delivery: its record, and the resource it belongs to.
interface PendingModelEvent {
  modelId: string;
  ownerId?: string | undefined;
}

/*
 * The events of one model, project and kind waiting for (or in) delivery,
 * in the order they happened. One delivery works out who hears about all
 * of them (RealtimeAudience).
 */
interface PendingModelEvents {
  tenantId: string;
  tableName: string;
  eventType: ModelEventType;
  access: RealtimeReadAccess;
  events: Array<PendingModelEvent>;
  draining: boolean;
}

// A listening socket, as a delivery sees it.
interface ListeningSocket {
  id: string;
  rooms: Set<string>;
  data: unknown;
}

// What a refused join sends back: the refused request, its project named.
type RefusedJoin = ListenToModelEventJSON | { tenantId: string };

/*
 * One socket another server holds, as it answers who listens to some rooms
 * (#8662): its id, the rooms asked about that it is in, and the session it
 * hears with - nothing of its handshake (cookies, tokens, headers).
 */
interface RemoteListener {
  id: string;
  rooms: Array<string>;
  session: RealtimeSocketSession;
}

/*
 * The server-side event one App server asks the others with: which of
 * their sockets listen to these rooms (Realtime.fetchListeningSockets).
 */
export const LISTENERS_REQUEST_EVENT: string = "oneuptime:realtime:listeners";

/*
 * Who hears that what a project uses changed (#8626): everyone who reads
 * in the project - a member, a server admin - as their reader is built
 * when it happens (RealtimeReaders: a former member, or a blocked person,
 * reads nothing there). The event carries no record and no value, only
 * "ask again": what each page then shows comes from its own request for
 * the project's products, which the API checks as always.
 */
const PROJECT_USAGE_LISTENERS: RealtimeReadAccess = {
  answersWithoutReading: true,
  readsEveryRecord: async (): Promise<boolean> => {
    return true;
  },
  getReadableIds: async (
    _reader: RealtimeReader,
    modelIds: Array<ObjectID>,
  ): Promise<Array<string>> => {
    return modelIds.map((modelId: ObjectID): string => {
      return modelId.toString();
    });
  },
};

export default abstract class Realtime {
  private static socketServer: SocketServer | null = null;

  /*
   * The postmortems written together (#12071): PostmortemCollaboration,
   * which hands itself over as it loads (setPostmortemDocuments). Until it
   * has, a page that opens a postmortem is answered that it failed, and
   * tries again.
   */
  private static postmortemDocuments: PostmortemDocumentRealtimeHandler | null =
    null;

  public static setPostmortemDocuments(
    handler: PostmortemDocumentRealtimeHandler,
  ): void {
    this.postmortemDocuments = handler;
  }

  /*
   * The most events one delivery works out at once, and the most a model,
   * project and kind keeps waiting behind a delivery in progress. Past that
   * the newest are dropped (and logged): a live update only tells an open
   * page to read again, and a page that missed some is brought up to date
   * by the next one.
   */
  public static readonly MAX_EVENTS_PER_DELIVERY: number = 100;
  public static readonly MAX_WAITING_EVENTS: number = 5000;

  /*
   * The longest a write waits for the decision of who could read its rows
   * before it (snapshotReadAccess): a delete, or an update that may change
   * who reads them. Past it the write goes ahead without that decision -
   * nobody hears about the deleted rows, and an update is heard by those
   * who can read the rows after it - so a write never waits long on live
   * updates. Without a queue for read slots the decision takes
   * milliseconds; this bounds it when the server is busy.
   */
  public static readonly BEFORE_WRITE_DECISION_TIMEOUT_IN_MS: number = 2000;

  /*
   * The longest a delivery works out who hears about its batch. A listener
   * whose read has not started by then does not hear about the batch: the
   * listeners were found when the delivery began, and an answer much later
   * would go to sockets that may have moved on.
   */
  public static readonly DELIVERY_DECISION_TIMEOUT_IN_MS: number = 10_000;

  private static pendingEvents: Map<string, PendingModelEvents> = new Map<
    string,
    PendingModelEvents
  >();

  // Deliveries in progress, for waitForPendingDeliveries.
  private static deliveries: Set<Promise<void>> = new Set<Promise<void>>();

  // Which access a pending batch was enqueued with: events merge per access.
  private static accessIds: WeakMap<RealtimeReadAccess, number> = new WeakMap<
    RealtimeReadAccess,
    number
  >();

  private static nextAccessId: number = 1;

  // How many sockets a change of sign-in rules asks again at once.
  public static readonly RECHECK_CONCURRENCY: number = 20;

  /*
   * The most rooms one server asks the others about at once: a batch's
   * model room and its records' own rooms (MAX_EVENTS_PER_DELIVERY).
   */
  public static readonly MAX_ROOMS_PER_LISTENERS_REQUEST: number = 500;

  /*
   * How long a delivery waits for the other servers to say who listens.
   * A server that has gone without a word is let go within the cluster's
   * heartbeat timeout; until then the others' answers are taken as they
   * came, and the delivery goes ahead with them.
   */
  public static readonly LISTENERS_WAIT_IN_MS: number = 5_000;

  /*
   * Active (tenantId, tableName) room presence tracked in Redis per ingress
   * pod so writers short-circuit cluster listener-discovery RPCs whenever 0
   * remote browsers are listening to that model in that project.
   */
  public static readonly ACTIVE_ROOM_PRESENCE_TTL_SECONDS: number = 120;
  private static readonly ACTIVE_ROOM_REFRESH_INTERVAL_MS: number = 45_000;
  private static activeRoomScopeCounts: Map<string, number> = new Map<
    string,
    number
  >();
  private static activeRoomWriteQueue: Map<string, Promise<void>> = new Map<
    string,
    Promise<void>
  >();
  private static activeRoomRefreshTimer: ReturnType<typeof setInterval> | null =
    null;
  private static fallbackPresencePodId: string = ObjectID.generate().toString();

  public static isInitialized(): boolean {
    logger.debug("Checking if socket server is initialized");
    const isInitialized: boolean = this.socketServer !== null;
    logger.debug(`Socket server is initialized: ${isInitialized}`);
    return isInitialized;
  }

  @CaptureSpan()
  public static async init(): Promise<SocketServer | null> {
    if (!this.socketServer) {
      logger.debug("Initializing socket server");
      this.socketServer = IO.getSocketServer();
      logger.debug("Realtime socket server initialized");

      /*
       * Access changes made on other servers - a sign-out, a block, a
       * permission taken away - reach the sockets of this one at once.
       * Non-ingress pods (Workers, TelemetryWriters) never hold browser sockets,
       * so skipping the subscription saves a Valkey subscriber connection per pod.
       */
      if (ReceivesIngressTraffic) {
        void RealtimeAccessChanges.listen();
      }

      /*
       * A project's sign-in rules changed (it now requires SSO, or another
       * provider), here or on another server: the sockets listening to its
       * live updates are asked again, as their joins were.
       */
      RealtimeAccessChanges.onSignInRulesChanged((projectId?: string): void => {
        Realtime.recheckProjectAccess(projectId).catch((err: unknown) => {
          logger.error(err);
        });
      });

      /*
       * A master admin blocked or unblocked a project, here or on another
       * server: the sockets listening to its live updates are asked again,
       * as their joins were. A member's leaves the project's rooms.
       */
      RealtimeAccessChanges.onProjectBlockChanged((projectId: string): void => {
        Realtime.recheckProjectAccess(projectId).catch((err: unknown) => {
          logger.error(err);
        });
      });

      /*
       * A master admin changed how long sign-ins last, here or on another
       * server: the sockets of this one hear only until their sessions end
       * under the new lengths (RealtimeSessions.applySessionLengths).
       */
      RealtimeAccessChanges.onSessionLengthsChanged((): void => {
        Realtime.applySessionLengths().catch((err: unknown) => {
          logger.error(err);
        });
      });

      /*
       * What a project uses changed, here or on another server
       * (ProjectUsageCache): the pages this one holds in the project hear
       * it, and ask for its products again.
       */
      RealtimeAccessChanges.onProjectUsageChanged((projectId: string): void => {
        Realtime.deliverProjectUsageChanged(projectId).catch((err: unknown) => {
          logger.error(err);
        });
      });

      /*
       * Another App server asks which of this one's sockets listen to some
       * rooms (#8662): a record was written there, and who may hear it is
       * decided there, for every server's listeners at once.
       */
      this.socketServer!.on(
        LISTENERS_REQUEST_EVENT,
        (request: unknown, answer: unknown): void => {
          Realtime.answerListenersRequest(request, answer).catch(
            (err: unknown) => {
              logger.error(err);
            },
          );
        },
      );

      this.attachActiveRoomPresenceTracking();

      if (typeof AppMetrics.registerRealtimeGauges === "function") {
        AppMetrics.registerRealtimeGauges(() => {
          let pendingEvents: number = 0;
          for (const pending of this.pendingEvents.values()) {
            pendingEvents += pending.events.length;
          }
          const engine: { clientsCount?: number } | undefined = (
            this.socketServer as unknown as {
              engine?: { clientsCount?: number } | undefined;
            }
          )?.engine;
          return {
            connections:
              typeof engine?.clientsCount === "number"
                ? engine.clientsCount
                : 0,
            rooms: this.activeRoomScopeCounts.size,
            pendingEvents,
          };
        });
      }

      this.socketServer!.on("connection", (socket: Socket) => {
        logger.debug("New socket connection established");

        /*
         * socket.io calls a listener and throws away what it returns. An async
         * listener that throws is therefore an unhandled rejection: nothing
         * goes back to the client, and the subscription it asked for simply
         * never happens. handleListenToModelEventRequest settles every outcome
         * itself; the catch is a backstop, not the error handling.
         *
         * A page that asks for an answer gets the outcome (#12589), the
         * backstop's included.
         */
        socket.on(
          EventName.ListenToModalEvent,
          (data: JSONObject, answer?: unknown): void => {
            Realtime.handleListenToModelEventRequest(socket, data).then(
              (outcome: ListenToModelEventOutcome): void => {
                answerJoin(answer, outcome);
              },
              (err: unknown): void => {
                logger.error(err);
                answerJoin(answer, ListenToModelEventOutcome.Failed);
              },
            );
          },
        );

        socket.on(
          EventName.ListenToProjectUsage,
          (data: JSONObject, answer?: unknown): void => {
            Realtime.handleListenToProjectUsageRequest(socket, data).then(
              (outcome: ListenToModelEventOutcome): void => {
                answerJoin(answer, outcome);
              },
              (err: unknown): void => {
                logger.error(err);
                answerJoin(answer, ListenToModelEventOutcome.Failed);
              },
            );
          },
        );

        /*
         * Nothing on the page listens to the room any more (#12410): the
         * socket leaves it, so the room's events no longer ask who may read
         * them for this socket's person. Left as each arrives, nothing
         * awaited first.
         */
        socket.on(
          EventName.StopListenToModelEvent,
          (data: JSONObject): void => {
            Realtime.handleStopListenToModelEventRequest(socket, data);
          },
        );

        socket.on(
          EventName.StopListenToProjectUsage,
          (data: JSONObject): void => {
            Realtime.handleStopListenToProjectUsageRequest(socket, data);
          },
        );

        // Writing an incident's postmortem together (#12071).
        socket.on(
          EventName.JoinPostmortemDocument,
          (data: unknown, answer: unknown): void => {
            Realtime.handleJoinPostmortemDocument(socket, data, answer).catch(
              (err: unknown) => {
                logger.error(err);
              },
            );
          },
        );

        socket.on(
          EventName.PostmortemDocumentUpdate,
          (data: unknown, answer: unknown): void => {
            Realtime.handlePostmortemDocumentUpdate(socket, data, answer).catch(
              (err: unknown) => {
                logger.error(err);
              },
            );
          },
        );

        socket.on(
          EventName.PostmortemDocumentAwareness,
          (data: unknown): void => {
            Realtime.handlePostmortemDocumentAwareness(socket, data).catch(
              (err: unknown) => {
                logger.error(err);
              },
            );
          },
        );

        socket.on(EventName.LeavePostmortemDocument, (data: unknown): void => {
          Realtime.handleLeavePostmortemDocument(socket, data).catch(
            (err: unknown) => {
              logger.error(err);
            },
          );
        });

        // A page that goes takes its cursors with it.
        socket.on("disconnecting", (): void => {
          Realtime.leaveEveryPostmortemDocument(socket);
        });
      });
    }

    return this.socketServer;
  }

  /*
   * One ListenToModelEvent from a client, start to finish. Never throws: a
   * malformed request, a missing or expired access token, a refused
   * subscription and a failing permission lookup each end here as an outcome,
   * so none of them can become an unhandled rejection in the socket listener.
   */
  @CaptureSpan()
  public static async handleListenToModelEventRequest(
    socket: Socket,
    data: JSONObject,
  ): Promise<ListenToModelEventOutcome> {
    logger.debug("Received ListenToModalEvent with data:");
    logger.debug(data);

    let request: ListenToModelEventJSON;

    try {
      request = Realtime.parseListenToModelEventRequest(data);
    } catch (err) {
      logger.error(err, EXTERNAL_FAULT);
      RealtimeMetrics.recordJoin(ListenToModelEventOutcome.InvalidRequest);
      return ListenToModelEventOutcome.InvalidRequest;
    }

    try {
      const outcome: ListenToModelEventOutcome =
        await Realtime.listenToModelEvent(socket, request);
      RealtimeMetrics.recordJoin(outcome);
      return outcome;
    } catch (err) {
      // A permission-cache (Redis) failure, say. The room is not joined.
      const failureLogAttributes: LogAttributes = {
        projectId: request.tenantId,
      };

      logger.error(err, failureLogAttributes);
      RealtimeMetrics.recordJoin(ListenToModelEventOutcome.Failed);
      return ListenToModelEventOutcome.Failed;
    }
  }

  /*
   * One ListenToProjectUsage from a client (#8626), start to finish: the
   * project's usage room, joined as a model's room is. Never throws, as
   * handleListenToModelEventRequest does not.
   */
  @CaptureSpan()
  public static async handleListenToProjectUsageRequest(
    socket: Socket,
    data: JSONObject,
  ): Promise<ListenToModelEventOutcome> {
    const tenantId: unknown =
      data && typeof data === "object" ? data["tenantId"] : undefined;

    if (typeof tenantId !== "string" || !ObjectID.isValidUUID(tenantId)) {
      logger.error(
        "ListenToProjectUsage tenantId is not an id",
        EXTERNAL_FAULT,
      );
      RealtimeMetrics.recordJoin(ListenToModelEventOutcome.InvalidRequest);
      return ListenToModelEventOutcome.InvalidRequest;
    }

    try {
      const outcome: ListenToModelEventOutcome =
        await Realtime.listenToProjectUsage(socket, tenantId);
      RealtimeMetrics.recordJoin(outcome);
      return outcome;
    } catch (err) {
      // A permission-cache (Redis) failure, say. The room is not joined.
      logger.error(err, { projectId: tenantId } as LogAttributes);
      RealtimeMetrics.recordJoin(ListenToModelEventOutcome.Failed);
      return ListenToModelEventOutcome.Failed;
    }
  }

  /*
   * One StopListenToModelEvent from a client (#12410): the socket leaves
   * the room its request names, as the join named it (getRoomIdOfRequest).
   * A leave grants nothing, so nothing is asked of the session: a socket
   * leaves only a room it is in, and only one a join of a model's events
   * makes - a kind of change the server knows, of the project the request
   * names - never its postmortems' or its project's usage room. Returns
   * whether the socket left a room. Synchronous, and never throws.
   */
  public static handleStopListenToModelEventRequest(
    socket: Socket,
    data: JSONObject,
  ): boolean {
    let request: ListenToModelEventJSON;

    try {
      // Logged as the join's is when it is not one.
      request = Realtime.parseListenToModelEventRequest(data);
    } catch {
      return false;
    }

    if (
      !Object.values(ModelEventType).includes(
        request.eventType as ModelEventType,
      )
    ) {
      logger.error("StopListenToModelEvent eventType is not a kind of change", {
        ...EXTERNAL_FAULT,
        projectId: request.tenantId,
      } as LogAttributes);
      return false;
    }

    return Realtime.stopListeningToModelEvent(socket, request);
  }

  /*
   * One StopListenToProjectUsage from a client (#12410): the socket leaves
   * its project's usage room. Synchronous, and never throws.
   */
  public static handleStopListenToProjectUsageRequest(
    socket: Socket,
    data: JSONObject,
  ): boolean {
    const tenantId: unknown =
      data && typeof data === "object" ? data["tenantId"] : undefined;

    if (typeof tenantId !== "string" || !ObjectID.isValidUUID(tenantId)) {
      logger.error(
        "StopListenToProjectUsage tenantId is not an id",
        EXTERNAL_FAULT,
      );
      return false;
    }

    return Realtime.leaveRoom(
      socket,
      RealtimeUtil.getProjectUsageRoomId(tenantId),
    );
  }

  private static parseListenToModelEventRequest(
    data: JSONObject,
  ): ListenToModelEventJSON {
    if (!data || typeof data !== "object") {
      logger.error("ListenToModelEvent data is not an object", EXTERNAL_FAULT);
      throw new BadDataException("ListenToModelEvent data is not an object");
    }

    const socketLogAttributes: LogAttributes = {
      ...EXTERNAL_FAULT,
      projectId: data["tenantId"]?.toString(),
    };

    if (typeof data["eventType"] !== "string") {
      logger.error("eventType is not a string", socketLogAttributes);
      throw new BadDataException("eventType is not a string");
    }
    if (typeof data["modelType"] !== "string") {
      logger.error("modelType is not a string", socketLogAttributes);
      throw new BadDataException("modelType is not a string");
    }
    if (typeof data["modelName"] !== "string") {
      logger.error("modelName is not a string", socketLogAttributes);
      throw new BadDataException("modelName is not a string");
    }
    if (typeof data["tenantId"] !== "string") {
      logger.error("tenantId is not a string", socketLogAttributes);
      throw new BadDataException("tenantId is not a string");
    }
    if (!ObjectID.isValidUUID(data["tenantId"])) {
      logger.error("tenantId is not an id", socketLogAttributes);
      throw new BadDataException("tenantId is not an id");
    }

    /*
     * One record, for a page that shows only it (a task's conversation):
     * its own room hears every change of that record, and of no other.
     * Optional; when sent it must be an id.
     */
    const modelId: unknown = data["modelId"];

    if (
      modelId !== undefined &&
      modelId !== null &&
      (typeof modelId !== "string" || !ObjectID.isValidUUID(modelId))
    ) {
      logger.error("modelId is not an id", socketLogAttributes);
      throw new BadDataException("modelId is not an id");
    }

    return {
      eventType: data["eventType"] as ModelEventType,
      modelType: data["modelType"] as DatabaseType,
      modelName: data["modelName"] as string,
      tenantId: data["tenantId"] as string,
      ...(typeof modelId === "string" ? { modelId: modelId } : {}),
    };
  }

  /*
   * The socket has no usable user session: tell the client, which refreshes
   * its session and reconnects so the new handshake carries the new cookie.
   * Dropping the request silently is what used to happen, and it left every
   * subscription made after the access token expired dead (no live counters
   * after switching project, no live logs) with nothing in the browser to
   * show why.
   */
  private static rejectForMissingAuthentication(
    socket: Socket,
    data: RefusedJoin,
    reason: string,
    listenLogAttributes: LogAttributes,
  ): ListenToModelEventOutcome {
    logger.debug(
      `${reason}, aborting joining room and asking the client to re-authenticate`,
      listenLogAttributes,
    );

    socket.emit(EventName.AuthenticationRequired, data);

    return ListenToModelEventOutcome.AuthenticationRequired;
  }

  /*
   * The project requires an SSO sign-in the socket's handshake does not
   * carry: tell the client which project, so it can send the person to
   * sign in with SSO there, as a refused API request does.
   */
  private static rejectForMissingSsoSignIn(
    socket: Socket,
    data: RefusedJoin,
    listenLogAttributes: LogAttributes,
  ): ListenToModelEventOutcome {
    logger.debug(
      "The project requires an SSO sign-in this socket does not carry, aborting joining room",
      listenLogAttributes,
    );

    socket.emit(EventName.SsoAuthorizationRequired, data);

    return ListenToModelEventOutcome.SsoRequired;
  }

  /*
   * One subscription, asked as an API request of the same session is asked
   * (RealtimeJoinAccess): the access token (verified, not a blocked
   * user's), the project's own access check with its Require SSO rule, and
   * then the model's read. An allowed join keeps the session on the socket
   * (RealtimeSessions), and the socket hears live updates while that
   * session lasts.
   */
  @CaptureSpan()
  public static async listenToModelEvent(
    socket: Socket,
    data: ListenToModelEventJSON,
  ): Promise<ListenToModelEventOutcome> {
    const listenLogAttributes: LogAttributes = {
      projectId: data.tenantId?.toString(),
    };

    logger.debug("Listening to model event with data:", listenLogAttributes);
    logger.debug(data, listenLogAttributes);

    if (!this.socketServer) {
      logger.debug(
        "Socket server not initialized, initializing now",
        listenLogAttributes,
      );
      await this.init();
    }

    // Its session has ended: the handshake is spent, so the client must reconnect.
    if (RealtimeSessions.hasEnded(socket)) {
      return this.rejectForMissingAuthentication(
        socket,
        data,
        "The session this socket joined with has ended",
        listenLogAttributes,
      );
    }

    const decision: RealtimeJoinDecision = await RealtimeJoinAccess.decide(
      socket,
      data.tenantId,
    );

    return await this.admitToRoom(socket, {
      decision: decision,
      refused: data,
      roomId: this.getRoomIdOfRequest(data),
      /*
       * The model's own read: a server admin's reads pass it; anyone else
       * needs read access to that kind of record in the project.
       */
      mayHear: (
        session: RealtimeSocketSession,
        tenantPermission: UserTenantAccessPermission | null,
      ): boolean => {
        return (
          session.isMasterAdmin ||
          Boolean(
            tenantPermission &&
              this.hasPermissionsByModelName(tenantPermission, data.modelName),
          )
        );
      },
      logAttributes: listenLogAttributes,
    });
  }

  /*
   * A project's usage room (#8626), asked as a model's room is
   * (RealtimeJoinAccess): an API request of the same session would be let
   * into the project - a member, or a server admin - with its Require SSO
   * rule, and the session lasts. No model's read is asked: what is heard
   * there is only that what the project uses changed, and every member's
   * products menu asks for the project's products.
   */
  @CaptureSpan()
  public static async listenToProjectUsage(
    socket: Socket,
    tenantId: string,
  ): Promise<ListenToModelEventOutcome> {
    const listenLogAttributes: LogAttributes = { projectId: tenantId };

    if (!this.socketServer) {
      await this.init();
    }

    // Its session has ended: the handshake is spent, so the client must reconnect.
    if (RealtimeSessions.hasEnded(socket)) {
      return this.rejectForMissingAuthentication(
        socket,
        { tenantId: tenantId },
        "The session this socket joined with has ended",
        listenLogAttributes,
      );
    }

    const decision: RealtimeJoinDecision = await RealtimeJoinAccess.decide(
      socket,
      tenantId,
    );

    return await this.admitToRoom(socket, {
      decision: decision,
      refused: { tenantId: tenantId },
      roomId: RealtimeUtil.getProjectUsageRoomId(tenantId),
      mayHear: (): boolean => {
        return true;
      },
      logAttributes: listenLogAttributes,
    });
  }

  /*
   * A join, once RealtimeJoinAccess has decided it: refused as it says
   * (AuthenticationRequired and SsoAuthorizationRequired tell the client,
   * with the refused request), then what the room itself asks (`mayHear`),
   * then the room joined with the session kept on the socket
   * (RealtimeSessions) - unless the session ended meanwhile. The socket
   * hears there while that session lasts.
   */
  private static async admitToRoom(
    socket: Socket,
    data: {
      decision: RealtimeJoinDecision;
      refused: RefusedJoin;
      roomId: string;
      mayHear: (
        session: RealtimeSocketSession,
        tenantPermission: UserTenantAccessPermission | null,
      ) => boolean;
      logAttributes: LogAttributes;
    },
  ): Promise<ListenToModelEventOutcome> {
    const decision: RealtimeJoinDecision = data.decision;
    const listenLogAttributes: LogAttributes = data.logAttributes;

    if (!decision.allowed) {
      if (decision.refusal === RealtimeJoinRefusal.AuthenticationRequired) {
        /*
         * The token is the one the browser sent with the handshake, and it
         * is not re-read for the life of the connection. Once it expires
         * every check refuses it, which is the normal state of a dashboard
         * tab left open past the access token's lifetime.
         */
        return this.rejectForMissingAuthentication(
          socket,
          data.refused,
          "The socket has no usable session",
          listenLogAttributes,
        );
      }

      if (decision.refusal === RealtimeJoinRefusal.SsoRequired) {
        return this.rejectForMissingSsoSignIn(
          socket,
          data.refused,
          listenLogAttributes,
        );
      }

      /*
       * Authenticated but not allowed. The room is not joined and, as
       * before, nothing is sent back: a fresh session would not change the
       * answer.
       */
      logger.debug(
        "User does not have access to this tenant, aborting joining room",
        listenLogAttributes,
      );
      return ListenToModelEventOutcome.NotAuthorized;
    }

    const session: RealtimeSocketSession = decision.session;

    if (!data.mayHear(session, decision.tenantPermission)) {
      logger.debug(
        "User does not have access to this model, aborting joining room",
        listenLogAttributes,
      );
      return ListenToModelEventOutcome.NotAuthorized;
    }

    /*
     * The session may have ended while the join was decided (signed out,
     * revoked, the person blocked), or before this token was issued.
     * Checked right before the session is kept, with nothing awaited in
     * between, so an end that arrives meanwhile is never missed.
     */
    if (
      RealtimeSessions.hasEnded(socket) ||
      RealtimeSessions.wasEnded({
        userId: session.userId,
        sessionId: session.sessionId,
        issuedAtMs: decision.issuedAtMs,
      })
    ) {
      return this.rejectForMissingAuthentication(
        socket,
        data.refused,
        "The session this socket joined with has ended",
        listenLogAttributes,
      );
    }

    /*
     * Joining the room is not hearing about every record in it: each event
     * goes only to the listeners who may read its record, asked as this
     * person when it happens (deliver), and only while their session lasts.
     */
    RealtimeSessions.begin(socket, session);

    logger.debug(`Joining room with ID: ${data.roomId}`, listenLogAttributes);

    await socket.join(data.roomId);
    await this.waitForActiveRoomPresence(data.roomId);

    // Ended while it joined: it leaves again, as every room of an ended session does.
    if (RealtimeSessions.hasEnded(socket)) {
      await socket.leave(data.roomId);
      return ListenToModelEventOutcome.AuthenticationRequired;
    }

    return ListenToModelEventOutcome.Joined;
  }

  /*
   * The socket stops listening to the room it joined with `data`
   * (#12410). Returns whether it was in it.
   */
  public static stopListeningToModelEvent(
    socket: Socket,
    data: ListenToModelEventJSON,
  ): boolean {
    return this.leaveRoom(socket, this.getRoomIdOfRequest(data));
  }

  /*
   * The room a ListenToModelEvent names: a record's own when the page asked
   * for one record, else the model's room for that kind of change. Its join
   * and its leave name it alike.
   */
  private static getRoomIdOfRequest(data: ListenToModelEventJSON): string {
    return data.modelId
      ? RealtimeUtil.getRecordRoomId(
          data.tenantId,
          data.modelName,
          data.modelId,
        )
      : RealtimeUtil.getRoomId(data.tenantId, data.modelName, data.eventType);
  }

  /*
   * The socket leaves a room it is in, at once: nothing is awaited before
   * the adapter lets it go, so a join that arrives after the leave - decided
   * after an await of its own - is never undone by it. Returns whether it
   * was in the room.
   */
  private static leaveRoom(socket: Socket, roomId: string): boolean {
    if (!socket.rooms || !socket.rooms.has(roomId)) {
      return false;
    }

    try {
      void Promise.resolve(socket.leave(roomId)).catch((err: unknown) => {
        logger.error(err);
      });
    } catch (err) {
      logger.error(err);
    }

    return true;
  }

  /*
   * Who may open a project changed: its sign-in rules now ask for more
   * (every project's, when projectId is absent: the instance-wide rule), or
   * a master admin blocked it. Each socket this server holds in the
   * project's rooms is asked again, as its join was (RealtimeJoinAccess),
   * with the rules as they are now. One the project no longer lets in
   * leaves the project's rooms and is told why, as a refused join is; the
   * rest carry on untouched. Without this, a page that joined before the
   * change would hear until its access token next expired. Sockets are
   * asked RECHECK_CONCURRENCY at a time.
   */
  @CaptureSpan()
  public static async recheckProjectAccess(projectId?: string): Promise<void> {
    if (!this.socketServer) {
      return;
    }

    const wantedProjectId: string | undefined = projectId
      ? normalizeRealtimeId(projectId)
      : undefined;

    // This server's own sockets: every server asks its own again.
    const sockets: Array<Socket> = (
      (await this.socketServer.local.fetchSockets()) as unknown as Array<Socket>
    ).filter((socket: Socket): boolean => {
      // A socket with no session has joined nothing, or has already ended.
      return RealtimeSessions.getSession(socket) !== null;
    });

    let next: number = 0;

    const askNext: () => Promise<void> = async (): Promise<void> => {
      while (next < sockets.length) {
        const socket: Socket = sockets[next++]!;

        await this.recheckSocket(socket, wantedProjectId);
      }
    };

    await Promise.all(
      Array.from(
        { length: Math.min(this.RECHECK_CONCURRENCY, sockets.length) },
        askNext,
      ),
    );
  }

  // One socket, in each project of `wantedProjectId` (or every one) it listens to.
  private static async recheckSocket(
    socket: Socket,
    wantedProjectId: string | undefined,
  ): Promise<void> {
    // The projects it listens to, as each of its rooms names them.
    const tenantIds: Map<string, string> = new Map<string, string>();

    for (const room of Array.from(socket.rooms || [])) {
      const tenantId: string | null = this.getTenantIdOfRoom(room);

      if (!tenantId) {
        continue;
      }

      const normalizedTenantId: string = normalizeRealtimeId(tenantId);

      if (wantedProjectId && normalizedTenantId !== wantedProjectId) {
        continue;
      }

      tenantIds.set(normalizedTenantId, tenantId);
    }

    for (const tenantId of tenantIds.values()) {
      await this.recheckSocketInProject(socket, tenantId);

      // Ended while it was asked: it holds no rooms to ask about any more.
      if (RealtimeSessions.hasEnded(socket)) {
        return;
      }
    }
  }

  /*
   * Holds this server's sockets to the session lengths as they are now. A
   * failed read leaves them as they are: each still ends when its access
   * token does, and its renewal is checked against the lengths.
   */
  public static async applySessionLengths(): Promise<number> {
    const lengths: SessionLengths | null =
      await EnterpriseEdition.getUserSessionLengths();

    return RealtimeSessions.applySessionLengths(lengths);
  }

  private static async recheckSocketInProject(
    socket: Socket,
    tenantId: string,
  ): Promise<void> {
    const recheckLogAttributes: LogAttributes = {
      projectId: tenantId,
    };

    let decision: RealtimeJoinDecision;

    try {
      decision = await RealtimeJoinAccess.decide(socket, tenantId);
    } catch (err) {
      /*
       * It could not be asked (a lookup failed, the cache or the database
       * briefly gone). It is left as it is: ending every session on a
       * passing failure would send every page to sign in again at once.
       * Its renewal, before its access token expires, joins again and is
       * asked from the start.
       */
      logger.error(err, recheckLogAttributes);
      return;
    }

    if (decision.allowed) {
      return;
    }

    if (decision.refusal === RealtimeJoinRefusal.AuthenticationRequired) {
      RealtimeSessions.end(socket);
      return;
    }

    logger.debug(
      "A socket may no longer hear the project (its sign-in rules, or a block), leaving its rooms",
      recheckLogAttributes,
    );

    for (const room of Array.from(socket.rooms || [])) {
      const roomTenantId: string | null = this.getTenantIdOfRoom(room);

      if (
        roomTenantId &&
        normalizeRealtimeId(roomTenantId) === normalizeRealtimeId(tenantId)
      ) {
        await socket.leave(room);
      }
    }

    /*
     * The page is told which project's rooms it is no longer in (#12589):
     * it asks for a room it knows it is in only once, and would otherwise
     * not ask for these again.
     */
    socket.emit(EventName.ProjectRoomsLeft, { tenantId: tenantId });

    if (decision.refusal === RealtimeJoinRefusal.SsoRequired) {
      socket.emit(EventName.SsoAuthorizationRequired, { tenantId: tenantId });
    }
  }

  /*
   * The project a room belongs to: every room is named after its project
   * first (RealtimeUtil.getRoomId), and a socket's room of its own id is no
   * project's.
   */
  private static getTenantIdOfRoom(room: string): string | null {
    const tenantId: string = room.slice(0, 36);

    if (
      room.length <= 37 ||
      room.charAt(36) !== "-" ||
      !ObjectID.isValidUUID(tenantId)
    ) {
      return null;
    }

    return tenantId;
  }

  /*
   * A record of the model was created, changed or deleted: tell the open
   * pages listening for it - only those of people who may read the record,
   * as `access` (the record's own read) decides. Project-wide readers hear
   * about every record, as they always have; anyone whose grants reach only
   * some records (labels, Owned, blocks with labels, private records, a
   * person's own AI conversations) hears about those records only.
   *
   * Returns as soon as the event is queued: who hears about it is worked
   * out after the write, with the other events of the same model, project
   * and kind that arrive meanwhile (deliver), so a write never waits for it.
   *
   * `ownerId` is the resource the record belongs to, when its writer names
   * it (telemetry rows, which are not looked up by id): it travels with the
   * event to `access` (RealtimeReadAccess.getReadableIds).
   */
  @CaptureSpan()
  public static async emitModelEvent(data: {
    tenantId: string | ObjectID;
    eventType: ModelEventType;
    modelId: ObjectID;
    modelType: { new (): BaseModel | AnalyticsBaseModel };
    access: RealtimeReadAccess;
    ownerId?: string | undefined;
  }): Promise<void> {
    const emitLogAttributes: LogAttributes = {
      projectId: data.tenantId?.toString(),
    };

    logger.debug("Emitting model event with data:", emitLogAttributes);
    logger.debug(`Tenant ID: ${data.tenantId}`, emitLogAttributes);
    logger.debug(`Event Type: ${data.eventType}`, emitLogAttributes);
    logger.debug(`Model ID: ${data.modelId}`, emitLogAttributes);

    if (!this.socketServer) {
      logger.debug(
        "Socket server not initialized, initializing now",
        emitLogAttributes,
      );
      await this.init();
    }

    const model: BaseModel | AnalyticsBaseModel = new data.modelType();

    if (!model.tableName) {
      logger.warn(
        "Model does not have a tableName, aborting emit",
        emitLogAttributes,
      );
      return;
    }

    this.enqueueModelEvent({
      tenantId: data.tenantId.toString(),
      tableName: model.tableName,
      eventType: data.eventType,
      modelId: data.modelId.toString(),
      ownerId: data.ownerId,
      access: data.access,
    });
  }

  /*
   * Who could read these records before a write, decided while the write
   * has not happened yet: a delete event is sent once the rows are gone,
   * when no read can find them any more, and an update can take a record
   * away from someone who could read it a moment ago. Returns an access
   * that answers from what was decided now - for the people listening now
   * for `eventType` (a delete by default) or in the records' own rooms;
   * anyone who starts listening later hears nothing on its account.
   *
   * `onlyFor` picks the listeners worth asking (see RealtimeAudience). The
   * whole decision - finding the listeners too - takes at most
   * BEFORE_WRITE_DECISION_TIMEOUT_IN_MS. Never throws: an answer that
   * cannot be worked out, or not in time, adds nobody (NO_READER_ACCESS).
   */
  @CaptureSpan()
  public static async snapshotReadAccess(data: {
    tenantId: string | ObjectID;
    modelType: { new (): BaseModel | AnalyticsBaseModel };
    modelIds: Array<ObjectID>;
    access: RealtimeReadAccess;
    eventType?: ModelEventType | undefined;
    onlyFor?: ((reader: RealtimeReader) => Promise<boolean>) | undefined;
  }): Promise<RealtimeReadAccess> {
    const tenantId: string = data.tenantId.toString();
    const tableName: string | null = new data.modelType().tableName;

    if (!this.socketServer || !tableName || data.modelIds.length === 0) {
      return NO_READER_ACCESS;
    }

    const startedAt: number = Date.now();
    const deadlineMs: number =
      startedAt + this.BEFORE_WRITE_DECISION_TIMEOUT_IN_MS;
    const eventType: ModelEventType = data.eventType || ModelEventType.Delete;
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;
    // How the decision ended, for what the write waited (RealtimeMetrics).
    let outcome: BeforeWriteDecisionOutcome = BeforeWriteDecisionOutcome.Failed;

    try {
      const readable: Map<string, Set<string>> | null = await Promise.race([
        this.decideReadableBeforeWrite({
          tenantId: tenantId,
          tableName: tableName,
          eventType: eventType,
          modelIds: data.modelIds.map((id: ObjectID): string => {
            return id.toString();
          }),
          access: data.access,
          onlyFor: data.onlyFor,
          deadlineMs: deadlineMs,
        }),
        new Promise<null>((resolve: (value: null) => void): void => {
          timer = setTimeout((): void => {
            resolve(null);
          }, this.BEFORE_WRITE_DECISION_TIMEOUT_IN_MS);
        }),
      ]);

      if (!readable) {
        outcome = BeforeWriteDecisionOutcome.TimedOut;
        logger.warn(
          `Realtime: who could read these ${tableName} records before the write could not be decided in time; the write goes ahead without it.`,
          { projectId: tenantId } as LogAttributes,
        );
        return NO_READER_ACCESS;
      }

      const anyoneReads: boolean = Array.from(readable.values()).some(
        (ids: Set<string>): boolean => {
          return ids.size > 0;
        },
      );

      if (!anyoneReads) {
        outcome = BeforeWriteDecisionOutcome.NobodyCouldRead;
        return NO_READER_ACCESS;
      }

      outcome = BeforeWriteDecisionOutcome.SomeoneCouldRead;

      return {
        answersWithoutReading: true,
        readsEveryRecord: async (): Promise<boolean> => {
          return false;
        },
        getReadableIds: async (
          reader: RealtimeReader,
          ids: Array<ObjectID>,
        ): Promise<Array<string>> => {
          const readableThen: Set<string> | undefined = readable.get(
            reader.key,
          );

          if (!readableThen) {
            return [];
          }

          return ids
            .map((id: ObjectID): string => {
              return normalizeRealtimeId(id);
            })
            .filter((id: string): boolean => {
              return readableThen.has(id);
            });
        },
      };
    } catch (err) {
      logger.error(err, { projectId: tenantId });
      return NO_READER_ACCESS;
    } finally {
      if (timer) {
        clearTimeout(timer);
      }

      // What the write waited for, before it was made.
      RealtimeMetrics.recordBeforeWriteDecision({
        tableName: tableName,
        eventType: eventType,
        outcome: outcome,
        durationInMs: Date.now() - startedAt,
      });
    }
  }

  // The listeners for these records now, and which of them each may read.
  private static async decideReadableBeforeWrite(data: {
    tenantId: string;
    tableName: string;
    eventType: ModelEventType;
    modelIds: Array<string>;
    access: RealtimeReadAccess;
    onlyFor?: ((reader: RealtimeReader) => Promise<boolean>) | undefined;
    deadlineMs: number;
  }): Promise<Map<string, Set<string>>> {
    const listening: Array<ListeningSocket> = await this.fetchListeningSockets(
      [
        RealtimeUtil.getRoomId(data.tenantId, data.tableName, data.eventType),
        ...data.modelIds.map((modelId: string): string => {
          return RealtimeUtil.getRecordRoomId(
            data.tenantId,
            data.tableName,
            modelId,
          );
        }),
      ],
      {
        // Leaves the decision itself time within the write's own wait.
        othersWaitMs: Math.max(0, (data.deadlineMs - Date.now()) / 2),
        tenantId: data.tenantId,
        tableName: data.tableName,
      },
    );

    if (listening.length === 0) {
      return new Map<string, Set<string>>();
    }

    return await RealtimeAudience.getReadableIds({
      tenantId: data.tenantId,
      access: data.access,
      readers: this.getReadersOfSockets(listening),
      modelIds: data.modelIds,
      onlyFor: data.onlyFor,
      deadlineMs: data.deadlineMs,
    });
  }

  /*
   * Resolves once every queued event has been delivered (or dropped). For
   * tests, and for a server that is shutting down.
   */
  public static async waitForPendingDeliveries(): Promise<void> {
    while (this.deliveries.size > 0) {
      await Promise.allSettled(Array.from(this.deliveries));
    }
  }

  private static enqueueModelEvent(event: {
    tenantId: string;
    tableName: string;
    eventType: ModelEventType;
    modelId: string;
    ownerId?: string | undefined;
    access: RealtimeReadAccess;
  }): void {
    let accessId: number | undefined = this.accessIds.get(event.access);

    if (accessId === undefined) {
      accessId = this.nextAccessId++;
      this.accessIds.set(event.access, accessId);
    }

    const key: string = [
      event.tenantId,
      event.tableName,
      event.eventType,
      accessId,
    ].join("|");

    let pending: PendingModelEvents | undefined = this.pendingEvents.get(key);

    if (!pending) {
      pending = {
        tenantId: event.tenantId,
        tableName: event.tableName,
        eventType: event.eventType,
        access: event.access,
        events: [],
        draining: false,
      };

      this.pendingEvents.set(key, pending);
    }

    if (pending.events.length >= this.MAX_WAITING_EVENTS) {
      logger.warn(
        `Realtime: too many ${event.tableName} events are waiting to be delivered; this one is dropped.`,
        { projectId: event.tenantId } as LogAttributes,
      );
      RealtimeMetrics.recordEvent({
        tableName: event.tableName,
        eventType: event.eventType,
        outcome: "dropped",
      });
      return;
    }

    pending.events.push({ modelId: event.modelId, ownerId: event.ownerId });
    RealtimeMetrics.recordEvent({
      tableName: event.tableName,
      eventType: event.eventType,
      outcome: "enqueued",
    });

    if (pending.draining) {
      // The delivery in progress takes it with the next batch.
      return;
    }

    pending.draining = true;

    const delivery: Promise<void> = TelemetryContext.runWithIsolatedContext(
      { projectId: pending.tenantId },
      () => {
        return this.drainModelEvents(key, pending);
      },
    ).finally((): void => {
      this.deliveries.delete(delivery);
    });

    this.deliveries.add(delivery);
  }

  private static async drainModelEvents(
    key: string,
    pending: PendingModelEvents,
  ): Promise<void> {
    try {
      // The events queued in the same turn as this one go with it.
      await Promise.resolve();

      while (pending.events.length > 0) {
        const events: Array<PendingModelEvent> = pending.events.splice(
          0,
          this.MAX_EVENTS_PER_DELIVERY,
        );

        try {
          await this.deliver({
            tenantId: pending.tenantId,
            tableName: pending.tableName,
            eventType: pending.eventType,
            access: pending.access,
            events: events,
          });
        } catch (err) {
          logger.error(err, { projectId: pending.tenantId } as LogAttributes);
        }
      }
    } finally {
      pending.draining = false;

      if (this.pendingEvents.get(key) === pending) {
        this.pendingEvents.delete(key);
      }
    }
  }

  /*
   * Sends a batch of events: each to the sockets listening for it - in the
   * model's room for the kind of event, or in the record's own room - whose
   * person may read its record (RealtimeAudience). Nothing is sent to a room
   * as such, so a socket nobody checked never receives an event.
   */
  private static async deliver(batch: {
    tenantId: string;
    tableName: string;
    eventType: ModelEventType;
    access: RealtimeReadAccess;
    events: Array<PendingModelEvent>;
  }): Promise<void> {
    if (!this.socketServer || batch.events.length === 0) {
      return;
    }

    const modelIds: Array<string> = batch.events.map(
      (event: PendingModelEvent): string => {
        return event.modelId;
      },
    );

    // The resource of each record, where its writer named one.
    const ownerIds: Map<string, string> = new Map<string, string>();

    for (const event of batch.events) {
      if (event.ownerId) {
        ownerIds.set(normalizeRealtimeId(event.modelId), event.ownerId);
      }
    }

    const roomId: string = RealtimeUtil.getRoomId(
      batch.tenantId,
      batch.tableName,
      batch.eventType,
    );

    const recordRoomIds: Map<string, string> = new Map<string, string>();

    for (const modelId of modelIds) {
      recordRoomIds.set(
        modelId,
        RealtimeUtil.getRecordRoomId(batch.tenantId, batch.tableName, modelId),
      );
    }

    const listening: Array<ListeningSocket> = await this.fetchListeningSockets(
      [roomId, ...Array.from(recordRoomIds.values())],
      {
        tenantId: batch.tenantId,
        tableName: batch.tableName,
      },
    );

    // The sockets of each person listening, by RealtimeReaders.getKey.
    const listeners: Map<
      string,
      { identity: RealtimeReaderIdentity; sockets: Array<ListeningSocket> }
    > = new Map<
      string,
      { identity: RealtimeReaderIdentity; sockets: Array<ListeningSocket> }
    >();

    for (const socket of listening) {
      const identity: RealtimeReaderIdentity | null =
        this.getReaderOfSocket(socket);

      // A socket that never said who it is hears nothing.
      if (!identity) {
        continue;
      }

      const key: string = RealtimeReaders.getKey(identity, batch.tenantId);
      const listener: {
        identity: RealtimeReaderIdentity;
        sockets: Array<ListeningSocket>;
      } = listeners.get(key) || { identity: identity, sockets: [] };

      listener.sockets.push(socket);
      listeners.set(key, listener);
    }

    if (listeners.size === 0) {
      return;
    }

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: batch.tenantId,
      access: batch.access,
      readers: Array.from(listeners.values()).map(
        (listener: {
          identity: RealtimeReaderIdentity;
          sockets: Array<ListeningSocket>;
        }): RealtimeReaderIdentity => {
          return listener.identity;
        },
      ),
      modelIds: modelIds,
      ownerIds: ownerIds,
      deadlineMs: Date.now() + this.DELIVERY_DECISION_TIMEOUT_IN_MS,
    });

    // Each event, as often as it happened, to exactly those sockets.
    let deliveredEvents: number = 0;
    for (const modelId of modelIds) {
      const recordRoomId: string = recordRoomIds.get(modelId)!;
      const normalizedId: string = normalizeRealtimeId(modelId);
      const inRoom: Array<string> = [];
      const inRecordRoom: Array<string> = [];

      for (const [key, listener] of listeners) {
        if (!readable.get(key)?.has(normalizedId)) {
          continue;
        }

        for (const socket of listener.sockets) {
          if (socket.rooms.has(roomId)) {
            inRoom.push(socket.id);
          }

          if (socket.rooms.has(recordRoomId)) {
            inRecordRoom.push(socket.id);
          }
        }
      }

      const payload: JSONObject = {
        modelId: modelId,
      };

      if (inRoom.length > 0 || inRecordRoom.length > 0) {
        deliveredEvents++;
      }

      this.sendToSockets(inRoom, roomId, payload);
      this.sendToSockets(inRecordRoom, recordRoomId, payload);
    }

    if (deliveredEvents > 0) {
      RealtimeMetrics.recordEvent({
        tableName: batch.tableName,
        eventType: batch.eventType,
        outcome: "delivered",
        count: deliveredEvents,
      });
    }
  }

  /*
   * What a project uses changed (#8626): the sockets this server holds in
   * the project's usage room hear it - those whose person still reads in
   * the project, worked out as a model event's listeners are
   * (RealtimeAudience, PROJECT_USAGE_LISTENERS), and only while their
   * session lasts. The event is the room's name, with nothing in it but
   * "ask again". Nothing is sent to a room that is empty here.
   */
  @CaptureSpan()
  public static async deliverProjectUsageChanged(
    projectId: string,
  ): Promise<void> {
    if (!this.socketServer || !ObjectID.isValidUUID(projectId)) {
      return;
    }

    const tenantId: string = normalizeRealtimeId(projectId);
    const roomId: string = RealtimeUtil.getProjectUsageRoomId(tenantId);
    /*
     * This server's own sockets: the change reached every server on the
     * channel (RealtimeAccessChanges), and each tells its own, once.
     */
    const listening: Array<ListeningSocket> = await this.fetchListeningSockets(
      [roomId],
      { isLocalOnly: true },
    );

    const listeners: Map<
      string,
      { identity: RealtimeReaderIdentity; sockets: Array<ListeningSocket> }
    > = new Map<
      string,
      { identity: RealtimeReaderIdentity; sockets: Array<ListeningSocket> }
    >();

    for (const socket of listening) {
      const identity: RealtimeReaderIdentity | null =
        this.getReaderOfSocket(socket);

      // A socket that never said who it is, or whose session ended, hears nothing.
      if (!identity) {
        continue;
      }

      const key: string = RealtimeReaders.getKey(identity, tenantId);
      const listener: {
        identity: RealtimeReaderIdentity;
        sockets: Array<ListeningSocket>;
      } = listeners.get(key) || { identity: identity, sockets: [] };

      listener.sockets.push(socket);
      listeners.set(key, listener);
    }

    if (listeners.size === 0) {
      return;
    }

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: tenantId,
      access: PROJECT_USAGE_LISTENERS,
      readers: Array.from(listeners.values()).map(
        (listener: {
          identity: RealtimeReaderIdentity;
          sockets: Array<ListeningSocket>;
        }): RealtimeReaderIdentity => {
          return listener.identity;
        },
      ),
      modelIds: [tenantId],
      deadlineMs: Date.now() + this.DELIVERY_DECISION_TIMEOUT_IN_MS,
    });

    const socketIds: Array<string> = [];

    for (const [key, listener] of listeners) {
      if (!readable.get(key)?.has(tenantId)) {
        continue;
      }

      for (const socket of listener.sockets) {
        socketIds.push(socket.id);
      }
    }

    this.sendToSockets(socketIds, roomId, {});
  }

  /*
   * A page opens an incident's postmortem to write it together (#12071):
   * asked as a model's room is (RealtimeJoinAccess), then as the incident's
   * own read (PostmortemCollaboration.decideAccess). An allowed page joins
   * the document's room with its session kept on the socket, and is told
   * what it is missing of the document and whether it may edit. Answered
   * once, by the acknowledgement; never throws.
   */
  @CaptureSpan()
  public static async handleJoinPostmortemDocument(
    socket: Socket,
    data: unknown,
    answer: unknown,
  ): Promise<PostmortemDocumentJoinAnswer> {
    const request: PostmortemDocumentJoinRequest | null =
      parsePostmortemDocumentJoinRequest(data);

    if (!request) {
      logger.debug("JoinPostmortemDocument is malformed", EXTERNAL_FAULT);
      return answerWith<PostmortemDocumentJoinAnswer>(answer, {
        isJoined: false,
        refusal: PostmortemDocumentRefusal.InvalidRequest,
      });
    }

    const refuse: (
      refusal: PostmortemDocumentRefusal,
    ) => PostmortemDocumentJoinAnswer = (
      refusal: PostmortemDocumentRefusal,
    ): PostmortemDocumentJoinAnswer => {
      return answerWith<PostmortemDocumentJoinAnswer>(answer, {
        isJoined: false,
        refusal: refusal,
      });
    };

    const logAttributes: LogAttributes = { projectId: request.tenantId };
    const documents: PostmortemDocumentRealtimeHandler | null =
      this.postmortemDocuments;

    if (!documents) {
      return refuse(PostmortemDocumentRefusal.Failed);
    }

    try {
      if (!this.socketServer) {
        await this.init();
      }

      if (RealtimeSessions.hasEnded(socket)) {
        return refuse(PostmortemDocumentRefusal.AuthenticationRequired);
      }

      const decision: RealtimeJoinDecision = await RealtimeJoinAccess.decide(
        socket,
        request.tenantId,
      );

      if (!decision.allowed) {
        if (decision.refusal === RealtimeJoinRefusal.AuthenticationRequired) {
          return refuse(PostmortemDocumentRefusal.AuthenticationRequired);
        }

        if (decision.refusal === RealtimeJoinRefusal.SsoRequired) {
          return refuse(PostmortemDocumentRefusal.SsoRequired);
        }

        return refuse(PostmortemDocumentRefusal.NotAuthorized);
      }

      const session: RealtimeSocketSession = decision.session;
      const identity: RealtimeReaderIdentity = {
        userId: session.userId,
        isMasterAdmin: session.isMasterAdmin,
      };

      const access: PostmortemDocumentAccess = await documents.decideAccess({
        identity: identity,
        tenantId: request.tenantId,
        incidentId: request.incidentId,
      });

      if (!access.canRead) {
        return refuse(PostmortemDocumentRefusal.NotAuthorized);
      }

      const roomId: string = RealtimeUtil.getPostmortemDocumentRoomId(
        request.tenantId,
        request.incidentId,
      );

      // Ended while the join was decided: as admitToRoom, never kept.
      if (
        RealtimeSessions.hasEnded(socket) ||
        RealtimeSessions.wasEnded({
          userId: session.userId,
          sessionId: session.sessionId,
          issuedAtMs: decision.issuedAtMs,
        })
      ) {
        return refuse(PostmortemDocumentRefusal.AuthenticationRequired);
      }

      /*
       * In the room - and known to the other App servers as listening
       * there - before the document is read (#12169): an edit kept after
       * the read reaches the page as it is delivered, and one kept before
       * is in what it reads. Read first, an edit kept in between reached
       * the page neither way, and the edits after it, which build on it,
       * did not show there until the page joined again. An edit that
       * reaches the page before this answer waits in its document for
       * what the answer brings.
       */
      const wasInRoom: boolean = Boolean(socket.rooms?.has(roomId));

      /*
       * A join that is not kept leaves the room as it found it - before it
       * is answered - and one whose session ended leaves it whatever it was
       * there for.
       */
      const leaveUnlessKept: () => Promise<void> = async (): Promise<void> => {
        if (!wasInRoom || RealtimeSessions.hasEnded(socket)) {
          await socket.leave(roomId);
        }
      };

      RealtimeSessions.begin(socket, session);
      await socket.join(roomId);

      let opening: PostmortemDocumentOpening | null = null;
      let membership: PostmortemDocumentMembership | null = null;

      try {
        await this.waitForActiveRoomPresence(roomId);

        if (!RealtimeSessions.hasEnded(socket)) {
          opening = await documents.openForPage({
            incidentId: request.incidentId,
            stateVector: base64ToBytes(request.stateVector),
          });
        }

        if (opening) {
          membership = {
            tenantId: request.tenantId,
            incidentId: request.incidentId,
            roomId: roomId,
            canEdit: access.canEdit,
            person: await documents.describePerson(session.userId),
            awarenessClients: new Map<number, number>(),
            known: opening.known,
          };
        }
      } catch (err) {
        await leaveUnlessKept();
        throw err;
      }

      // Ended as the page joined, or while the document was read: never kept.
      if (RealtimeSessions.hasEnded(socket)) {
        await leaveUnlessKept();
        return refuse(PostmortemDocumentRefusal.AuthenticationRequired);
      }

      if (!opening || !membership) {
        await leaveUnlessKept();
        return refuse(PostmortemDocumentRefusal.NotAuthorized);
      }

      documents.addMembership(socket, membership);

      // The pages already in the room hear what a note written elsewhere changed.
      if (opening.mergedUpdate) {
        documents.queueEvent({
          tenantId: request.tenantId,
          incidentId: request.incidentId,
          event: {
            kind: PostmortemDocumentEventKind.Update,
            update: opening.mergedUpdate,
            exceptSocketId: socket.id,
          },
        });
      }

      return answerWith<PostmortemDocumentJoinAnswer>(answer, {
        isJoined: true,
        canEdit: access.canEdit,
        update: bytesToBase64(opening.update),
        stateVector: bytesToBase64(opening.stateVector),
      });
    } catch (err) {
      logger.error(err, logAttributes);
      return refuse(PostmortemDocumentRefusal.Failed);
    }
  }

  /*
   * An edit from a page in a postmortem's room: kept and sent on to the
   * others, when the page joined to edit and its person still may - asked
   * again at most every 30 seconds (PostmortemCollaboration
   * .canEditPostmortem). Answered by the acknowledgement; never throws.
   */
  @CaptureSpan()
  public static async handlePostmortemDocumentUpdate(
    socket: Socket,
    data: unknown,
    answer: unknown,
  ): Promise<PostmortemDocumentUpdateAnswer> {
    const refuse: (
      refusal: PostmortemDocumentRefusal,
    ) => PostmortemDocumentUpdateAnswer = (
      refusal: PostmortemDocumentRefusal,
    ): PostmortemDocumentUpdateAnswer => {
      return answerWith<PostmortemDocumentUpdateAnswer>(answer, {
        isSaved: false,
        refusal: refusal,
      });
    };

    const request: PostmortemDocumentUpdateRequest | null =
      parsePostmortemDocumentUpdateRequest(data);

    if (!request) {
      return refuse(PostmortemDocumentRefusal.InvalidRequest);
    }

    const documents: PostmortemDocumentRealtimeHandler | null =
      this.postmortemDocuments;
    const membership: PostmortemDocumentMembership | null =
      this.getJoinedPostmortemDocument(socket, request);

    if (!documents || !membership) {
      return refuse(PostmortemDocumentRefusal.NotJoined);
    }

    const session: RealtimeSocketSession | null =
      RealtimeSessions.getSession(socket);

    if (!session || RealtimeSessions.hasEnded(socket)) {
      return refuse(PostmortemDocumentRefusal.AuthenticationRequired);
    }

    if (!membership.canEdit) {
      return refuse(PostmortemDocumentRefusal.ReadOnly);
    }

    try {
      const mayEdit: boolean = await documents.canEditPostmortem({
        identity: {
          userId: session.userId,
          isMasterAdmin: session.isMasterAdmin,
        },
        tenantId: membership.tenantId,
        incidentId: membership.incidentId,
      });

      if (!mayEdit) {
        membership.canEdit = false;
        return refuse(PostmortemDocumentRefusal.ReadOnly);
      }

      await documents.applyEdit({
        socketId: socket.id,
        membership: membership,
        update: base64ToBytes(request.update),
        userId: session.userId,
      });

      return answerWith<PostmortemDocumentUpdateAnswer>(answer, {
        isSaved: true,
      });
    } catch (err) {
      if (err instanceof PostmortemDocumentRefusedException) {
        return refuse(err.refusal);
      }

      logger.error(err, { projectId: membership.tenantId } as LogAttributes);
      return refuse(PostmortemDocumentRefusal.Failed);
    }
  }

  /*
   * A page's cursor and presence in a postmortem it joined: sent on to the
   * others there, as the person the page is (PostmortemCollaboration
   * .applyAwareness). Never kept, never answered.
   */
  public static async handlePostmortemDocumentAwareness(
    socket: Socket,
    data: unknown,
  ): Promise<void> {
    const request: PostmortemDocumentAwarenessRequest | null =
      parsePostmortemDocumentAwarenessRequest(data);

    if (!request || RealtimeSessions.hasEnded(socket)) {
      return;
    }

    const documents: PostmortemDocumentRealtimeHandler | null =
      this.postmortemDocuments;
    const membership: PostmortemDocumentMembership | null =
      this.getJoinedPostmortemDocument(socket, request);

    if (!documents || !membership) {
      return;
    }

    try {
      await documents.applyAwareness({
        socketId: socket.id,
        membership: membership,
        update: base64ToBytes(request.update),
      });
    } catch (err) {
      logger.error(err, { projectId: membership.tenantId } as LogAttributes);
    }
  }

  // A page closed a postmortem: it leaves the room, and its cursors go.
  @CaptureSpan()
  public static async handleLeavePostmortemDocument(
    socket: Socket,
    data: unknown,
  ): Promise<void> {
    const request: PostmortemDocumentLeaveRequest | null =
      parsePostmortemDocumentLeaveRequest(data);

    if (!request) {
      return;
    }

    const roomId: string = RealtimeUtil.getPostmortemDocumentRoomId(
      request.tenantId,
      request.incidentId,
    );

    this.postmortemDocuments?.removeMembership(socket, roomId);
    await socket.leave(roomId);
  }

  // A page going away: its cursors go from every postmortem it was in.
  public static leaveEveryPostmortemDocument(socket: Socket): void {
    const documents: PostmortemDocumentRealtimeHandler | null =
      this.postmortemDocuments;

    if (!documents) {
      return;
    }

    for (const membership of documents.getMemberships(socket)) {
      documents.removeMembership(socket, membership.roomId);
    }
  }

  // The postmortem a message names, when the page is in its room.
  private static getJoinedPostmortemDocument(
    socket: Socket,
    request: { tenantId: string; incidentId: string },
  ): PostmortemDocumentMembership | null {
    const roomId: string = RealtimeUtil.getPostmortemDocumentRoomId(
      request.tenantId,
      request.incidentId,
    );

    if (!socket.rooms || !socket.rooms.has(roomId)) {
      return null;
    }

    return this.postmortemDocuments?.getMembership(socket, roomId) || null;
  }

  /*
   * Edits and cursors of a postmortem's document leave the server here
   * (#12071): to the sockets in its room, on every App server, whose person
   * may read the incident now - worked out as a model event's listeners are
   * (RealtimeAudience, with the incident's own read access) - and only while
   * their session lasts. A page does not hear back what it sent itself.
   *
   * A room delivers up to 25 times a second while people type, so each
   * person's answer is kept with their reader (#12169): read once per 30
   * seconds, and again at once when their permissions change. The sockets
   * in the room are looked for at every delivery: a page that just joined,
   * here or on another App server, hears the next one.
   */
  @CaptureSpan()
  public static async deliverPostmortemDocumentEvents(
    delivery: PostmortemDocumentDelivery,
  ): Promise<void> {
    const documents: PostmortemDocumentRealtimeHandler | null =
      this.postmortemDocuments;

    if (!this.socketServer || !documents || delivery.events.length === 0) {
      return;
    }

    const listening: Array<ListeningSocket> = await this.fetchListeningSockets(
      [delivery.roomId],
      {
        tenantId: delivery.tenantId,
        tableName: POSTMORTEM_DOCUMENT_ROOM_TABLE,
      },
    );

    const listeners: Map<
      string,
      { identity: RealtimeReaderIdentity; sockets: Array<ListeningSocket> }
    > = new Map<
      string,
      { identity: RealtimeReaderIdentity; sockets: Array<ListeningSocket> }
    >();

    for (const socket of listening) {
      const identity: RealtimeReaderIdentity | null =
        this.getReaderOfSocket(socket);

      if (!identity) {
        continue;
      }

      const key: string = RealtimeReaders.getKey(identity, delivery.tenantId);
      const listener: {
        identity: RealtimeReaderIdentity;
        sockets: Array<ListeningSocket>;
      } = listeners.get(key) || { identity: identity, sockets: [] };

      listener.sockets.push(socket);
      listeners.set(key, listener);
    }

    if (listeners.size === 0) {
      return;
    }

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: delivery.tenantId,
      access: documents.getIncidentReadAccess(),
      readers: Array.from(listeners.values()).map(
        (listener: {
          identity: RealtimeReaderIdentity;
          sockets: Array<ListeningSocket>;
        }): RealtimeReaderIdentity => {
          return listener.identity;
        },
      ),
      modelIds: [delivery.incidentId],
      deadlineMs: Date.now() + this.DELIVERY_DECISION_TIMEOUT_IN_MS,
      rememberAs: POSTMORTEM_DOCUMENT_READ_REMEMBERED_AS,
    });

    const incidentId: string = normalizeRealtimeId(delivery.incidentId);
    const socketIds: Array<string> = [];

    for (const [key, listener] of listeners) {
      if (!readable.get(key)?.has(incidentId)) {
        continue;
      }

      for (const socket of listener.sockets) {
        socketIds.push(socket.id);
      }
    }

    for (const event of delivery.events) {
      const payload: PostmortemDocumentEvent = {
        kind: event.kind,
        update: bytesToBase64(event.update),
      };

      this.sendToSockets(
        socketIds.filter((socketId: string): boolean => {
          return socketId !== event.exceptSocketId;
        }),
        delivery.roomId,
        payload as unknown as JSONObject,
      );
    }
  }

  /*
   * The one place a model event leaves the server: to the sockets named,
   * each of which deliver checked. An empty list sends nothing - socket.io
   * reads `to([])` as no room at all, which is every socket.
   */
  private static sendToSockets(
    socketIds: Array<string>,
    eventName: string,
    payload: JSONObject,
  ): void {
    if (!this.socketServer || socketIds.length === 0) {
      return;
    }

    this.socketServer
      .to(Array.from(new Set(socketIds)))
      .emit(eventName, payload);
  }

  /*
   * The sockets in any of `roomIds`, each once, with their rooms - this
   * server's, and every other App server's (#8662): a record written here
   * is heard by the pages connected anywhere, as deliver decides. The
   * others are asked over the cluster (SocketIOCluster) and answer with
   * their listening sockets' ids, rooms and sessions alone
   * (answerListenersRequest); a server that does not answer within
   * `othersWaitMs` is gone without a word, and the others' answers are
   * taken as they came. `isLocalOnly` asks no one else: for what every
   * server is told anyway, and does for its own sockets.
   */
  private static async fetchListeningSockets(
    roomIds: Array<string>,
    options?: {
      isLocalOnly?: boolean | undefined;
      othersWaitMs?: number | undefined;
      tenantId?: string | undefined;
      tableName?: string | undefined;
    },
  ): Promise<Array<ListeningSocket>> {
    if (!this.socketServer || roomIds.length === 0) {
      return [];
    }

    const [local, others]: [Array<ListeningSocket>, Array<ListeningSocket>] =
      await Promise.all([
        this.fetchLocalListeningSockets(roomIds),
        options?.isLocalOnly
          ? Promise.resolve([])
          : this.askOthersForListeners(
              roomIds,
              options?.othersWaitMs ?? this.LISTENERS_WAIT_IN_MS,
              options?.tenantId && options?.tableName
                ? {
                    tenantId: options.tenantId,
                    tableName: options.tableName,
                  }
                : undefined,
            ),
      ]);

    // A socket is one server's: each once, this server's own first.
    const seen: Set<string> = new Set<string>();
    const listening: Array<ListeningSocket> = [];

    for (const socket of [...local, ...others]) {
      if (seen.has(socket.id)) {
        continue;
      }

      seen.add(socket.id);
      listening.push(socket);
    }

    return listening;
  }

  // This server's own sockets in any of `roomIds`.
  private static async fetchLocalListeningSockets(
    roomIds: Array<string>,
  ): Promise<Array<ListeningSocket>> {
    if (!this.socketServer) {
      return [];
    }

    const sockets: Array<{ id: string; rooms: Set<string>; data: unknown }> =
      (await this.socketServer.local
        .in(roomIds)
        .fetchSockets()) as unknown as Array<{
        id: string;
        rooms: Set<string>;
        data: unknown;
      }>;

    return sockets.map(
      (socket: {
        id: string;
        rooms: Set<string>;
        data: unknown;
      }): ListeningSocket => {
        return {
          id: socket.id,
          rooms: new Set<string>(socket.rooms || []),
          data: socket.data,
        };
      },
    );
  }

  /*
   * The other App servers' sockets in any of `roomIds`, as each answers
   * (answerListenersRequest): only when there are others. A socket heard
   * of this way hears with the session its server said, as checked again
   * here (getReaderOfSocket); a malformed answer counts for nobody. Never
   * throws: a cluster that cannot be asked leaves this server's own.
   */
  private static async askOthersForListeners(
    roomIds: Array<string>,
    waitMs: number,
    scope?: { tenantId: string; tableName: string } | undefined,
  ): Promise<Array<ListeningSocket>> {
    if (!this.socketServer || !(await this.hasOtherServers())) {
      return [];
    }

    if (
      scope &&
      !(await this.hasActiveRemoteListeners(scope.tenantId, scope.tableName))
    ) {
      return [];
    }

    let timer: ReturnType<typeof setTimeout> | undefined = undefined;
    const rpcStartNs: bigint = process.hrtime.bigint();

    try {
      const answers: Array<unknown> | null = await Promise.race([
        this.socketServer
          .serverSideEmitWithAck(LISTENERS_REQUEST_EVENT, {
            roomIds: roomIds,
          })
          .then((responses: unknown): Array<unknown> => {
            return Array.isArray(responses) ? responses : [];
          })
          .catch((err: unknown): Array<unknown> => {
            // Some did not answer in time: the answers that came count.
            const responses: unknown = (err as { responses?: unknown })
              ?.responses;

            return Array.isArray(responses) ? responses : [];
          }),
        new Promise<null>((resolve: (value: null) => void): void => {
          timer = setTimeout(
            (): void => {
              resolve(null);
            },
            Math.max(0, waitMs),
          );
        }),
      ]);

      const rpcDurationMs: number =
        Number(process.hrtime.bigint() - rpcStartNs) / 1e6;

      if (!answers) {
        RealtimeMetrics.recordClusterRpc({
          outcome: "timeout",
          durationInMs: rpcDurationMs,
        });
        logger.warn(
          "Realtime: the other servers did not say in time who listens; their pages do not hear this change.",
        );
        return [];
      }

      RealtimeMetrics.recordClusterRpc({
        outcome: "success",
        durationInMs: rpcDurationMs,
      });
      return this.readRemoteListeners(answers, new Set<string>(roomIds));
    } catch (err) {
      RealtimeMetrics.recordClusterRpc({
        outcome: "error",
        durationInMs: Number(process.hrtime.bigint() - rpcStartNs) / 1e6,
      });
      logger.error(err);
      return [];
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  /*
   * Whether this server is one of several (the cluster's other members),
   * and can talk to them now (SocketIOCluster.canReachOthers).
   */
  private static async hasOtherServers(): Promise<boolean> {
    try {
      const adapter:
        | {
            serverCount?: () => Promise<number>;
            canReachOthers?: () => boolean;
          }
        | undefined = this.socketServer?.of("/").adapter as unknown as
        | {
            serverCount?: () => Promise<number>;
            canReachOthers?: () => boolean;
          }
        | undefined;

      if (!adapter || typeof adapter.serverCount !== "function") {
        return false;
      }

      if (
        typeof adapter.canReachOthers === "function" &&
        !adapter.canReachOthers()
      ) {
        return false;
      }

      return (await adapter.serverCount()) > 1;
    } catch {
      return false;
    }
  }

  /*
   * Parses "<tenantId:36>-<tableName>-<eventType>[-<modelId>]" into its
   * normalized "<tenantId>:<tableName>" presence scope. Returns null for
   * socket self-rooms and ProjectUsage rooms (which already deliver locally).
   */
  public static parseRoomScope(room: string): string | null {
    const tenantId: string | null = this.getTenantIdOfRoom(room);
    if (!tenantId) {
      return null;
    }

    const remainder: string = room.slice(37);
    const nextDash: number = remainder.indexOf("-");
    if (nextDash <= 0) {
      return null;
    }

    const tableName: string = remainder.slice(0, nextDash);
    if (!tableName) {
      return null;
    }

    return `${normalizeRealtimeId(tenantId)}:${tableName}`;
  }

  public static getActiveRoomScopeKey(
    tenantId: string,
    tableName: string,
  ): string {
    const scope: string = `${normalizeRealtimeId(tenantId)}:${tableName}`;
    return `${this.getClusterChannelName()}:active-scope:${scope}`;
  }

  private static getClusterChannelName(): string {
    try {
      const adapter: { getChannel?: () => string } | undefined =
        typeof this.socketServer?.of === "function"
          ? (this.socketServer.of("/").adapter as unknown as {
              getChannel?: () => string;
            })
          : undefined;

      if (adapter && typeof adapter.getChannel === "function") {
        return adapter.getChannel();
      }
    } catch {
      // Fallback to default channel name.
    }

    return SOCKET_IO_CLUSTER_CHANNEL;
  }

  private static getPresencePodId(): string {
    try {
      const adapter: { getUid?: () => string } | undefined =
        typeof this.socketServer?.of === "function"
          ? (this.socketServer.of("/").adapter as unknown as {
              getUid?: () => string;
            })
          : undefined;

      if (adapter && typeof adapter.getUid === "function") {
        return adapter.getUid();
      }
    } catch {
      // Fallback to generated pod id.
    }

    return this.fallbackPresencePodId;
  }

  private static attachActiveRoomPresenceTracking(): void {
    if (typeof this.socketServer?.of !== "function") {
      return;
    }

    const adapter:
      | {
          on?: (
            event: string,
            listener: (room: string, socketId: string) => void,
          ) => void;
        }
      | undefined = this.socketServer.of("/").adapter as unknown as
      | {
          on?: (
            event: string,
            listener: (room: string, socketId: string) => void,
          ) => void;
        }
      | undefined;

    if (!adapter || typeof adapter.on !== "function") {
      return;
    }

    adapter.on("join-room", (room: string, socketId: string): void => {
      if (room === socketId) {
        return;
      }
      this.recordRoomScopeJoin(room);
    });

    adapter.on("leave-room", (room: string, socketId: string): void => {
      if (room === socketId) {
        return;
      }
      this.recordRoomScopeLeave(room);
    });

    if (!this.activeRoomRefreshTimer) {
      const timer: ReturnType<typeof setInterval> = setInterval((): void => {
        void this.refreshActiveRoomScopesInRedis();
      }, this.ACTIVE_ROOM_REFRESH_INTERVAL_MS);

      if (
        timer &&
        typeof (timer as unknown as { unref?: () => void }).unref === "function"
      ) {
        (timer as unknown as { unref: () => void }).unref();
      }

      this.activeRoomRefreshTimer = timer;
    }
  }

  private static enqueueActiveRoomScopeWrite(
    scope: string,
    task: () => Promise<void>,
  ): Promise<void> {
    const previous: Promise<void> =
      this.activeRoomWriteQueue.get(scope) || Promise.resolve();

    const tracked: Promise<void> = previous
      .catch((): void => {
        // Prior Redis errors are already logged and never block later updates.
      })
      .then(task)
      .finally((): void => {
        if (this.activeRoomWriteQueue.get(scope) === tracked) {
          this.activeRoomWriteQueue.delete(scope);
        }
      });

    this.activeRoomWriteQueue.set(scope, tracked);
    return tracked;
  }

  /*
   * Waits until pending Redis active-room presence writes for `room` (or for
   * every scope when omitted) have completed, so a writer on another pod
   * checking hasActiveRemoteListeners right after a join never short-circuits
   * ahead of the joining pod's HSET.
   */
  public static async waitForActiveRoomPresence(room?: string): Promise<void> {
    if (room !== undefined) {
      const scope: string | null = this.parseRoomScope(room);
      if (!scope) {
        return;
      }

      const pending: Promise<void> | undefined =
        this.activeRoomWriteQueue.get(scope);
      if (pending) {
        await pending;
      }
      return;
    }

    while (this.activeRoomWriteQueue.size > 0) {
      await Promise.all(Array.from(this.activeRoomWriteQueue.values()));
    }
  }

  private static recordRoomScopeJoin(room: string): void {
    const scope: string | null = this.parseRoomScope(room);
    if (!scope) {
      return;
    }

    const nextCount: number = (this.activeRoomScopeCounts.get(scope) || 0) + 1;
    this.activeRoomScopeCounts.set(scope, nextCount);

    if (nextCount === 1) {
      void this.enqueueActiveRoomScopeWrite(scope, async (): Promise<void> => {
        await this.writeActiveRoomScopeToRedis(scope);
      });
    }
  }

  private static recordRoomScopeLeave(room: string): void {
    const scope: string | null = this.parseRoomScope(room);
    if (!scope) {
      return;
    }

    const currentCount: number = this.activeRoomScopeCounts.get(scope) || 0;
    if (currentCount <= 1) {
      this.activeRoomScopeCounts.delete(scope);
      void this.enqueueActiveRoomScopeWrite(scope, async (): Promise<void> => {
        await this.removeActiveRoomScopeFromRedis(scope);
      });
    } else {
      this.activeRoomScopeCounts.set(scope, currentCount - 1);
    }
  }

  private static async writeActiveRoomScopeToRedis(
    scope: string,
  ): Promise<void> {
    if ((this.activeRoomScopeCounts.get(scope) || 0) <= 0) {
      return;
    }

    if (!Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return;
    }

    const key: string = `${this.getClusterChannelName()}:active-scope:${scope}`;
    const podId: string = this.getPresencePodId();

    try {
      await client.hset(key, podId, Date.now().toString());
      await client.expire(key, this.ACTIVE_ROOM_PRESENCE_TTL_SECONDS);
    } catch (err) {
      logger.debug(err);
    }
  }

  private static async removeActiveRoomScopeFromRedis(
    scope: string,
  ): Promise<void> {
    if ((this.activeRoomScopeCounts.get(scope) || 0) > 0) {
      return;
    }

    if (!Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return;
    }

    const key: string = `${this.getClusterChannelName()}:active-scope:${scope}`;
    const podId: string = this.getPresencePodId();

    try {
      await client.hdel(key, podId);
    } catch (err) {
      logger.debug(err);
    }
  }

  private static async refreshActiveRoomScopesInRedis(): Promise<void> {
    if (this.activeRoomScopeCounts.size === 0 || !Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return;
    }

    const podId: string = this.getPresencePodId();
    const channel: string = this.getClusterChannelName();
    const nowStr: string = Date.now().toString();

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
      for (const scope of this.activeRoomScopeCounts.keys()) {
        const key: string = `${channel}:active-scope:${scope}`;
        pipeline.hset(key, podId, nowStr);
        pipeline.expire(key, this.ACTIVE_ROOM_PRESENCE_TTL_SECONDS);
      }
      await pipeline.exec();
    } catch (err) {
      logger.debug(err);
    }
  }

  /*
   * Checks Redis active-room presence for (tenantId, tableName) across remote
   * ingress pods. Returns false ONLY when Redis is connected and confirms zero
   * other pods have a fresh listener entry — short-circuiting the cluster RPC.
   * Fails open (returns true) whenever Redis is unavailable or returns an error.
   */
  public static async hasActiveRemoteListeners(
    tenantId: string,
    tableName: string,
  ): Promise<boolean> {
    if (!Redis.isConnected()) {
      return true;
    }

    const client: ClientType | null = Redis.getClient();
    if (!client || typeof client.hgetall !== "function") {
      return true;
    }

    const key: string = this.getActiveRoomScopeKey(tenantId, tableName);
    const selfPodId: string = this.getPresencePodId();
    const maxAgeMs: number = this.ACTIVE_ROOM_PRESENCE_TTL_SECONDS * 1000;

    try {
      const entries: Record<string, string> = await client.hgetall(key);
      if (!entries || typeof entries !== "object") {
        return false;
      }

      const now: number = Date.now();
      for (const [podId, rawTs] of Object.entries(entries)) {
        if (podId === selfPodId) {
          continue;
        }
        const ts: number = Number(rawTs);
        if (Number.isFinite(ts) && now - ts <= maxAgeMs) {
          return true;
        }
      }

      return false;
    } catch (err) {
      logger.debug(err);
      return true;
    }
  }

  public static clearActiveRoomPresenceForTests(): void {
    this.activeRoomScopeCounts.clear();
    this.activeRoomWriteQueue.clear();
    if (this.activeRoomRefreshTimer) {
      clearInterval(this.activeRoomRefreshTimer);
      this.activeRoomRefreshTimer = null;
    }
  }

  /*
   * The listeners in the other servers' answers, as sockets deliver can
   * read: each listener's rooms only among those asked about, and its
   * session where getReaderOfSocket reads it.
   */
  private static readRemoteListeners(
    answers: Array<unknown>,
    asked: Set<string>,
  ): Array<ListeningSocket> {
    const listening: Array<ListeningSocket> = [];

    for (const answer of answers) {
      if (!Array.isArray(answer)) {
        continue;
      }

      for (const entry of answer) {
        const listener: RemoteListener | null = this.readRemoteListener(entry);

        if (!listener) {
          continue;
        }

        listening.push({
          id: listener.id,
          rooms: new Set<string>(
            listener.rooms.filter((room: string): boolean => {
              return asked.has(room);
            }),
          ),
          data: { [SESSION_OF_SOCKET_KEY]: listener.session },
        });
      }
    }

    return listening;
  }

  private static readRemoteListener(entry: unknown): RemoteListener | null {
    if (!entry || typeof entry !== "object") {
      return null;
    }

    const value: Record<string, unknown> = entry as Record<string, unknown>;
    const id: unknown = value["id"];
    const rooms: unknown = value["rooms"];
    const session: unknown = value["session"];

    if (
      typeof id !== "string" ||
      !id ||
      !Array.isArray(rooms) ||
      !rooms.every((room: unknown): boolean => {
        return typeof room === "string";
      }) ||
      !session ||
      typeof session !== "object"
    ) {
      return null;
    }

    return {
      id: id,
      rooms: rooms as Array<string>,
      session: session as RealtimeSocketSession,
    };
  }

  /*
   * Another App server asks which of this one's sockets listen to some
   * rooms (fetchListeningSockets there): the answer is each such socket
   * whose session lasts - its id, which of those rooms it is in, and that
   * session - and nothing of its handshake. A malformed question is
   * answered with nobody.
   */
  @CaptureSpan()
  public static async answerListenersRequest(
    request: unknown,
    answer: unknown,
  ): Promise<void> {
    if (typeof answer !== "function") {
      return;
    }

    const reply: (listeners: Array<RemoteListener>) => void = answer as (
      listeners: Array<RemoteListener>,
    ) => void;

    try {
      const roomIds: unknown =
        request && typeof request === "object"
          ? (request as Record<string, unknown>)["roomIds"]
          : undefined;

      if (
        !Array.isArray(roomIds) ||
        roomIds.length === 0 ||
        roomIds.length > this.MAX_ROOMS_PER_LISTENERS_REQUEST ||
        !roomIds.every((room: unknown): boolean => {
          return typeof room === "string" && room.length > 0;
        })
      ) {
        reply([]);
        return;
      }

      const asked: Set<string> = new Set<string>(roomIds as Array<string>);
      const listeners: Array<RemoteListener> = [];

      for (const socket of await this.fetchLocalListeningSockets(
        Array.from(asked),
      )) {
        const session: RealtimeSocketSession | null =
          RealtimeSessions.getSession(socket);

        // A socket that never said who it is, or whose session is over, is nobody.
        if (!session) {
          continue;
        }

        listeners.push({
          id: socket.id,
          rooms: Array.from(socket.rooms).filter((room: string): boolean => {
            return asked.has(room);
          }),
          session: session,
        });
      }

      reply(listeners);
    } catch (err) {
      logger.error(err);
      reply([]);
    }
  }

  private static getReadersOfSockets(
    sockets: Array<ListeningSocket>,
  ): Array<RealtimeReaderIdentity> {
    const readers: Array<RealtimeReaderIdentity> = [];

    for (const socket of sockets) {
      const identity: RealtimeReaderIdentity | null =
        this.getReaderOfSocket(socket);

      if (identity) {
        readers.push(identity);
      }
    }

    return readers;
  }

  /*
   * Who a listening socket is: the person whose access token it joined its
   * rooms with, while that session lasts (RealtimeSessions.getSession). A
   * socket that never said, whose access token has expired or whose
   * session has ended, hears nothing.
   */
  private static getReaderOfSocket(socket: {
    data: unknown;
  }): RealtimeReaderIdentity | null {
    const session: RealtimeSocketSession | null =
      RealtimeSessions.getSession(socket);

    if (!session) {
      return null;
    }

    return {
      userId: session.userId,
      isMasterAdmin: session.isMasterAdmin,
    };
  }

  /*
   * Whether the user may join a model's room: whether they may read the
   * model at all, by the table half of the rule its CRUD read follows
   * (HeldPermissionsUtil.holdsModelPermission) - an allow row for its read
   * list or, for an operational resource, the Read All Operational Resources
   * wildcard, and no block with no labels on that list. Being in the room is
   * not hearing about every record: each event then goes only to the
   * listeners whose read of its record finds it (deliver), which weighs
   * labels, owned scope, labelled blocks and private records.
   */
  @CaptureSpan()
  public static hasPermissionsByModelName(
    userProjectPermissions: UserTenantAccessPermission | Array<Permission>,
    modelName: string,
  ): boolean {
    let modelType:
      | { new (): BaseModel }
      | { new (): AnalyticsBaseModel }
      | null = getModelTypeByName(modelName);

    if (!modelType) {
      // check if it is an analytics model
      modelType = getAnalyticsModelTypeByname(modelName);

      if (!modelType) {
        return false;
      }
    }

    const model: BaseModel | AnalyticsBaseModel = new modelType();

    const held: HeldPermissions = instanceOfUserTenantAccessPermission(
      userProjectPermissions,
    )
      ? HeldPermissionsUtil.fromRows({
          rows: userProjectPermissions.permissions,
        })
      : HeldPermissionsUtil.fromPermissions(userProjectPermissions);

    return HeldPermissionsUtil.holdsModelPermission(held, {
      isOperationalResource: model.isOperationalResource,
      operation: "read",
      modelPermissions: model.getReadPermissions(),
    });
  }
}
