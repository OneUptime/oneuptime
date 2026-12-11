import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import { AwarenessEntry } from "./PostmortemAwareness";

/*
 * POSTMORTEM CURSOR OWNERSHIP ACROSS APP SERVERS (#12109).
 *
 * A page's Yjs awareness updates name the awareness client ids it speaks
 * for. Keeping who speaks for each (room, clientId) in Valkey ensures a
 * page connected to one App server cannot move or remove the cursor of a
 * page connected to another App server behind the cluster adapter:
 *
 *   - Claim: one atomic Lua script checks every entry in an update against
 *     Valkey, claiming unclaimed clients with a TTL, renewing claims this
 *     socket already holds, releasing claims this socket announces as left
 *     (state === null), and refusing clients another socket owns.
 *   - Release: when a socket leaves a room or disconnects, an owner-checked
 *     Lua script deletes only the keys that still name this socket, so a
 *     late release never revokes a newer owner's claim.
 *   - Liveness & crash safety: every claim has a TTL in Valkey, renewed on
 *     each awareness update and by a periodic refresh while the socket
 *     stays connected here. If an App server crashes abruptly without
 *     running disconnect handlers, its claims expire automatically.
 *   - Fallback: when Valkey is unavailable or returns an error, ownership
 *     falls back to this server's in-memory map so collaboration never
 *     breaks, and the refresh timer re-establishes claims once Valkey is
 *     reachable again.
 *
 * Every key for a room carries `{roomId}` as a hash tag so multi-key Lua
 * scripts for one room always map to the same hash slot in Redis/Valkey
 * Cluster as well as standalone and Sentinel deployments.
 */

export const POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX: string =
  "oneuptime:realtime:postmortem:awareness-claim";

/*
 * How long a claim survives in Valkey without an awareness update or
 * refresh: long enough to ride out background-tab throttling and brief
 * Valkey blips, short enough to clear promptly after a hard pod crash.
 */
export const POSTMORTEM_AWARENESS_CLAIM_TTL_MS: number = 60_000;

/*
 * How often live local claims are renewed in Valkey (one-third of the TTL,
 * giving three refresh attempts before expiry even when a page sends no
 * cursor updates).
 */
export const POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS: number = 20_000;

// Maximum keys sent in one Lua call when releasing or refreshing a room.
export const MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT: number = 200;

/*
 * Atomically checks and updates ownership for every entry in an awareness
 * update.
 *
 * KEYS[1..N]: claim key for each entry's (roomId, clientId).
 * ARGV[1]: socketId making the update.
 * ARGV[2]: TTL in milliseconds.
 * ARGV[2 + i]: "1" when entry i has state === null (leaving), "0" otherwise.
 *
 * Returns an array of N integers: 1 when entry i is allowed (claimed,
 * renewed, or released), 0 when another socket currently owns that client.
 */
export const CLAIM_AWARENESS_CLIENTS_SCRIPT: string = [
  "local socketId = ARGV[1]",
  "local ttlMs = tonumber(ARGV[2])",
  "local results = {}",
  "for i = 1, #KEYS do",
  "  local key = KEYS[i]",
  "  local isLeaving = ARGV[2 + i]",
  "  local speaker = redis.call('GET', key)",
  "  if speaker ~= false and speaker ~= socketId then",
  "    results[i] = 0",
  "  elseif isLeaving == '1' then",
  "    if speaker == socketId then",
  "      redis.call('DEL', key)",
  "    end",
  "    results[i] = 1",
  "  else",
  "    redis.call('SET', key, socketId, 'PX', ttlMs)",
  "    results[i] = 1",
  "  end",
  "end",
  "return results",
].join("\n");

/*
 * Owner-checked release on room leave or disconnect.
 *
 * KEYS[1..N]: claim keys for the clientIds this socket spoke for.
 * ARGV[1]: socketId releasing its claims.
 *
 * Deletes only keys still owned by socketId; returns the count deleted.
 */
