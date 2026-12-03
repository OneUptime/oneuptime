import Redis, { ClientType } from "./Redis";
import OldestKeyMap from "../../Utils/OldestKeyMap";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import logger from "../Utils/Logger";
import {
  ClusterAdapterOptions,
  ClusterAdapterWithHeartbeat,
  ClusterMessage,
  ClusterResponse,
  MessageType,
  Offset,
  ServerId,
} from "socket.io-adapter";

/*
 * EVERY APP SERVER'S LIVE CONNECTIONS AS ONE (#8662).
 *
 * Each App process - an app pod, a worker pod, the telemetry writer, all
 * the same image - holds its own socket.io server, and a page's socket is
 * connected to one of them. A record written on one process used to be
 * heard only by the sockets that process held: with more than one replica,
 * or a worker opening the incident, the pages connected elsewhere heard
 * nothing until they were reloaded.
 *
 * This is socket.io's own cluster adapter (socket.io-adapter's
 * ClusterAdapterWithHeartbeat, which keeps the cluster's members by their
 * heartbeats, and asks them and waits for their answers) over a Valkey
 * channel: every process's socket.io server is a member, and can ask the
 * others which of their sockets listen to a room, and send to sockets they
 * hold. Who may hear what is still decided by Realtime, in one place, as
 * before (see Realtime.fetchListeningSockets).
 *
 * Only this transport is ours: a message is published on CHANNEL, which
 * every member listens to, and an answer on the asking member's own
 * channel. Messages are JSON - Realtime sends nothing else. A member whose
 * subscription is not working publishes nothing either, so the others
 * never count on it to answer, and a member that stops (a restart, a
 * crash) is let go: at once when it closes, and after heartbeatTimeout
 * when it goes without a word.
 */

// Where a member's messages to every member go.
export const SOCKET_IO_CLUSTER_CHANNEL: string = "oneuptime:realtime:cluster";

/*
 * Custom cluster message type carrying multiple fire-and-forget BROADCAST
 * payloads coalesced into a single Valkey publish (either per target ingress
 * pod or on the cluster channel). Outside socket.io-adapter's MessageType enum.
 */
export const BATCHED_BROADCAST_MESSAGE_TYPE: number = 100;

export type ClusterBusHandler = (channel: string, message: string) => void;

// How a member talks to the others: Valkey, or a bus of the tests' own.
export interface SocketIOClusterBus {
  publish(channel: string, message: string): Promise<void>;
  /*
   * Hears every message on `channels`; resolves once it does. Throws when
   * it cannot listen.
   */
  subscribe(
    channels: Array<string>,
    onMessage: ClusterBusHandler,
  ): Promise<void>;
  // Stops `onMessage` hearing `channels`.
  unsubscribe(
    channels: Array<string>,
    onMessage: ClusterBusHandler,
  ): Promise<void>;
  // Whether the subscription is working now.
  isListening(): boolean;
  // Called each time the subscription works again after it stopped.
  onListeningAgain(listener: () => void): void;
  /*
   * Optional ingress-member registry backed by Redis/Valkey so non-ingress
   * emitter-only pods can discover live ingress pods without subscribing to
   * the global broadcast/heartbeat channel.
   */
  registerIngressMember?: (
    channel: string,
    uid: ServerId,
    ttlSeconds: number,
  ) => Promise<void>;
  unregisterIngressMember?: (channel: string, uid: ServerId) => Promise<void>;
  getActiveIngressMembers?: (
    channel: string,
    maxAgeMs: number,
  ) => Promise<Array<ServerId> | null>;
}

/*
 * The members' heartbeats: a member that has published nothing for
 * HEARTBEAT_INTERVAL_MS says it is there, and one not heard of for
 * HEARTBEAT_TIMEOUT_MS is let go - and no longer waited for.
 */
export const HEARTBEAT_INTERVAL_MS: number = 2_000;
export const HEARTBEAT_TIMEOUT_MS: number = 6_000;

