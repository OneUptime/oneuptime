import Realtime from "../Realtime";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import RealtimeAudience from "./RealtimeAudience";
import {
  normalizeRealtimeId,
  RealtimeReadAccess,
  RealtimeReader,
} from "./RealtimeReadAccess";
import RealtimeReaders, { RealtimeReaderIdentity } from "./RealtimeReaders";
import {
  PostmortemDocumentAccess,
  PostmortemDocumentDelivery,
  PostmortemDocumentKnownState,
  PostmortemDocumentMembership,
  PostmortemDocumentOpening,
  PostmortemDocumentOutgoingEvent,
  PostmortemDocumentSocket,
} from "./PostmortemDocumentRealtime";
import {
  AwarenessEntry,
  AwarenessPerson,
  readAwarenessUpdate,
  withAwarenessPerson,
  writeAwarenessLeft,
  writeAwarenessUpdate,
} from "./PostmortemAwareness";
import PostmortemAwarenessOwnershipStore from "./PostmortemAwarenessOwnership";
import ModelPermission from "../../Types/Database/Permissions/Index";
import Query from "../../Types/Database/Query";
import IncidentService from "../../Services/IncidentService";
import IncidentPostmortemDocumentService, {
  ClosedPostmortemEditingSession,
  KeptPostmortemEdit,
  OpenedPostmortemDocument,
  POSTMORTEM_EDITING_SESSION_IDLE_MS,
  POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
  POSTMORTEM_WRITE_BACK_QUIET_MS,
  PostmortemWriteBack,
  readKnownDocumentState,
} from "../../Services/IncidentPostmortemDocumentService";
import UserService from "../../Services/UserService";
import IncidentPostmortemVersionService from "../../Services/IncidentPostmortemVersionService";
import PostmortemMentionNotifications, {
  PostmortemMentionPlace,
} from "../Incident/PostmortemMentionNotifications";
import {
  DocumentNode,
  DocumentNodeType,
  getDocumentPlainText,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import Incident from "../../../Models/DatabaseModels/Incident";
import User from "../../../Models/DatabaseModels/User";
import QueryDeepPartialEntity from "../../../Types/Database/PartialEntity";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { PostmortemDocumentEventKind } from "../../../Types/Realtime/PostmortemDocumentMessages";
import RealtimeUtil from "../../../Utils/Realtime";
import {
  bytesToBase64,
  createYDocFromState,
  getMentionedIds,
  yDocToDocument,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import { pickColorForName } from "../../../Utils/DistinctColor";
import * as Y from "yjs";

/*
 * WRITING AN INCIDENT'S POSTMORTEM TOGETHER, LIVE (#12071).
 *
 * The pages editing one postmortem meet in its document's room
 * (RealtimeUtil.getPostmortemDocumentRoomId) on the Dashboard's realtime
 * connection. Realtime holds the sockets and sends every event; this works
 * out what it sends and to whom may hear it:
 *
 *   - Who may join: whoever reads the incident, by the incident's own read
 *     (IncidentService's realtime read access: a private incident's teams,
 *     labels) - and edit: whoever may update its postmortem note, by the
 *     update query the API would run (ModelPermission, which keeps a private
 *     incident's writes to its owning teams). Asked again at most every 30
 *     seconds while they edit (RealtimeReaders.remember).
 *   - What each page holds: its memberships, by socket, with the awareness
 *     clients it speaks for - so a page that goes takes its cursors with it
 *     - and the person it is, whose name and colour are set on every
 *     awareness update it sends.
 *   - What leaves: edits and cursors are held for DELIVERY_DELAY_MS, merged,
 *     then handed to Realtime.deliverPostmortemDocumentEvents, which sends
 *     them to the room's sockets whose person may read the incident now -
 *     one delivery at a time per room, with what arrives while one is on
 *     its way leaving, merged, as soon as it is done (#12169).
 *   - What is kept: each edit at once, added to the document's edit log
 *     (IncidentPostmortemDocumentService, #12174), the incident's note
 *     written back once the edits settle, and the editing session closed
 *     once nobody has edited for a while - here, by a timer on the App
 *     server that heard the edits, and by the Workers' sweep for an App
 *     server that stopped (settle). What a page sends back as it joins is
 *     no edit when the document holds all of it: told from what the page
 *     was given, without reading the stored document, unless edits of
 *     others reached the page as it joined. The log is folded into the
 *     document as it is written back, or at once when it grows long
 *     (foldEditLog).
 */

/*
 * What a room has to send (#12169): the events it holds, the wait before
 * they leave, and the delivery on its way, if one is. A delivery asks the
 * other App servers who listens and reads who may hear, so it can take as
 * long as the slowest server's answer: the events held meanwhile go in the
 * next, once it is done, never in one of their own beside it.
 */
interface RoomDeliveries extends PostmortemDocumentDelivery {
  // The wait before the held events leave (DELIVERY_DELAY_MS), while it runs.
  timer: ReturnType<typeof setTimeout> | null;
  // The deliveries on their way: until the room holds nothing more.
  sending: Promise<void> | null;
}

interface WriteBackTimer {
  timer: ReturnType<typeof setTimeout>;
  firstScheduledAt: number;
}

export default class PostmortemCollaboration {
  // How long edits and cursors wait to leave together.
  public static readonly DELIVERY_DELAY_MS: number = 40;

  // How long the read of who may hear an event is waited for.
  public static readonly ACCESS_DECISION_TIMEOUT_MS: number = 10_000;

  private static memberships: WeakMap<
    PostmortemDocumentSocket,
    Map<string, PostmortemDocumentMembership>
  > = new WeakMap<
    PostmortemDocumentSocket,
    Map<string, PostmortemDocumentMembership>
  >();

  /*
   * Who speaks for each awareness client, by room, shared across App servers
   * through Valkey (PostmortemAwarenessOwnershipStore, #12109) with local
   * fallback when Valkey is unavailable: the first page to speak for a
   * client keeps it until it says it left, leaves the room, or its claim
   * expires. Another page naming the same client - on this server or
   * another - is not heard for it.
   */
  private static awarenessOwnership: PostmortemAwarenessOwnershipStore | null =
    null;

  // Memberships already removed from their room, for in-flight awareness claims.
  private static removedMemberships: WeakSet<PostmortemDocumentMembership> =
    new WeakSet<PostmortemDocumentMembership>();

  // Serializes awareness claim/release work per (roomId, socketId).
  private static awarenessWorkQueue: Map<string, Promise<void>> = new Map<
    string,
    Promise<void>
  >();

  private static roomDeliveries: Map<string, RoomDeliveries> = new Map<
    string,
    RoomDeliveries
  >();

  private static writeBackTimers: Map<string, WriteBackTimer> = new Map<
    string,
    WriteBackTimer
  >();

  private static sessionTimers: Map<string, ReturnType<typeof setTimeout>> =
    new Map<string, ReturnType<typeof setTimeout>>();

  // The incidents whose edit log this server is folding now.
  private static folding: Set<string> = new Set<string>();

  // ---- who may join and edit ---------------------------------------------------

  // Who may hear a postmortem's document: whoever reads its incident.
  public static getIncidentReadAccess(): RealtimeReadAccess {
    return IncidentService.getRealtimeReadAccess();
  }

  /*
   * Whether the person may read the incident, by the incident's own read
   * (as a live update of it is decided), and change its postmortem.
   */
  @CaptureSpan()
  public static async decideAccess(data: {
    identity: RealtimeReaderIdentity;
    tenantId: string;
    incidentId: string;
  }): Promise<PostmortemDocumentAccess> {
    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: data.tenantId,
      access: IncidentService.getRealtimeReadAccess(),
      readers: [data.identity],
      modelIds: [data.incidentId],
      deadlineMs: Date.now() + this.ACCESS_DECISION_TIMEOUT_MS,
    });

    const canRead: boolean = Boolean(
      readable
        .get(RealtimeReaders.getKey(data.identity, data.tenantId))
        ?.has(normalizeRealtimeId(data.incidentId)),
    );

    if (!canRead) {
      return { canRead: false, canEdit: false };
    }

    return {
      canRead: true,
      canEdit: await this.canEditPostmortem(data),
    };
  }

  /*
   * Whether the person may change the incident's postmortem note: the
   * update the API would make for them reaches the incident. Kept with
   * their reader for as long as it lives (30 seconds, or until their
   * permissions change), so an edit a moment later does not ask again.
   */
  @CaptureSpan()
  public static async canEditPostmortem(data: {
    identity: RealtimeReaderIdentity;
    tenantId: string;
    incidentId: string;
  }): Promise<boolean> {
    let reader: RealtimeReader | null = null;

    try {
      reader = await RealtimeReaders.getReader(data.identity, data.tenantId);
    } catch (error) {
      logger.error(error, { projectId: data.tenantId } as LogAttributes);
      return false;
    }

    if (!reader) {
      return false;
    }

    const props: RealtimeReader["props"] = reader.props;

    return await reader.remember(
      `postmortem-document-edit:${normalizeRealtimeId(data.incidentId)}`,
      async (): Promise<boolean> => {
        try {
          const query: Query<Incident> =
            await ModelPermission.checkUpdateQueryPermissions(
              Incident,
              {
                _id: data.incidentId,
                projectId: new ObjectID(data.tenantId),
              } as Query<Incident>,
              { postmortemNote: "" } as QueryDeepPartialEntity<Incident>,
              props,
            );

          const count: PositiveNumber = await IncidentService.countBy({
            query: query,
            props: { isRoot: true },
          });

          return count.toNumber() > 0;
        } catch {
          // A refusal is an answer: they may not change it.
          return false;
        }
      },
    );
  }

  // The person a page is, as everyone in the postmortem sees them.
  @CaptureSpan()
  public static async describePerson(userId: string): Promise<AwarenessPerson> {
    let name: string = "";

    try {
      const user: User | null = await UserService.findOneById({
        id: new ObjectID(userId),
        select: { name: true, email: true },
        props: { isRoot: true },
      });

      name = user?.name?.toString() || user?.email?.toString() || "";
    } catch (error) {
      logger.error(error);
    }

    return {
      id: userId.toLowerCase(),
      name: name,
      color: pickColorForName(userId.trim().toLowerCase()).toString(),
    };
  }

  // ---- the pages in each room ----------------------------------------------------

  public static getMembership(
    socket: PostmortemDocumentSocket,
    roomId: string,
  ): PostmortemDocumentMembership | null {
    return this.memberships.get(socket)?.get(roomId) || null;
  }

  public static getMemberships(
    socket: PostmortemDocumentSocket,
  ): Array<PostmortemDocumentMembership> {
    return Array.from(this.memberships.get(socket)?.values() || []);
  }

  public static addMembership(
    socket: PostmortemDocumentSocket,
    membership: PostmortemDocumentMembership,
  ): void {
    const rooms: Map<string, PostmortemDocumentMembership> =
      this.memberships.get(socket) ||
      new Map<string, PostmortemDocumentMembership>();

    // Joining again (a reconnect) keeps the awareness clients it spoke for.
    const previous: PostmortemDocumentMembership | undefined = rooms.get(
      membership.roomId,
    );

    if (previous) {
      for (const [clientId, clock] of previous.awarenessClients) {
        membership.awarenessClients.set(clientId, clock);
      }
    }

    rooms.set(membership.roomId, membership);
    this.memberships.set(socket, rooms);
  }

  /*
   * Takes the page out of the room's memberships, and says its cursors are
   * gone to the others there.
   */
  public static removeMembership(
    socket: PostmortemDocumentSocket,
    roomId: string,
  ): PostmortemDocumentMembership | null {
    const rooms: Map<string, PostmortemDocumentMembership> | undefined =
      this.memberships.get(socket);
    const membership: PostmortemDocumentMembership | undefined =
      rooms?.get(roomId);

    if (!rooms || !membership) {
      return null;
    }

    rooms.delete(roomId);
    this.removedMemberships.add(membership);

    const clientIds: Array<number> = Array.from(
      membership.awarenessClients.keys(),
    );
    const ownership: PostmortemAwarenessOwnershipStore =
      this.getAwarenessOwnership();

    ownership.releaseLocal(roomId, socket.id, clientIds);

    if (clientIds.length > 0) {
      void this.enqueueAwarenessWork(
        roomId,
        socket.id,
        async (): Promise<void> => {
          await ownership.releaseRemote(roomId, socket.id, clientIds);
        },
      ).catch((error: unknown): void => {
        logger.error(error);
      });
    }

    if (membership.awarenessClients.size > 0) {
      this.queueEvent({
        tenantId: membership.tenantId,
        incidentId: membership.incidentId,
        event: {
          kind: PostmortemDocumentEventKind.Awareness,
          update: writeAwarenessLeft(
            Array.from(membership.awarenessClients.entries()).map(
              ([clientId, clock]: [number, number]): {
                clientId: number;
                clock: number;
              } => {
                return { clientId: clientId, clock: clock };
              },
            ),
          ),
          exceptSocketId: socket.id,
        },
      });
    }

    return membership;
  }

  // ---- opening, editing, cursors ---------------------------------------------------

  /*
   * The incident's postmortem document for a page that holds `stateVector`
   * of it: what it is missing, and what the server holds - kept with the
   * page's place in the room, so what it sends back as it joins is told
   * from no edit without reading the stored document (#12174). Null when
   * the incident is gone.
   */
  @CaptureSpan()
  public static async openForPage(data: {
    incidentId: string;
    stateVector: Uint8Array;
  }): Promise<PostmortemDocumentOpening | null> {
    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(data.incidentId),
      });

    if (!opened) {
      return null;
    }

    let update: Uint8Array = opened.state;

    if (data.stateVector.byteLength > 0) {
      try {
        update = Y.diffUpdate(opened.state, data.stateVector);
      } catch {
        // A state vector that does not read: the page gets all of it.
        update = opened.state;
      }
    }

    const known: PostmortemDocumentKnownState = readKnownDocumentState(
      opened.state,
    );

    return {
      update: update,
      stateVector: known.stateVector,
      mergedUpdate: opened.mergedUpdate,
      known: known,
    };
  }

  /*
   * Keeps an edit a page made, sends it to the others in the room, and
   * writes the postmortem back once the edits settle. Throws what the
   * document service throws for an edit it does not keep.
   */
  @CaptureSpan()
  public static async applyEdit(data: {
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
    userId: string;
  }): Promise<void> {
    const kept: KeptPostmortemEdit =
      await IncidentPostmortemDocumentService.applyUpdate({
        incidentId: new ObjectID(data.membership.incidentId),
        update: data.update,
        userId: new ObjectID(data.userId),
        known: data.membership.known,
      });

    // The page's first edit since it joined is done with: the rest it made.
    data.membership.known = undefined;

    // Nothing new: nothing to hand the others, nothing to write back.
    if (!kept.isChanged) {
      return;
    }

    if (kept.isFoldDue) {
      this.foldEditLog(data.membership.incidentId);
    }

    this.queueEvent({
      tenantId: data.membership.tenantId,
      incidentId: data.membership.incidentId,
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: data.update,
        exceptSocketId: data.socketId,
      },
    });

    this.scheduleWriteBack(data.membership.incidentId);
  }

  /*
   * A page's cursor and presence: the clients it speaks for remembered, the
   * person on each set to who the page is, and sent to the others in the
   * room. Returns false for an update that is not an awareness update.
   */
  public static async applyAwareness(data: {
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
  }): Promise<boolean> {
    const read: Array<AwarenessEntry> | null = readAwarenessUpdate(data.update);

    if (!read) {
      return false;
    }

    if (read.length === 0 || this.removedMemberships.has(data.membership)) {
      return true;
    }

    const ownership: PostmortemAwarenessOwnershipStore =
      this.getAwarenessOwnership();

    return await this.enqueueAwarenessWork(
      data.membership.roomId,
      data.socketId,
      async (): Promise<boolean> => {
        if (this.removedMemberships.has(data.membership)) {
          return true;
        }

        // Only the clients this page speaks for: never another page's.
        const entries: Array<AwarenessEntry> = await ownership.claim(
          data.membership.roomId,
          data.socketId,
          read,
        );

        // The page left the room while its claim was on its way to Valkey.
        if (this.removedMemberships.has(data.membership)) {
          const claimedWhileLeaving: Array<number> = entries
            .filter((entry: AwarenessEntry): boolean => {
              return entry.state !== null;
            })
            .map((entry: AwarenessEntry): number => {
              return entry.clientId;
            });

          if (claimedWhileLeaving.length > 0) {
            await ownership.release(
              data.membership.roomId,
              data.socketId,
              claimedWhileLeaving,
            );
          }

          return true;
        }

        const keptIds: Set<number> = new Set<number>(
          entries.map((entry: AwarenessEntry): number => {
            return entry.clientId;
          }),
        );

        // Forget any client this page no longer owns so leaving does not drop the new owner's cursor.
        for (const entry of read) {
          if (!keptIds.has(entry.clientId)) {
            data.membership.awarenessClients.delete(entry.clientId);
          }
        }

        if (entries.length === 0) {
          return true;
        }

        for (const entry of entries) {
          if (entry.state === null) {
            data.membership.awarenessClients.delete(entry.clientId);
          } else {
            data.membership.awarenessClients.set(entry.clientId, entry.clock);
          }
        }

        this.queueEvent({
          tenantId: data.membership.tenantId,
          incidentId: data.membership.incidentId,
          event: {
            kind: PostmortemDocumentEventKind.Awareness,
            update: writeAwarenessUpdate(
              withAwarenessPerson(entries, data.membership.person),
            ),
            exceptSocketId: data.socketId,
          },
        });

        return true;
      },
    );
  }

  private static getAwarenessOwnership(): PostmortemAwarenessOwnershipStore {
    if (!this.awarenessOwnership) {
      this.awarenessOwnership = new PostmortemAwarenessOwnershipStore();
    }

    return this.awarenessOwnership;
  }

  private static enqueueAwarenessWork<T>(
    roomId: string,
    socketId: string,
    task: () => Promise<T>,
  ): Promise<T> {
    const key: string = `${roomId}|${socketId}`;
    const previous: Promise<void> | undefined =
      this.awarenessWorkQueue.get(key);

    const run: Promise<T> = previous
      ? previous
          .catch((): void => {
            // Prior awareness errors are already logged and never block later updates.
          })
          .then(task)
      : task();

    const tracked: Promise<void> = run
      .then(
        (): void => {
          return undefined;
        },
        (error: unknown): void => {
          logger.error(error);
        },
      )
      .finally((): void => {
        if (this.awarenessWorkQueue.get(key) === tracked) {
          this.awarenessWorkQueue.delete(key);
        }
      });

    this.awarenessWorkQueue.set(key, tracked);

    return run;
  }

  // Waits until every queued awareness claim or release finishes.
  public static async waitForAwarenessOperations(): Promise<void> {
    while (this.awarenessWorkQueue.size > 0) {
      await Promise.allSettled(Array.from(this.awarenessWorkQueue.values()));
    }
  }

  /*
   * A note written somewhere else - the API, a template, OneUptime AI -
   * merged into the incident's document, and sent to the pages editing it.
   * Nothing happens for an incident whose postmortem nobody opened yet: its
   * note is what its document will be made from.
   */
  @CaptureSpan()
  public static async onNoteWrittenElsewhere(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    note: string;
  }): Promise<void> {
    const update: Uint8Array | null =
      await IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({
        incidentId: data.incidentId,
        note: data.note,
      });

    if (update) {
      this.queueEvent({
        tenantId: data.projectId.toString(),
        incidentId: data.incidentId.toString(),
        event: {
          kind: PostmortemDocumentEventKind.Update,
          update: update,
          exceptSocketId: null,
        },
      });
    }
  }

  // ---- sending -----------------------------------------------------------------------

  /*
   * Holds an event for its room for DELIVERY_DELAY_MS, with the others that
   * arrive meanwhile: edits from one page merged into one, a page's cursor
   * only as it last was. While a delivery of the room's is on its way, the
   * event waits for it instead, and leaves with the next.
   */
  public static queueEvent(data: {
    tenantId: string;
    incidentId: string;
    event: PostmortemDocumentOutgoingEvent;
  }): void {
    const roomId: string = RealtimeUtil.getPostmortemDocumentRoomId(
      data.tenantId,
      data.incidentId,
    );

    let room: RoomDeliveries | undefined = this.roomDeliveries.get(roomId);

    if (!room) {
      room = {
        tenantId: normalizeRealtimeId(data.tenantId),
        incidentId: normalizeRealtimeId(data.incidentId),
        roomId: roomId,
        events: [],
        timer: null,
        sending: null,
      };

      this.roomDeliveries.set(roomId, room);
    }

    room.events = mergeOutgoingEvent(room.events, data.event);

    if (room.timer || room.sending) {
      return;
    }

    const held: RoomDeliveries = room;

    held.timer = setTimeout((): void => {
      held.timer = null;
      this.flush(roomId).catch((error: unknown): void => {
        logger.error(error, {
          projectId: held.tenantId,
        } as LogAttributes);
      });
    }, this.DELIVERY_DELAY_MS);

    this.unrefTimer(held.timer);
  }

  /*
   * Sends what a room is holding now - after the delivery on its way, if
   * one is - and what it is handed until it holds nothing more: one
   * delivery at a time per room (#12169). A delivery that fails is logged,
   * and the next one goes.
   */
  public static async flush(roomId: string): Promise<void> {
    const room: RoomDeliveries | undefined = this.roomDeliveries.get(roomId);

    if (!room) {
      return;
    }

    if (room.timer) {
      clearTimeout(room.timer);
      room.timer = null;
    }

    if (!room.sending) {
      if (room.events.length === 0) {
        this.forgetRoomIfIdle(room);
        return;
      }

      room.sending = this.sendHeldEvents(room);
    }

    await room.sending;
  }

  // Sends what every room is holding: for the tests, and a server stopping.
  public static async flushAll(): Promise<void> {
    await this.waitForAwarenessOperations();

    await Promise.all(
      Array.from(this.roomDeliveries.keys()).map(
        (roomId: string): Promise<void> => {
          return this.flush(roomId);
        },
      ),
    );
  }

  /*
   * The room's deliveries, one after another, each with everything held
   * when it leaves. Started only with events held, so it is on its way
   * before it can end.
   */
  private static async sendHeldEvents(room: RoomDeliveries): Promise<void> {
    try {
      while (room.events.length > 0) {
        const events: Array<PostmortemDocumentOutgoingEvent> = room.events;
        room.events = [];

        try {
          await Realtime.deliverPostmortemDocumentEvents({
            tenantId: room.tenantId,
            incidentId: room.incidentId,
            roomId: room.roomId,
            events: events,
          });
        } catch (error) {
          logger.error(error, { projectId: room.tenantId } as LogAttributes);
        }
      }
    } finally {
      room.sending = null;
      this.forgetRoomIfIdle(room);
    }
  }

  // A room with nothing held, waiting or on its way is forgotten.
  private static forgetRoomIfIdle(room: RoomDeliveries): void {
    if (
      room.events.length === 0 &&
      !room.timer &&
      !room.sending &&
      this.roomDeliveries.get(room.roomId) === room
    ) {
      this.roomDeliveries.delete(room.roomId);
    }
  }

  /*
   * Folds the document's edit log into its state, now and once at a time
   * per incident on this server, without holding up the edit that found
   * the log long (#12174).
   */
  public static foldEditLog(incidentId: string): void {
    const key: string = normalizeRealtimeId(incidentId);

    if (this.folding.has(key)) {
      return;
    }

    this.folding.add(key);

    IncidentPostmortemDocumentService.compact({
      incidentId: new ObjectID(key),
    })
      .catch((error: unknown): void => {
        logger.error(error);
      })
      .finally((): void => {
        this.folding.delete(key);
      });
  }

  // ---- settling ---------------------------------------------------------------------

  /*
   * Writes the postmortem back once its edits have been quiet for
   * POSTMORTEM_WRITE_BACK_QUIET_MS, or POSTMORTEM_WRITE_BACK_MAX_WAIT_MS
   * after the first of them however much typing goes on; then closes the
   * editing session once nobody has edited for its idle time.
   */
  public static scheduleWriteBack(incidentId: string): void {
    const key: string = normalizeRealtimeId(incidentId);
    const now: number = Date.now();
    const existing: WriteBackTimer | undefined = this.writeBackTimers.get(key);
    const firstScheduledAt: number = existing ? existing.firstScheduledAt : now;

    if (existing) {
      clearTimeout(existing.timer);
    }

    const delay: number = Math.max(
      0,
      Math.min(
        POSTMORTEM_WRITE_BACK_QUIET_MS,
        firstScheduledAt + POSTMORTEM_WRITE_BACK_MAX_WAIT_MS - now,
      ),
    );

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      this.writeBackTimers.delete(key);
      this.writeBack(key).catch((error: unknown): void => {
        logger.error(error);
      });
    }, delay);

    this.unrefTimer(timer);
    this.writeBackTimers.set(key, {
      timer: timer,
      firstScheduledAt: firstScheduledAt,
    });

    // The session closes after the last edit's idle time, unless another comes.
    const sessionTimer: ReturnType<typeof setTimeout> | undefined =
      this.sessionTimers.get(key);

    if (sessionTimer) {
      clearTimeout(sessionTimer);
    }

    const nextSessionTimer: ReturnType<typeof setTimeout> = setTimeout(
      (): void => {
        this.sessionTimers.delete(key);
        this.settle(new ObjectID(key)).catch((error: unknown): void => {
          logger.error(error);
        });
      },
      POSTMORTEM_EDITING_SESSION_IDLE_MS + 1000,
    );

    this.unrefTimer(nextSessionTimer);
    this.sessionTimers.set(key, nextSessionTimer);
  }

  // Writes the incident's postmortem back now, if it has edits to write.
  @CaptureSpan()
  public static async writeBack(incidentId: string): Promise<void> {
    const result: PostmortemWriteBack =
      await IncidentPostmortemDocumentService.writeBack({
        incidentId: new ObjectID(incidentId),
      });

    if (result.mergedUpdate) {
      const incident: Incident | null = await IncidentService.findOneById({
        id: new ObjectID(incidentId),
        select: { projectId: true },
        props: { isRoot: true },
      });

      if (incident?.projectId) {
        this.queueEvent({
          tenantId: incident.projectId.toString(),
          incidentId: incidentId,
          event: {
            kind: PostmortemDocumentEventKind.Update,
            update: result.mergedUpdate,
            exceptSocketId: null,
          },
        });
      }
    }
  }

  /*
   * Everything an editing session leaves to do, for an incident whose
   * edits stopped: written back, and - once nobody has edited for the
   * session's idle time - the session closed. Called by the timers above
   * and by the Workers' sweep (PostmortemDocument:Settle), for what an App
   * server that stopped left.
   */
  @CaptureSpan()
  public static async settle(incidentId: ObjectID): Promise<void> {
    await this.writeBack(incidentId.toString());

    const closed: ClosedPostmortemEditingSession | null =
      await IncidentPostmortemDocumentService.closeEditingSession({
        incidentId: incidentId,
        idleBefore: new Date(Date.now() - POSTMORTEM_EDITING_SESSION_IDLE_MS),
        mentionedUserIds: (state: Uint8Array): Array<string> => {
          return getMentionedIds(
            yDocToDocument(createYDocFromState(bytesToBase64(state))),
          );
        },
      });

    if (closed) {
      await this.onEditingSessionClosed(closed);
    }
  }

  /*
   * What an editing session leaves, once it closes:
   *
   *   - the people the postmortem mentions now that it did not before are
   *     told (PostmortemMentionNotifications), each as the person whose edit
   *     mentioned them, whatever else the session did (#13703);
   *   - a session that changed the postmortem says so once in the incident's
   *     feed and its channels, and is kept as a version (#12076).
   */
  private static async onEditingSessionClosed(
    closed: ClosedPostmortemEditingSession,
  ): Promise<void> {
    const mentionedBefore: Set<string> = new Set<string>(
      closed.mentionedUserIdsBefore,
    );
    const newlyMentioned: Array<string> = closed.mentionedUserIds.filter(
      (id: string): boolean => {
        return !mentionedBefore.has(id);
      },
    );

    /*
     * One message for each person who mentioned someone: theirs is the name
     * it gives, and they are never told of their own mention. One that
     * fails is logged, and the others are still sent.
     */
    for (const mentions of groupMentionsByAuthor({
      userIds: newlyMentioned,
      mentionedByUserIds: closed.mentionedByUserIds,
      editorUserIds: closed.editorUserIds,
    })) {
      try {
        await PostmortemMentionNotifications.notify({
          projectId: closed.projectId,
          incidentId: closed.incidentId,
          userIds: mentions.userIds,
          mentionedByUserId: mentions.mentionedByUserId,
          place: PostmortemMentionPlace.Postmortem,
          text: getMentionContext(closed.state, mentions.userIds),
        });
      } catch (error) {
        logger.error(error, {
          projectId: closed.projectId.toString(),
        } as LogAttributes);
      }
    }

    if (closed.markdown === closed.markdownBefore) {
      return;
    }

    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: closed.incidentId,
      projectId: closed.projectId,
      note: closed.markdown,
      userId: closed.lastEditedByUserId || undefined,
    });

    await IncidentPostmortemVersionService.keepEditingSessionVersion({
      projectId: closed.projectId,
      incidentId: closed.incidentId,
      markdown: closed.markdown,
      editorUserIds: closed.editorUserIds,
      lastEditedByUserId: closed.lastEditedByUserId,
    });
  }

  private static unrefTimer(timer: ReturnType<typeof setTimeout>): void {
    const unref: (() => void) | undefined = (
      timer as unknown as { unref?: () => void }
    ).unref;

    if (typeof unref === "function") {
      unref.call(timer);
    }
  }

  // Swaps the awareness ownership store: for the tests.
  public static setAwarenessOwnershipStoreForTests(
    store: PostmortemAwarenessOwnershipStore | null,
  ): void {
    this.awarenessOwnership?.reset();
    this.awarenessOwnership = store;
  }

  // Forgets every timer and held event: for the tests.
  public static resetForTests(): void {
    for (const room of this.roomDeliveries.values()) {
      if (room.timer) {
        clearTimeout(room.timer);
      }
    }

    for (const writeBack of this.writeBackTimers.values()) {
      clearTimeout(writeBack.timer);
    }

    for (const timer of this.sessionTimers.values()) {
      clearTimeout(timer);
    }

    this.roomDeliveries.clear();
    this.writeBackTimers.clear();
    this.sessionTimers.clear();
    this.folding.clear();
    this.awarenessOwnership?.reset();
    this.awarenessOwnership = null;
    this.awarenessWorkQueue.clear();
    this.removedMemberships = new WeakSet<PostmortemDocumentMembership>();
    this.memberships = new WeakMap<
      PostmortemDocumentSocket,
      Map<string, PostmortemDocumentMembership>
    >();
  }
}