export const RELEASE_AWARENESS_CLIENTS_SCRIPT: string = [
  "local socketId = ARGV[1]",
  "local released = 0",
  "for i = 1, #KEYS do",
  "  if redis.call('GET', KEYS[i]) == socketId then",
  "    redis.call('DEL', KEYS[i])",
  "    released = released + 1",
  "  end",
  "end",
  "return released",
].join("\n");

/*
 * Refreshes TTLs for live sockets on this server, and re-establishes claims
 * that disappeared (e.g. after a Valkey restart) when nobody else owns them.
 * Never overwrites a claim owned by another socket.
 *
 * KEYS[1..N]: claim keys in one room.
 * ARGV[1]: TTL in milliseconds.
 * ARGV[1 + i]: expected socketId for KEYS[i].
 *
 * Returns 1-based indices of keys currently owned by a different socket.
 */
export const REFRESH_AWARENESS_CLIENTS_SCRIPT: string = [
  "local ttlMs = tonumber(ARGV[1])",
  "local lost = {}",
  "for i = 1, #KEYS do",
  "  local expectedSocketId = ARGV[1 + i]",
  "  local current = redis.call('GET', KEYS[i])",
  "  if current == expectedSocketId then",
  "    redis.call('PEXPIRE', KEYS[i], ttlMs)",
  "  elseif current == false then",
  "    redis.call('SET', KEYS[i], expectedSocketId, 'PX', ttlMs)",
  "  else",
  "    lost[#lost + 1] = i",
  "  end",
  "end",
  "return lost",
].join("\n");

export interface AwarenessOwnershipRedisClient {
  eval(
    script: string,
    numkeys: number,
    ...args: Array<string>
  ): Promise<unknown>;
}

export interface PostmortemAwarenessOwnershipStoreOptions {
  // Returns a connected Valkey client, or null when Valkey is unavailable.
  getClient?: (() => AwarenessOwnershipRedisClient | null) | undefined;
  // Valkey key prefix; override in Valkey tests for isolation.
  keyPrefix?: string | undefined;
  // Claim TTL in milliseconds.
  ttlMs?: number | undefined;
  // Interval in milliseconds for renewing live local claims in Valkey.
  refreshIntervalMs?: number | undefined;
}

const getDefaultRedisClient: () => AwarenessOwnershipRedisClient | null =
  (): AwarenessOwnershipRedisClient | null => {
    if (!Redis.isConnected()) {
      return null;
    }

    const client: ClientType | null = Redis.getClient();

    return client || null;
  };

export class PostmortemAwarenessOwnershipStore {
  private readonly getClient: () => AwarenessOwnershipRedisClient | null;
  private readonly keyPrefix: string;
  private readonly ttlMs: number;
  private readonly refreshIntervalMs: number;

  // Claims held by sockets on THIS App server: roomId -> (clientId -> socketId).
  private localSpeakers: Map<string, Map<number, string>> = new Map<
    string,
    Map<number, string>
  >();

  // Keys currently inside an in-flight claim or release, skipped by refresh().
  private inFlightKeys: Map<string, number> = new Map<string, number>();

  private refreshTimer: ReturnType<typeof setInterval> | null = null;
  private isRefreshing: boolean = false;
  // Bumped on reset() so stale in-flight completions never mutate fresh state.
  private generation: number = 0;

  public constructor(options: PostmortemAwarenessOwnershipStoreOptions = {}) {
    this.getClient = options.getClient || getDefaultRedisClient;
    this.keyPrefix = options.keyPrefix || POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX;
    this.ttlMs = options.ttlMs ?? POSTMORTEM_AWARENESS_CLAIM_TTL_MS;
    this.refreshIntervalMs =
      options.refreshIntervalMs ??
      POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS;
  }

  public getClaimKey(roomId: string, clientId: number): string {
    return `${this.keyPrefix}:{${roomId}}:${clientId}`;
  }