const EMITTER_UID: ServerId = "emitter";
const MAX_TRACKED_REMOTE_SOCKET_OWNERS: number = 50_000;
const REMOTE_SOCKET_OWNER_TTL_MS: number = 60_000;
const INGRESS_MEMBERS_CACHE_MS: number = 1_500;

type ExtendedClusterMessage = ClusterMessage & {
  emitterOnly?: boolean | undefined;
};

interface BatchedBroadcastMessage {
  uid: ServerId;
  nsp: string;
  type: number;
  data: {
    broadcasts: Array<Record<string, unknown>>;
  };
}

interface RemoteSocketOwnerEntry {
  uid: ServerId;
  recordedAtMs: number;
}

export interface SocketIOClusterOptions extends ClusterAdapterOptions {
  bus: SocketIOClusterBus;
  channel?: string | undefined;
  /*
   * Whether this server accepts browser sockets and should advertise itself as
   * a cluster peer (sending heartbeats and answering listener-discovery RPCs).
   * Non-ingress pods (Workers, TelemetryWriters) set this to false so they can
   * still emit model events and query ingress peers without subscribing to
   * the global broadcast/heartbeat channel or entering peers' ACK sets.
   */
  advertiseMember?: boolean | undefined;
}

export class SocketIOClusterAdapter extends ClusterAdapterWithHeartbeat {
  private readonly bus: SocketIOClusterBus;
  private readonly channel: string;
  private readonly responseChannel: string;
  private readonly advertiseMember: boolean;
  private readonly effectiveHeartbeatTimeoutMs: number;
  private subscribed: Promise<void> | null = null;
  private isClosed: boolean = false;
  private pendingBroadcasts: Array<Record<string, unknown>> = [];
  private broadcastFlushScheduled: boolean = false;
  private remoteSocketOwners: OldestKeyMap<string, RemoteSocketOwnerEntry> =
    new OldestKeyMap<string, RemoteSocketOwnerEntry>();
  private lastIngressSyncMs: number = 0;
  private readonly handler: ClusterBusHandler = (
    channel: string,
    message: string,
  ): void => {
    this.receive(channel, message);
  };

  public constructor(nsp: unknown, options: SocketIOClusterOptions) {
    const heartbeatTimeout: number =
      options.heartbeatTimeout ?? HEARTBEAT_TIMEOUT_MS;

    super(nsp, {
      heartbeatInterval: options.heartbeatInterval ?? HEARTBEAT_INTERVAL_MS,
      heartbeatTimeout: heartbeatTimeout,
    });

    this.bus = options.bus;
    this.channel = options.channel || SOCKET_IO_CLUSTER_CHANNEL;
    this.advertiseMember = options.advertiseMember !== false;
    this.effectiveHeartbeatTimeoutMs = heartbeatTimeout;
    this.responseChannel = SocketIOClusterAdapter.responseChannelOf(
      this.channel,
      this.uid,
    );

    /*
     * Listening again after Valkey came back: the others have let this
     * member go meanwhile, so it says it is there again.
     */
    this.bus.onListeningAgain((): void => {
      if (!this.isClosed) {
        this.registerIngressPresence();
        super.init();
      }
    });

    /*
     * socket.io (4.8) makes the adapter and never calls its init(): the
     * member joins the cluster itself. init() does it once, should a later
     * socket.io call it too.
     */
    void this.init();
  }

  // This member's id in the cluster.
  public getUid(): ServerId {
    return this.uid;
  }

  // Whether this member currently knows about another cluster member by uid.
  public hasPeer(uid: ServerId): boolean {
    const nodesMap: Map<ServerId, number> | undefined = (
      this as unknown as { nodesMap?: Map<ServerId, number> }
    ).nodesMap;

    return Boolean(nodesMap?.has(uid));
  }

  // The cluster channel name (used to namespace active-room presence keys).
  public getChannel(): string {
    return this.channel;
  }

  /*
   * Non-ingress pods only listen on their own private reply channel so
   * Valkey never fans out global heartbeats or broadcasts to 100+ workers.
   */
  private getSubscribedChannels(): Array<string> {
    return this.advertiseMember
      ? [this.channel, this.responseChannel]
      : [this.responseChannel];
  }