// People a closed session newly mentions, all mentioned by one person.
export interface PostmortemMentionsByAuthor {
  // Who mentioned them; null when no one can be named.
  mentionedByUserId: ObjectID | null;
  userIds: Array<string>;
}

/*
 * The people a closed session newly mentions, by who mentioned them
 * (#13703): each as the person whose edit put the first mention of them
 * in, as the session's edits said - never simply who edited last, who may
 * have written something else, or nothing but what their page wrote again
 * as it took in someone else's edit.
 *
 * Someone no edit says who mentioned - an App server of the release before
 * kept the edit - was mentioned by the session's one editor when it had
 * one; when it had several, by no one named, so the message says
 * "Someone" rather than the name of an editor who may not have written
 * it. An edit is believed only of a person who edited in the session.
 *
 * The groups in the order their first person comes in `userIds`, and each
 * person in that order.
 */
export const groupMentionsByAuthor: (data: {
  userIds: Array<string>;
  mentionedByUserIds: Dictionary<string>;
  editorUserIds: Array<ObjectID>;
}) => Array<PostmortemMentionsByAuthor> = (data: {
  userIds: Array<string>;
  mentionedByUserIds: Dictionary<string>;
  editorUserIds: Array<ObjectID>;
}): Array<PostmortemMentionsByAuthor> => {
  const editors: Set<string> = new Set<string>(
    data.editorUserIds.map((id: ObjectID): string => {
      return id.toString().toLowerCase();
    }),
  );
  const soleEditor: string | null =
    editors.size === 1 ? Array.from(editors)[0]! : null;

  const groups: Map<string, PostmortemMentionsByAuthor> = new Map<
    string,
    PostmortemMentionsByAuthor
  >();

  for (const userId of data.userIds) {
    const said: string | undefined =
      data.mentionedByUserIds[userId.toLowerCase()];
    const author: string | null =
      said && editors.has(said.toLowerCase()) ? said.toLowerCase() : soleEditor;
    const key: string = author || "";

    let group: PostmortemMentionsByAuthor | undefined = groups.get(key);

    if (!group) {
      group = {
        mentionedByUserId: author ? new ObjectID(author) : null,
        userIds: [],
      };
      groups.set(key, group);
    }

    group.userIds.push(userId);
  }

  return Array.from(groups.values());
};