  public getLocalSpeaker(roomId: string, clientId: number): string | undefined {
    return this.localSpeakers.get(roomId)?.get(clientId);
  }

  public hasActiveRefreshTimer(): boolean {
    return this.refreshTimer !== null;
  }

  /*
   * Filters `entries` to those `socketId` may speak for in `roomId`, claiming
   * or renewing them atomically in Valkey (or in memory when Valkey is
   * unavailable).
   */
  public async claim(
    roomId: string,
    socketId: string,
    entries: Array<AwarenessEntry>,
  ): Promise<Array<AwarenessEntry>> {
    if (entries.length === 0) {
      return [];
    }

    /*
     * Reject entries already claimed by another active socket on THIS server
     * before spending a Valkey round-trip.
     */
    const localRoom: Map<number, string> | undefined =
      this.localSpeakers.get(roomId);
    const candidates: Array<AwarenessEntry> = entries.filter(
      (entry: AwarenessEntry): boolean => {
        const localSpeaker: string | undefined = localRoom?.get(entry.clientId);

        return localSpeaker === undefined || localSpeaker === socketId;
      },
    );

    if (candidates.length === 0) {
      return [];
    }

    const client: AwarenessOwnershipRedisClient | null = this.getClient();

    if (!client) {
      return this.claimLocally(roomId, socketId, candidates);
    }

    const generationAtStart: number = this.generation;
    const keys: Array<string> = candidates.map(
      (entry: AwarenessEntry): string => {
        return this.getClaimKey(roomId, entry.clientId);
      },
    );
    const leaveFlags: Array<string> = candidates.map(
      (entry: AwarenessEntry): string => {
        return entry.state === null ? "1" : "0";
      },
    );

    this.markInFlight(keys);

    try {
      const rawResult: unknown = await client.eval(
        CLAIM_AWARENESS_CLIENTS_SCRIPT,
        keys.length,
        ...keys,
        socketId,
        String(this.ttlMs),
        ...leaveFlags,
      );

      if (!Array.isArray(rawResult) || rawResult.length !== candidates.length) {
        throw new Error(
          "Unexpected Valkey reply while claiming postmortem awareness clients.",
        );
      }

      if (this.generation !== generationAtStart) {
        return [];
      }

      const kept: Array<AwarenessEntry> = [];

      for (let index: number = 0; index < candidates.length; index++) {
        const entry: AwarenessEntry = candidates[index]!;
        const isAllowed: boolean = Number(rawResult[index]) === 1;

        if (isAllowed) {
          kept.push(entry);

          if (entry.state === null) {
            this.deleteLocalSpeakerIfOwned(roomId, entry.clientId, socketId);
          } else {
            this.setLocalSpeaker(roomId, entry.clientId, socketId);
          }
        } else {
          this.deleteLocalSpeakerIfOwned(roomId, entry.clientId, socketId);
        }
      }

      this.syncRefreshTimer();

      return kept;
    } catch (error) {
      logger.error(error);

      if (this.generation !== generationAtStart) {
        return [];
      }

      return this.claimLocally(roomId, socketId, candidates);
    } finally {
      this.unmarkInFlight(keys);
    }
  }

  /*
   * Synchronously drops this server's local ownership records for `clientIds`
   * owned by `socketId` in `roomId`.
   */
  public releaseLocal(
    roomId: string,
    socketId: string,
    clientIds: Array<number>,
  ): void {
    const speakers: Map<number, string> | undefined =
      this.localSpeakers.get(roomId);

    if (!speakers) {
      return;
    }

    for (const clientId of clientIds) {
      if (speakers.get(clientId) === socketId) {
        speakers.delete(clientId);
      }
    }

    if (speakers.size === 0) {
      this.localSpeakers.delete(roomId);
    }

    this.syncRefreshTimer();
  }