  private getIngressPresenceTtlSeconds(): number {
    return Math.max(
      15,
      Math.ceil((this.effectiveHeartbeatTimeoutMs * 3) / 1000),
    );
  }

  private registerIngressPresence(): void {
    if (!this.advertiseMember || !this.bus.registerIngressMember) {
      return;
    }

    void this.bus
      .registerIngressMember(
        this.channel,
        this.uid,
        this.getIngressPresenceTtlSeconds(),
      )
      .catch((err: unknown): void => {
        logger.debug(err);
      });
  }

  private async refreshIngressMembersFromBus(): Promise<void> {
    if (
      this.advertiseMember ||
      this.isClosed ||
      !this.bus.getActiveIngressMembers
    ) {
      return;
    }

    const now: number = Date.now();
    if (
      this.lastIngressSyncMs > 0 &&
      now - this.lastIngressSyncMs < INGRESS_MEMBERS_CACHE_MS
    ) {
      return;
    }

    try {
      const activeUids: Array<ServerId> | null =
        await this.bus.getActiveIngressMembers(
          this.channel,
          this.effectiveHeartbeatTimeoutMs * 2,
        );

      if (!activeUids) {
        return;
      }

      this.lastIngressSyncMs = now;
      const nodesMap: Map<ServerId, number> | undefined = (
        this as unknown as { nodesMap?: Map<ServerId, number> }
      ).nodesMap;

      if (!nodesMap) {
        return;
      }

      const activeSet: Set<ServerId> = new Set<ServerId>(activeUids);
      for (const existingUid of Array.from(nodesMap.keys())) {
        if (!activeSet.has(existingUid)) {
          nodesMap.delete(existingUid);
        }
      }

      for (const uid of activeUids) {
        if (uid && uid !== this.uid) {
          nodesMap.set(uid, now);
        }
      }
    } catch (err) {
      logger.debug(err);
    }
  }

  public override async serverCount(): Promise<number> {
    await this.refreshIngressMembersFromBus();
    return await super.serverCount();
  }

  public override async serverSideEmit(packet: Array<unknown>): Promise<void> {
    await this.refreshIngressMembersFromBus();
    await super.serverSideEmit(packet);
  }

  /*
   * Whether this member can talk to the others now: a member that cannot
   * hear them, or is closed, asks them nothing - its question would wait
   * for answers it cannot hear.
   */
  public canReachOthers(): boolean {
    return this.isMember();
  }

  /*
   * Joins the cluster once it hears it: the first heartbeat asks every
   * member to answer with theirs, and an answer can only be heard once
   * this member listens.
   */
  public override init(): Promise<void> {
    if (!this.subscribed) {
      this.subscribed = this.bus
        .subscribe(this.getSubscribedChannels(), this.handler)
        .then((): void => {
          if (!this.isClosed) {
            this.registerIngressPresence();
            super.init();
          }
        })
        .catch((err: unknown): void => {
          /*
           * Not listening: this member publishes nothing (doPublish), so no
           * member waits for it, and its sockets hear what is written here.
           * It joins once the bus works again (onListeningAgain).
           */
          logger.warn(
            "Realtime: could not join the other servers' live connections yet; until it does, only this server's pages hear what is written here.",
          );
          logger.debug(err);
        });
    }

    return this.subscribed;
  }

  public override close(): void {
    if (this.isClosed) {
      return;
    }

    // The others let this member go at once, rather than wait for it.
    super.close();
    this.isClosed = true;
    this.pendingBroadcasts = [];
    this.broadcastFlushScheduled = false;
    this.remoteSocketOwners.clear();

    if (this.advertiseMember && this.bus.unregisterIngressMember) {
      void this.bus
        .unregisterIngressMember(this.channel, this.uid)
        .catch((err: unknown): void => {
          logger.debug(err);
        });
    }

    this.bus
      .unsubscribe(this.getSubscribedChannels(), this.handler)
      .catch((err: unknown): void => {
        logger.debug(err);
      });
  }