/*
 * The words around the first of the people mentioned: the block the
 * mention is in, as plain text, for the message that tells them.
 */
export const getMentionContext: (
  state: Uint8Array,
  userIds: Array<string>,
) => string = (state: Uint8Array, userIds: Array<string>): string => {
  const document: DocumentNode = yDocToDocument(
    createYDocFromState(bytesToBase64(state)),
  );
  const wanted: Set<string> = new Set<string>(
    userIds.map((id: string): string => {
      return id.toLowerCase();
    }),
  );

  for (const block of document.content || []) {
    const mentions: Array<string> = getMentionedIds({
      type: DocumentNodeType.Doc,
      content: [block],
    });

    if (
      mentions.some((id: string): boolean => {
        return wanted.has(id);
      })
    ) {
      return getDocumentPlainText(block);
    }
  }

  return "";
};

/*
 * The events a room holds, with one more: an edit from the page that sent
 * the last one is merged into it, and a page's cursor replaces the cursor
 * it sent before (an awareness update carries each client's whole state).
 */
export const mergeOutgoingEvent: (
  events: Array<PostmortemDocumentOutgoingEvent>,
  event: PostmortemDocumentOutgoingEvent,
) => Array<PostmortemDocumentOutgoingEvent> = (
  events: Array<PostmortemDocumentOutgoingEvent>,
  event: PostmortemDocumentOutgoingEvent,
): Array<PostmortemDocumentOutgoingEvent> => {
  const last: PostmortemDocumentOutgoingEvent | undefined =
    events[events.length - 1];

  if (
    last &&
    last.kind === PostmortemDocumentEventKind.Update &&
    event.kind === PostmortemDocumentEventKind.Update &&
    last.exceptSocketId === event.exceptSocketId
  ) {
    return [
      ...events.slice(0, -1),
      {
        ...last,
        update: Y.mergeUpdates([last.update, event.update]),
      },
    ];
  }

  if (event.kind === PostmortemDocumentEventKind.Awareness) {
    const newClients: Set<number> = new Set<number>(
      (readAwarenessUpdate(event.update) || []).map(
        (entry: AwarenessEntry): number => {
          return entry.clientId;
        },
      ),
    );

    // The same page's earlier cursor for the same clients is out of date.
    const kept: Array<PostmortemDocumentOutgoingEvent> = events.filter(
      (existing: PostmortemDocumentOutgoingEvent): boolean => {
        if (
          existing.kind !== PostmortemDocumentEventKind.Awareness ||
          existing.exceptSocketId !== event.exceptSocketId
        ) {
          return true;
        }

        const existingClients: Array<number> = (
          readAwarenessUpdate(existing.update) || []
        ).map((entry: AwarenessEntry): number => {
          return entry.clientId;
        });

        return !existingClients.every((clientId: number): boolean => {
          return newClients.has(clientId);
        });
      },
    );

    return [...kept, event];
  }

  return [...events, event];
};

/*
 * Realtime asks this of every page that opens a postmortem to write it
 * together; it cannot import it (see PostmortemDocumentRealtime).
 */
Realtime.setPostmortemDocuments(PostmortemCollaboration);