  /*
   * Deletes `clientIds` from Valkey only where they are still owned by
   * `socketId`. Never throws: disconnect cleanup must not reject unhandled,
   * and Valkey TTL bounds any key whose release failed during an outage.
   */
  public async releaseRemote(
    roomId: string,
    socketId: string,
    clientIds: Array<number>,
  ): Promise<void> {
    const uniqueClientIds: Array<number> = Array.from(new Set(clientIds));

    if (uniqueClientIds.length === 0) {
      return;
    }

    const client: AwarenessOwnershipRedisClient | null = this.getClient();

    if (!client) {
      return;
    }

    const allKeys: Array<string> = uniqueClientIds.map(
      (clientId: number): string => {
        return this.getClaimKey(roomId, clientId);
      },
    );

    this.markInFlight(allKeys);

    try {
      for (
        let offset: number = 0;
        offset < allKeys.length;
        offset += MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT
      ) {
        const batchKeys: Array<string> = allKeys.slice(
          offset,
          offset + MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT,
        );

        await client.eval(
          RELEASE_AWARENESS_CLIENTS_SCRIPT,
          batchKeys.length,
          ...batchKeys,
          socketId,
        );
      }
    } catch (error) {
      logger.error(error);
    } finally {
      this.unmarkInFlight(allKeys);
    }
  }

  // Releases both local and Valkey claims for `clientIds` owned by `socketId`.
  public async release(
    roomId: string,
    socketId: string,
    clientIds: Array<number>,
  ): Promise<void> {
    this.releaseLocal(roomId, socketId, clientIds);
    await this.releaseRemote(roomId, socketId, clientIds);
  }

  /*
   * Renews Valkey TTLs for every active local claim that is not currently
   * inside an in-flight claim/release, and re-establishes claims lost to a
   * Valkey restart when unclaimed. Drops local entries that another socket
   * has legitimately taken over in Valkey.
   */
  public async refresh(): Promise<void> {
    if (this.isRefreshing || this.localSpeakers.size === 0) {
      return;
    }

    const client: AwarenessOwnershipRedisClient | null = this.getClient();

    if (!client) {
      return;
    }

    this.isRefreshing = true;
    const generationAtStart: number = this.generation;

    try {
      for (const roomId of Array.from(this.localSpeakers.keys())) {
        if (this.generation !== generationAtStart) {
          return;
        }

        const speakers: Map<number, string> | undefined =
          this.localSpeakers.get(roomId);

        if (!speakers || speakers.size === 0) {
          continue;
        }

        const roomEntries: Array<[number, string]> = [];

        for (const [clientId, socketId] of speakers.entries()) {
          const key: string = this.getClaimKey(roomId, clientId);

          if (!this.inFlightKeys.has(key)) {
            roomEntries.push([clientId, socketId]);
          }
        }

        for (
          let offset: number = 0;
          offset < roomEntries.length;
          offset += MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT
        ) {
          if (this.generation !== generationAtStart) {
            return;
          }

          const batch: Array<[number, string]> = roomEntries
            .slice(offset, offset + MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT)
            .filter(([clientId, socketId]: [number, string]): boolean => {
              const key: string = this.getClaimKey(roomId, clientId);

              return (
                this.localSpeakers.get(roomId)?.get(clientId) === socketId &&
                !this.inFlightKeys.has(key)
              );
            });

          if (batch.length === 0) {
            continue;
          }
          const keys: Array<string> = batch.map(
            ([clientId]: [number, string]): string => {
              return this.getClaimKey(roomId, clientId);
            },
          );
          const expectedSocketIds: Array<string> = batch.map(
            ([, socketId]: [number, string]): string => {
              return socketId;
            },
          );

          const rawLost: unknown = await client.eval(
            REFRESH_AWARENESS_CLIENTS_SCRIPT,
            keys.length,
            ...keys,
            String(this.ttlMs),
            ...expectedSocketIds,
          );

          if (this.generation !== generationAtStart) {
            return;
          }

          if (Array.isArray(rawLost)) {
            for (const rawIndex of rawLost) {
              const index: number = Number(rawIndex) - 1;

              if (index >= 0 && index < batch.length) {
                const [clientId, socketId]: [number, string] = batch[index]!;
                const key: string = this.getClaimKey(roomId, clientId);

                if (!this.inFlightKeys.has(key)) {
                  this.deleteLocalSpeakerIfOwned(roomId, clientId, socketId);
                }
              }
            }
          }
        }
      }

      this.syncRefreshTimer();
    } catch (error) {
      logger.error(error);
    } finally {
      this.isRefreshing = false;
    }
  }