  protected override doPublish(message: ClusterMessage): Promise<Offset> {
    if (!this.isMember()) {
      return Promise.resolve("");
    }

    if (
      this.advertiseMember &&
      (message.type === MessageType.HEARTBEAT ||
        message.type === MessageType.INITIAL_HEARTBEAT)
    ) {
      this.registerIngressPresence();
    }

    if (!this.advertiseMember) {
      if (
        message.type === MessageType.HEARTBEAT ||
        message.type === MessageType.ADAPTER_CLOSE
      ) {
        return Promise.resolve("");
      }

      if (
        message.type === MessageType.INITIAL_HEARTBEAT ||
        message.type === MessageType.SERVER_SIDE_EMIT
      ) {
        /*
         * Keep the emitter's real uid with emitterOnly: true so ingress pods
         * reply directly to this pod's private response channel without adding
         * it to their nodesMap or broadcasting to every other pod.
         */
        const tagged: ExtendedClusterMessage = {
          ...message,
          emitterOnly: true,
        };

        return this.bus
          .publish(this.channel, JSON.stringify(tagged))
          .then((): Offset => {
            return "";
          });
      }
    }

    if (message.type === MessageType.BROADCAST) {
      const dataRecord: Record<string, unknown> | undefined =
        message.data && typeof message.data === "object"
          ? (message.data as Record<string, unknown>)
          : undefined;

      // Coalesce fire-and-forget broadcasts (no ack requestId) in the same turn.
      if (dataRecord && dataRecord["requestId"] === undefined) {
        return this.enqueueBroadcastPublish(dataRecord);
      }

      if (!this.advertiseMember) {
        return this.bus
          .publish(
            this.channel,
            JSON.stringify({ ...message, uid: EMITTER_UID }),
          )
          .then((): Offset => {
            return "";
          });
      }
    }

    return this.bus
      .publish(this.channel, JSON.stringify(message))
      .then((): Offset => {
        return "";
      });
  }

  private enqueueBroadcastPublish(
    broadcastData: Record<string, unknown>,
  ): Promise<Offset> {
    const rooms: Array<string> =
      SocketIOClusterAdapter.extractBroadcastRooms(broadcastData);

    /*
     * Fast path: if every target room is a local socket connected to THIS
     * server, socket.io-adapter already delivered to them locally — skip
     * publishing to Valkey entirely.
     */
    if (
      rooms.length > 0 &&
      rooms.every((room: string): boolean => {
        return this.sids.has(room);
      })
    ) {
      return Promise.resolve("");
    }

    this.pendingBroadcasts.push(broadcastData);

    if (!this.broadcastFlushScheduled) {
      this.broadcastFlushScheduled = true;
      queueMicrotask((): void => {
        void this.flushPendingBroadcasts();
      });
    }

    return Promise.resolve("");
  }

  private async flushPendingBroadcasts(): Promise<void> {
    this.broadcastFlushScheduled = false;

    const batch: Array<Record<string, unknown>> =
      this.pendingBroadcasts.splice(0);

    if (!this.isMember() || batch.length === 0) {
      return;
    }

    const now: number = Date.now();
    const senderUid: ServerId = this.advertiseMember ? this.uid : EMITTER_UID;
    const nspName: string = this.nsp.name;
    const byTargetPod: Map<ServerId, Array<Record<string, unknown>>> = new Map<
      ServerId,
      Array<Record<string, unknown>>
    >();
    const globalBroadcasts: Array<Record<string, unknown>> = [];

    for (const item of batch) {
      const rooms: Array<string> =
        SocketIOClusterAdapter.extractBroadcastRooms(item);

      if (rooms.length === 0) {
        globalBroadcasts.push(item);
        continue;
      }

      const perPodRooms: Map<ServerId, Array<string>> = new Map<
        ServerId,
        Array<string>
      >();
      const unknownRooms: Array<string> = [];

      for (const room of rooms) {
        // Already delivered locally on this pod.
        if (this.sids.has(room)) {
          continue;
        }

        const owner: ServerId | null = this.getKnownSocketOwner(room, now);
        if (owner && owner !== this.uid) {
          let podRooms: Array<string> | undefined = perPodRooms.get(owner);
          if (!podRooms) {
            podRooms = [];
            perPodRooms.set(owner, podRooms);
          }
          podRooms.push(room);
        } else {
          unknownRooms.push(room);
        }
      }

      for (const [targetUid, podRooms] of perPodRooms) {
        let podBatch: Array<Record<string, unknown>> | undefined =
          byTargetPod.get(targetUid);
        if (!podBatch) {
          podBatch = [];
          byTargetPod.set(targetUid, podBatch);
        }
        podBatch.push(
          SocketIOClusterAdapter.cloneBroadcastDataWithRooms(item, podRooms),
        );
      }

      if (unknownRooms.length > 0) {
        globalBroadcasts.push(
          SocketIOClusterAdapter.cloneBroadcastDataWithRooms(
            item,
            unknownRooms,
          ),
        );
      }
    }

    const publishes: Array<Promise<void>> = [];

    for (const [targetUid, podItems] of byTargetPod) {
      const targetChannel: string = SocketIOClusterAdapter.responseChannelOf(
        this.channel,
        targetUid,
      );
      publishes.push(
        this.publishBroadcastGroup(targetChannel, senderUid, nspName, podItems),
      );
    }

    if (globalBroadcasts.length > 0) {
      publishes.push(
        this.publishBroadcastGroup(
          this.channel,
          senderUid,
          nspName,
          globalBroadcasts,
        ),
      );
    }

    try {
      await Promise.all(publishes);
    } catch (err) {
      logger.debug(err);
    }
  }

  private publishBroadcastGroup(
    targetChannel: string,
    senderUid: ServerId,
    nspName: string,
    items: Array<Record<string, unknown>>,
  ): Promise<void> {
    if (items.length === 1) {
      return this.bus.publish(
        targetChannel,
        JSON.stringify({
          uid: senderUid,
          nsp: nspName,
          type: MessageType.BROADCAST,
          data: items[0],
        }),
      );
    }

    const batched: BatchedBroadcastMessage = {
      uid: senderUid,
      nsp: nspName,
      type: BATCHED_BROADCAST_MESSAGE_TYPE,
      data: {
        broadcasts: items,
      },
    };

    return this.bus.publish(targetChannel, JSON.stringify(batched));
  }

  private static extractBroadcastRooms(
    broadcastData: Record<string, unknown>,
  ): Array<string> {
    const opts: unknown = broadcastData["opts"];
    if (!opts || typeof opts !== "object") {
      return [];
    }

    const rawRooms: unknown = (opts as Record<string, unknown>)["rooms"];
    if (Array.isArray(rawRooms)) {
      return rawRooms.filter((room: unknown): room is string => {
        return typeof room === "string" && room.length > 0;
      });
    }

    if (rawRooms instanceof Set) {
      return Array.from(rawRooms).filter((room: unknown): room is string => {
        return typeof room === "string" && room.length > 0;
      });
    }

    return [];
  }

  private static cloneBroadcastDataWithRooms(
    broadcastData: Record<string, unknown>,
    rooms: Array<string>,
  ): Record<string, unknown> {
    const opts: Record<string, unknown> =
      broadcastData["opts"] && typeof broadcastData["opts"] === "object"
        ? (broadcastData["opts"] as Record<string, unknown>)
        : {};

    return {
      ...broadcastData,
      opts: {
        ...opts,
        rooms: rooms,
      },
    };
  }

  private getKnownSocketOwner(socketId: string, now: number): ServerId | null {
    const entry: RemoteSocketOwnerEntry | undefined =
      this.remoteSocketOwners.get(socketId);

    if (!entry) {
      return null;
    }

    if (now - entry.recordedAtMs > REMOTE_SOCKET_OWNER_TTL_MS) {
      this.remoteSocketOwners.delete(socketId);
      return null;
    }

    return entry.uid;
  }