  public reset(): void {
    this.generation++;
    this.stopRefreshTimer();
    this.localSpeakers.clear();
    this.inFlightKeys.clear();
    this.isRefreshing = false;
  }

  private claimLocally(
    roomId: string,
    socketId: string,
    entries: Array<AwarenessEntry>,
  ): Array<AwarenessEntry> {
    const speakers: Map<number, string> =
      this.localSpeakers.get(roomId) || new Map<number, string>();

    const kept: Array<AwarenessEntry> = entries.filter(
      (entry: AwarenessEntry): boolean => {
        const speaker: string | undefined = speakers.get(entry.clientId);

        if (speaker !== undefined && speaker !== socketId) {
          return false;
        }

        if (entry.state === null) {
          speakers.delete(entry.clientId);
        } else {
          speakers.set(entry.clientId, socketId);
        }

        return true;
      },
    );

    if (speakers.size > 0) {
      this.localSpeakers.set(roomId, speakers);
    } else {
      this.localSpeakers.delete(roomId);
    }

    this.syncRefreshTimer();

    return kept;
  }

  private setLocalSpeaker(
    roomId: string,
    clientId: number,
    socketId: string,
  ): void {
    const speakers: Map<number, string> =
      this.localSpeakers.get(roomId) || new Map<number, string>();
    speakers.set(clientId, socketId);
    this.localSpeakers.set(roomId, speakers);
  }

  private deleteLocalSpeakerIfOwned(
    roomId: string,
    clientId: number,
    socketId: string,
  ): void {
    const speakers: Map<number, string> | undefined =
      this.localSpeakers.get(roomId);

    if (!speakers) {
      return;
    }

    if (speakers.get(clientId) === socketId) {
      speakers.delete(clientId);
    }

    if (speakers.size === 0) {
      this.localSpeakers.delete(roomId);
    }
  }

  private markInFlight(keys: Array<string>): void {
    for (const key of keys) {
      this.inFlightKeys.set(key, (this.inFlightKeys.get(key) || 0) + 1);
    }
  }

  private unmarkInFlight(keys: Array<string>): void {
    for (const key of keys) {
      const remaining: number = (this.inFlightKeys.get(key) || 0) - 1;

      if (remaining <= 0) {
        this.inFlightKeys.delete(key);
      } else {
        this.inFlightKeys.set(key, remaining);
      }
    }
  }

  private syncRefreshTimer(): void {
    if (this.localSpeakers.size === 0) {
      this.stopRefreshTimer();
      return;
    }

    if (this.refreshTimer || this.refreshIntervalMs <= 0) {
      return;
    }

    const timer: ReturnType<typeof setInterval> = setInterval((): void => {
      void this.refresh();
    }, this.refreshIntervalMs);

    const unref: (() => void) | undefined = (
      timer as unknown as { unref?: () => void }
    ).unref;

    if (typeof unref === "function") {
      unref.call(timer);
    }

    this.refreshTimer = timer;
  }

  private stopRefreshTimer(): void {
    if (this.refreshTimer) {
      clearInterval(this.refreshTimer);
      this.refreshTimer = null;
    }
  }
}

export default PostmortemAwarenessOwnershipStore;