  private recordRemoteSocketOwners(
    ownerUid: ServerId,
    responseData: unknown,
  ): void {
    if (
      !ownerUid ||
      ownerUid === this.uid ||
      !responseData ||
      typeof responseData !== "object"
    ) {
      return;
    }

    const packet: unknown = (responseData as Record<string, unknown>)["packet"];
    if (!Array.isArray(packet)) {
      return;
    }

    const now: number = Date.now();
    for (const entry of packet) {
      if (!entry || typeof entry !== "object") {
        continue;
      }

      const id: unknown = (entry as Record<string, unknown>)["id"];
      if (typeof id !== "string" || id.length === 0) {
        continue;
      }

      if (
        this.remoteSocketOwners.size >= MAX_TRACKED_REMOTE_SOCKET_OWNERS &&
        !this.remoteSocketOwners.has(id)
      ) {
        const oldestKey: string | undefined =
          this.remoteSocketOwners.oldestKey();
        if (oldestKey) {
          this.remoteSocketOwners.delete(oldestKey);
        }
      }

      this.remoteSocketOwners.set(id, { uid: ownerUid, recordedAtMs: now });
    }
  }

  public override publish(
    message: Parameters<ClusterAdapterWithHeartbeat["publish"]>[0],
  ): void {
    super.publish(message);

    /*
     * ClusterAdapterWithHeartbeat.publish() schedules a private heartbeatTimer.
     * Emitter-only pods never advertise themselves as cluster peers, so cancel
     * the timer immediately rather than waking up every heartbeatInterval.
     */
    if (!this.advertiseMember) {
      const internal: {
        heartbeatTimer?: ReturnType<typeof setTimeout> | undefined;
      } = this as unknown as {
        heartbeatTimer?: ReturnType<typeof setTimeout> | undefined;
      };

      if (internal.heartbeatTimer) {
        clearTimeout(internal.heartbeatTimer);
        internal.heartbeatTimer = undefined;
      }
    }
  }

  protected override async doPublishResponse(
    requesterUid: ServerId,
    response: ClusterResponse,
  ): Promise<void> {
    if (!this.isMember()) {
      return;
    }

    await this.bus.publish(
      SocketIOClusterAdapter.responseChannelOf(this.channel, requesterUid),
      JSON.stringify(response),
    );
  }

  // Whether this member may speak: listening, and not closed.
  private isMember(): boolean {
    return !this.isClosed && this.bus.isListening();
  }

  private applyBatchedBroadcast(batched: BatchedBroadcastMessage): void {
    if (batched.uid === this.uid || batched.nsp !== this.nsp.name) {
      return;
    }

    const items: unknown = batched.data?.broadcasts;
    if (!Array.isArray(items)) {
      return;
    }

    for (const item of items) {
      if (!item || typeof item !== "object") {
        continue;
      }

      this.onMessage({
        uid: batched.uid,
        nsp: batched.nsp,
        type: MessageType.BROADCAST,
        data: item,
      } as unknown as ClusterMessage);
    }
  }

  private receive(channel: string, raw: string): void {
    if (this.isClosed) {
      return;
    }

    let message: unknown;

    try {
      message = JSON.parse(raw);
    } catch {
      logger.debug("Realtime: a cluster message that is not JSON is ignored.");
      return;
    }

    if (!message || typeof message !== "object") {
      return;
    }

    try {
      if (channel === this.responseChannel) {
        const directMessage: ExtendedClusterMessage =
          message as ExtendedClusterMessage;

        // Direct heartbeat reply to a non-ingress pod after INITIAL_HEARTBEAT.
        if (
          directMessage.type === MessageType.HEARTBEAT ||
          directMessage.type === MessageType.ADAPTER_CLOSE
        ) {
          this.onMessage(directMessage);
          return;
        }

        // Targeted single broadcast sent directly to this ingress pod.
        if (directMessage.type === MessageType.BROADCAST) {
          if (this.advertiseMember) {
            this.onMessage(directMessage);
          }
          return;
        }

        // Targeted coalesced batched broadcast sent directly to this ingress pod.
        if (
          (directMessage as unknown as BatchedBroadcastMessage).type ===
          BATCHED_BROADCAST_MESSAGE_TYPE
        ) {
          if (this.advertiseMember) {
            this.applyBatchedBroadcast(
              directMessage as unknown as BatchedBroadcastMessage,
            );
          }
          return;
        }

        const response: ClusterResponse = message as ClusterResponse;
        if (response.uid) {
          this.recordRemoteSocketOwners(response.uid, response.data);

          if (!this.advertiseMember && response.uid !== this.uid) {
            (
              this as unknown as { nodesMap?: Map<ServerId, number> }
            ).nodesMap?.set(response.uid, Date.now());
          }
        }

        this.onResponse(response);
        return;
      }

      const clusterMessage: ExtendedClusterMessage =
        message as ExtendedClusterMessage;

      /*
       * An emitter-only pod sent INITIAL_HEARTBEAT to discover ingress peers.
       * Reply directly on its private response channel without broadcasting on
       * the global channel or adding the emitter to our nodesMap.
       */
      if (
        clusterMessage.type === MessageType.INITIAL_HEARTBEAT &&
        clusterMessage.emitterOnly &&
        clusterMessage.uid
      ) {
        if (this.advertiseMember && this.isMember()) {
          void this.bus
            .publish(
              SocketIOClusterAdapter.responseChannelOf(
                this.channel,
                clusterMessage.uid,
              ),
              JSON.stringify({
                uid: this.uid,
                nsp: this.nsp.name,
                type: MessageType.HEARTBEAT,
              }),
            )
            .catch((err: unknown): void => {
              logger.debug(err);
            });
        }
        return;
      }

      // Non-ingress pods hold zero sockets and are not members of any peer's nodesMap.
      if (
        !this.advertiseMember &&
        clusterMessage.type === MessageType.SERVER_SIDE_EMIT
      ) {
        return;
      }

      if (
        (clusterMessage as unknown as BatchedBroadcastMessage).type ===
        BATCHED_BROADCAST_MESSAGE_TYPE
      ) {
        if (this.advertiseMember) {
          this.applyBatchedBroadcast(
            clusterMessage as unknown as BatchedBroadcastMessage,
          );
        }
        return;
      }

      this.onMessage(clusterMessage);

      /*
       * An emitter-only peer (Worker / TelemetryWriter) kept its real uid on
       * SERVER_SIDE_EMIT solely so ingress peers can reply on its response
       * channel. Remove it from nodesMap immediately so ingress peers never
       * wait for ACKs from it on their own broadcasts.
       */
      if (clusterMessage.emitterOnly && clusterMessage.uid) {
        (
          this as unknown as { nodesMap?: Map<ServerId, number> }
        ).nodesMap?.delete(clusterMessage.uid);
      }
    } catch (err) {
      logger.error("Realtime: a cluster message could not be handled.");
      logger.error(err);
    }
  }

  public static responseChannelOf(channel: string, uid: ServerId): string {
    return `${channel}#${uid}`;
  }
}

/*
 * The adapter socket.io makes for each namespace, as its `adapter` option
 * takes it: a constructor of one argument, the namespace.
 */
export type SocketIOAdapterConstructor = new (
  nsp: unknown,
) => SocketIOClusterAdapter;

export function createSocketIOClusterAdapter(
  options: SocketIOClusterOptions,
): SocketIOAdapterConstructor {
  return class extends SocketIOClusterAdapter {
    public constructor(nsp: unknown) {
      super(nsp, options);
    }
  };
}

/*
 * The members' bus on Valkey: published with the app's connection, heard
 * on a connection of its own (one in subscriber mode can do nothing else),
 * which the client subscribes again by itself after a reconnect.
 */
export class ValkeySocketIOClusterBus implements SocketIOClusterBus {
  private subscriber: ClientType | null = null;
  private handlers: Map<string, Set<ClusterBusHandler>> = new Map<
    string,
    Set<ClusterBusHandler>
  >();
  private listening: boolean = false;
  private hasListened: boolean = false;
  private listeningAgainListeners: Array<() => void> = [];
  private shutdownRegistered: boolean = false;

  public close(): void {
    this.listening = false;
    this.handlers.clear();

    if (this.subscriber) {
      try {
        this.subscriber.disconnect();
      } catch (err) {
        logger.debug(err);
      }
      this.subscriber = null;
    }
  }

  public async publish(channel: string, message: string): Promise<void> {
    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return;
    }

    await client.publish(channel, message);
  }

  public async subscribe(
    channels: Array<string>,
    onMessage: ClusterBusHandler,
  ): Promise<void> {
    const subscriber: ClientType = this.getSubscriber();

    for (const channel of channels) {
      const handlers: Set<ClusterBusHandler> =
        this.handlers.get(channel) || new Set<ClusterBusHandler>();
      handlers.add(onMessage);
      this.handlers.set(channel, handlers);
    }

    await subscriber.subscribe(...channels);

    this.listening = true;
    this.hasListened = true;
  }

  public async unsubscribe(
    channels: Array<string>,
    onMessage: ClusterBusHandler,
  ): Promise<void> {
    const unheard: Array<string> = [];

    for (const channel of channels) {
      const handlers: Set<ClusterBusHandler> | undefined =
        this.handlers.get(channel);

      handlers?.delete(onMessage);

      if (!handlers || handlers.size === 0) {
        this.handlers.delete(channel);
        unheard.push(channel);
      }
    }

    if (this.subscriber && unheard.length > 0) {
      await this.subscriber.unsubscribe(...unheard);
    }
  }

  public isListening(): boolean {
    return this.listening;
  }

  public onListeningAgain(listener: () => void): void {
    this.listeningAgainListeners.push(listener);
  }

  public async registerIngressMember(
    channel: string,
    uid: ServerId,
    ttlSeconds: number,
  ): Promise<void> {
    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return;
    }

    const key: string = `${channel}:ingress-members`;
    await client.hset(key, uid, Date.now().toString());
    await client.expire(key, ttlSeconds);
  }

  public async unregisterIngressMember(
    channel: string,
    uid: ServerId,
  ): Promise<void> {
    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return;
    }

    const key: string = `${channel}:ingress-members`;
    await client.hdel(key, uid);
  }

  public async getActiveIngressMembers(
    channel: string,
    maxAgeMs: number,
  ): Promise<Array<ServerId> | null> {
    const client: ClientType | null = Redis.getClient();
    if (!client) {
      return null;
    }

    const key: string = `${channel}:ingress-members`;
    const entries: Record<string, string> = await client.hgetall(key);
    const now: number = Date.now();
    const active: Array<ServerId> = [];

    for (const [uid, rawTs] of Object.entries(entries)) {
      const ts: number = Number(rawTs);
      if (Number.isFinite(ts) && now - ts <= maxAgeMs) {
        active.push(uid);
      }
    }

    return active;
  }

  private getSubscriber(): ClientType {
    if (this.subscriber) {
      return this.subscriber;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      throw new Error("Valkey is not connected.");
    }

    const subscriber: ClientType = client.duplicate();

    subscriber.on("error", (err: Error): void => {
      logger.debug(err);
    });

    subscriber.on("message", (channel: string, message: string): void => {
      for (const handler of Array.from(this.handlers.get(channel) || [])) {
        handler(channel, message);
      }
    });

    // Gone: nothing is published until it is back.
    subscriber.on("close", (): void => {
      this.listening = false;
    });

    // Back, and subscribed again by the client (autoResubscribe).
    subscriber.on("ready", (): void => {
      if (!this.hasListened || this.listening) {
        return;
      }

      this.listening = true;

      for (const listener of this.listeningAgainListeners) {
        try {
          listener();
        } catch (err) {
          logger.debug(err);
        }
      }
    });

    this.subscriber = subscriber;

    if (!this.shutdownRegistered) {
      this.shutdownRegistered = true;
      GracefulShutdown.registerHandler(
        "SocketIOClusterBus",
        ShutdownPriority.DataStores,
        (): Promise<void> => {
          this.close();
          return Promise.resolve();
        },
      );
    }

    return subscriber;
  }
}
