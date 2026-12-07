import OldestKeyMap from "../../Utils/OldestKeyMap";
import { buildNotificationSms } from "../../Utils/Sms/NotificationSms";
import crypto from "crypto";
import User from "../../Models/DatabaseModels/User";
import CreateBy from "../Types/Database/CreateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import ProjectReferencesService from "./ProjectReferencesService";
import ObjectID from "../../Types/ObjectID";
import Version from "../../Types/Version";
import Model, {
  ProbeConnectionStatus,
} from "../../Models/DatabaseModels/Probe";
import ProbeOwnerUser from "../../Models/DatabaseModels/ProbeOwnerUser";
import ProbeOwnerUserService from "./ProbeOwnerUserService";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import ProbeOwnerTeam from "../../Models/DatabaseModels/ProbeOwnerTeam";
import ProbeOwnerTeamService from "./ProbeOwnerTeamService";
import TeamMemberService from "./TeamMemberService";
import BadDataException from "../../Types/Exception/BadDataException";
import ProjectService from "./ProjectService";
import Dictionary from "../../Types/Dictionary";
import PartialEntity from "../../Types/Database/PartialEntity";
import { ProbeVersionReport } from "../../Types/Probe/ProbeReportedVersion";
import ProbeInterfaceAddressesUtil from "../../Types/Probe/ProbeInterfaceAddresses";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
} from "../../Types/Probe/ProbeDevicePollCapacity";
import SnmpTrapReceiverUtil, {
  SnmpTrapReceiverReport,
} from "../../Types/Probe/SnmpTrapReceiver";
import NetworkAddressBlockUtil from "../../Utils/NetworkTraffic/NetworkAddressBlock";
import OneUptimeDate from "../../Types/Date";
import UserNotificationSettingService from "./UserNotificationSettingService";
import SharedReads from "../Utils/SharedReads";
import NotificationSettingEventType from "../../Types/NotificationSetting/NotificationSettingEventType";
import logger, { LogAttributes } from "../Utils/Logger";
import { CallRequestMessage } from "../../Types/Call/CallRequest";
import { SMSMessage } from "../../Types/SMS/SMS";
import { EmailEnvelope } from "../../Types/Email/EmailMessage";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import DatabaseConfig from "../DatabaseConfig";
import URL from "../../Types/API/URL";
import UpdateBy from "../Types/Database/UpdateBy";
import MonitorService from "./MonitorService";
import ProbeStatusMonitorEvaluator from "../Utils/Monitor/ProbeStatusMonitorEvaluator";
import FileService from "./FileService";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import QueryHelper from "../Types/Database/QueryHelper";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import { IsBillingEnabled, isShippedSecretValue } from "../EnvironmentConfig";
import ShippedKeyTakeover from "../Utils/ShippedKeyTakeover";
import PresentedKey from "../Utils/PresentedKey/PresentedKey";
import TableColumnType from "../../Types/Database/TableColumnType";
import ComponentKeyWrite from "../Utils/ComponentKeyWrite";
import ProbeKeyRefusals from "../Utils/Probe/ProbeKeyRefusals";
import GlobalCache from "../Infrastructure/GlobalCache";
import SnmpTrapReceiverUsersGeneration from "../Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import { createWhatsAppMessageFromTemplate } from "../Utils/WhatsAppTemplateUtil";
import { WhatsAppMessagePayload } from "../../Types/WhatsApp/WhatsAppMessage";

/*
 * Cache namespace for the probe heartbeat throttle: a 30-second claim, taken
 * with SET NX, so at most one Postgres write of lastAlive happens per probe
 * per 30 seconds no matter how many requests the probe sends.
 *
 * Deliberately not "probe-last-alive". Releases before this claim kept each
 * probe's last heartbeat time under that name, with the cache's 30-day
 * default expiry. After an upgrade, such a leftover key held this claim for
 * up to 30 days, so no heartbeat was saved and every probe showed
 * Disconnected. A name no release has written cannot be held that way.
 */
const PROBE_LAST_ALIVE_CLAIM_NAMESPACE: string = "probe-heartbeat-claim";
const PROBE_LAST_ALIVE_THROTTLE_SECONDS: number = 30;
const PROBE_LAST_ALIVE_LOCAL_THROTTLE_MS: number = 10000;
const MAX_PROBE_LAST_ALIVE_LOCAL_THROTTLE_ENTRIES: number = 50000;

/*
 * Cache namespace for the addresses a probe last listed when it checked in
 * (#10429): probeId -> the text last written for it. A probe lists them in
 * every heartbeat, once a minute, and they rarely change, so a report the
 * cache already holds writes nothing. An entry lasts an hour at most, so a
 * column changed behind the cache's back is put right within the hour.
 */
const PROBE_INTERFACE_ADDRESSES_CACHE_NAMESPACE: string =
  "probe-interface-addresses";
const PROBE_INTERFACE_ADDRESSES_CACHE_TTL_IN_SECONDS: number = 60 * 60;

/*
 * Cache namespace for probe authentication: probeId → SHA-256 of the
 * probe's CURRENT key, written only after the key was verified against the
 * database. Lets the probe-auth middleware skip its per-request Probe
 * SELECT — the exact query that queues behind a starved connection pool and
 * stalls heartbeats. Entries are deleted whenever a probe's key changes or
 * the probe is deleted (see onUpdateSuccess / onDeleteSuccess below), and
 * the TTL bounds the exposure if that invalidation is ever missed.
 */
const PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE: string = "probe-auth-key-hash";
const PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS: number = 120;

/*
 * Revocation sentinel. Invalidation WRITES this value (with the normal TTL)
 * instead of deleting the key: a bare DELETE can be silently undone by an
 * in-flight verification that DB-checked the OLD key just before a rotation
 * committed and then re-cached it just after the delete ran. The sentinel —
 * combined with verifyProbeKey's write-only-if-unchanged re-read below —
 * makes the straggler skip its write, so invalidation wins the race. It can
 * never equal a real SHA-256 hex digest, so on the auth path it always
 * behaves as a cache miss.
 */
const PROBE_AUTH_KEY_REVOKED_SENTINEL: string = "revoked";

/*
 * Upper bound for a single Redis cache operation on the probe request path.
 * The ioredis client has no command timeout, so a stalled-but-open Redis
 * socket would otherwise hang the probe-auth middleware forever with no
 * error at all. Cache is an optimization here — on timeout we fall back to
 * the database, exactly as we do when Redis rejects.
 */
const PROBE_CACHE_OPERATION_TIMEOUT_IN_MS: number = 2000;

/*
 * What a probe's owners are told when it is behind on its network device
 * polls and that holds its devices' monitors back: while a probe is behind,
 * the devices waiting in its queue keep their monitors' last status rather
 * than being called offline (NetworkDeviceStalePoll), and its owners hear of
 * it once a spell (NetworkDeviceProbeBehindNotice), as "Probe status
 * changed": a probe's status is Connected, Disconnected or Behind.
 */
export interface ProbeDevicePollsBehind {
  // When the probe fell behind (ProbeBehindUtil.getDevicePollsBehindSince).
  behindSince: Date;
  // How far behind it is, in words ("21 minutes"), when known.
  behindBy?: string | undefined;
  // How many of its devices have gone their whole window without a poll.
  waitingDeviceCount: number;
  /*
   * How many devices it polls a minute, how many it needs to, and what to
   * set to keep up, when OneUptime can tell (ProbeDevicePollCapacity).
   */
  capacity?: ProbeDevicePollCapacity | undefined;
}

export class Service extends ProjectReferencesService<Model> {
  /*
   * Short process-local memo (10s) of recently throttled probe IDs so rapid
   * requests from the same probe skip even the Redis SET NX round-trip.
   */
  private lastAliveLocalThrottleUntilMs: OldestKeyMap<string, number> =
    new OldestKeyMap();

  public constructor() {
    super(Model);
  }

  public clearLastAliveLocalThrottle(): void {
    this.lastAliveLocalThrottleUntilMs.clear();
  }

  private isLocallyThrottledForLastAlive(
    probeIdKey: string,
    nowMs: number,
  ): boolean {
    const expiresAtMs: number | undefined =
      this.lastAliveLocalThrottleUntilMs.get(probeIdKey);

    if (expiresAtMs === undefined) {
      return false;
    }

    if (nowMs < expiresAtMs) {
      return true;
    }

    this.lastAliveLocalThrottleUntilMs.delete(probeIdKey);
    return false;
  }

  private setLocalLastAliveThrottle(probeIdKey: string, nowMs: number): void {
    if (
      !this.lastAliveLocalThrottleUntilMs.has(probeIdKey) &&
      this.lastAliveLocalThrottleUntilMs.size >=
        MAX_PROBE_LAST_ALIVE_LOCAL_THROTTLE_ENTRIES
    ) {
      for (const [key, expiresAtMs] of this.lastAliveLocalThrottleUntilMs) {
        if (nowMs >= expiresAtMs) {
          this.lastAliveLocalThrottleUntilMs.delete(key);
        }
      }

      if (
        this.lastAliveLocalThrottleUntilMs.size >=
        MAX_PROBE_LAST_ALIVE_LOCAL_THROTTLE_ENTRIES
      ) {
        const oldestKey: string | undefined =
          this.lastAliveLocalThrottleUntilMs.oldestKey();

        if (oldestKey !== undefined) {
          this.lastAliveLocalThrottleUntilMs.delete(oldestKey);
        }
      }
    }

    this.lastAliveLocalThrottleUntilMs.set(
      probeIdKey,
      nowMs + PROBE_LAST_ALIVE_LOCAL_THROTTLE_MS,
    );
  }

  /*
   * Bounds a cache operation in time. Promise.race subscribes to both
   * promises, so a late settlement of the losing cache operation is
   * observed and can never surface as an unhandled rejection.
   */
  private async boundedCacheOperation<T>(
    operationName: string,
    operation: Promise<T>,
  ): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timeout: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (err: Error) => void) => {
        timer = setTimeout(() => {
          reject(
            new Error(
              `${operationName} timed out after ${PROBE_CACHE_OPERATION_TIMEOUT_IN_MS}ms`,
            ),
          );
        }, PROBE_CACHE_OPERATION_TIMEOUT_IN_MS);
      },
    );

    try {
      return await Promise.race([operation, timeout]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  public hashProbeKey(probeKey: string): string {
    return crypto.createHash("sha256").update(probeKey).digest("hex");
  }

  /*
   * Whether a cached key digest is the presented key's, compared in constant
   * time, as the key itself is compared with the database's (#10222): how
   * long a comparison takes says nothing of how much of a digest matched.
   * The revocation sentinel, or anything else that is no digest, is not the
   * same length, and never matches.
   */
  public isSameKeyHash(cached: string, presented: string): boolean {
    const cachedBytes: Buffer = Buffer.from(cached, "utf8");
    const presentedBytes: Buffer = Buffer.from(presented, "utf8");

    if (cachedBytes.length !== presentedBytes.length) {
      return false;
    }

    return crypto.timingSafeEqual(cachedBytes, presentedBytes);
  }

  /*
   * The auth cache entry of a probe: one per probe, whatever case its id is
   * written in. Postgres reads a uuid in any case, so a probe authenticates
   * with its id upper-cased too - and an entry per spelling would be one
   * that rotating or deleting the probe (which writes the revocation
   * sentinel under the id as stored, lower-cased) never reaches.
   */
  private getAuthCacheKey(probeId: ObjectID): string {
    return probeId.toString().toLowerCase();
  }

  /*
   * Verifies a probeId/probeKey pair, serving repeat verifications from
   * cache. This runs on EVERY authenticated probe request (heartbeats,
   * monitor list fetches, result ingest), so it must stay responsive even
   * when the Postgres pool is saturated — which is exactly when the
   * heartbeat matters most: if this check queues behind a starved pool, the
   * probe's lastAlive goes stale and a healthy probe gets flagged
   * Disconnected.
   *
   * Security invariants:
   * - The cache stores only a SHA-256 hash of the key, never the key.
   * - A cache entry is only ever written from a value that was JUST
   *   verified against the database.
   * - A cache mismatch falls through to the database, so a rotated key
   *   works immediately.
   * - Rotating or deleting a probe overwrites its cache entry cluster-wide
   *   with the revocation sentinel (GlobalCache is Redis-backed), and the
   *   write below is write-only-if-unchanged so an in-flight verification
   *   straddling the rotation cannot resurrect the old hash. The TTL caps
   *   the stale window if the invalidation write itself fails: a REVOKED
   *   key can then still authenticate for at most
   *   PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS.
   * - A probe has one entry, whatever case its id arrives in
   *   (getAuthCacheKey), so that sentinel is the entry every spelling of
   *   the id reads.
   * - Any cache failure (Redis down, slow, timeout) falls back to the
   *   database check — never open.
   */
  public async verifyProbeKey(data: {
    probeId: ObjectID;
    probeKey: string;
  }): Promise<boolean> {
    if (!data.probeId) {
      throw new BadDataException("probeId is required");
    }

    if (!data.probeKey) {
      throw new BadDataException("probeKey is required");
    }

    /*
     * A key this repository ships never authenticates a probe: a probe
     * whose key is unset, "secret" or a config.example.env placeholder
     * (EnvironmentConfig.isShippedSecretValue) is refused, whether or not a
     * row with that key exists. This is the one check every authenticated
     * probe request passes through, so the rule holds on every probe-ingest
     * route at once. A real probe's key is a long random value
     * (ObjectID.generate on create, REGISTER_PROBE_KEY-gated registration,
     * or the Helm/Compose generated GLOBAL_PROBE_n_KEY), never a shipped
     * value, so this never refuses one.
     */
    if (isShippedSecretValue(data.probeKey)) {
      return false;
    }

    const presentedKeyHash: string = this.hashProbeKey(data.probeKey);

    const cacheKey: string = this.getAuthCacheKey(data.probeId);

    try {
      const cachedKeyHash: string | null = await this.boundedCacheOperation(
        "Probe auth cache read",
        GlobalCache.getString(PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE, cacheKey),
      );

      if (
        cachedKeyHash &&
        this.isSameKeyHash(cachedKeyHash, presentedKeyHash)
      ) {
        return true;
      }
    } catch (err) {
      logger.error("Error in reading probe auth cache", {
        probeId: data.probeId?.toString(),
      } as LogAttributes);
      logger.error(err, {
        probeId: data.probeId?.toString(),
      } as LogAttributes);
    }

    /*
     * Cache miss, mismatch (e.g. key rotated), or cache failure: ask the DB.
     * The key is kept encrypted (#9012), so the probe is read by its id and
     * its key compared with the one presented, in constant time.
     */
    const probe: Model | null = await this.findOneByPresentedKey({
      column: "key",
      presentedKey: data.probeKey,
      query: {
        _id: data.probeId.toString(),
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!probe) {
      return false;
    }

    try {
      /*
       * Write-only-if-unchanged: re-read the entry right before writing and
       * skip the write when someone else changed it since our first read.
       * The DB verification above can straddle a key rotation — its SELECT
       * resolves against the pre-rotation row, the rotation commits and
       * invalidates, and an unconditional write here would then re-cache
       * the just-revoked key for a fresh TTL. Seeing the revocation
       * sentinel (or any other concurrent write) means skip: the DB check
       * stays the source of truth and caching resumes once the entry
       * expires. The remaining race window is the microseconds between
       * this re-read and the write — down from the full DB round-trip.
       */
      const currentCacheValue: string | null = await this.boundedCacheOperation(
        "Probe auth cache pre-write read",
        GlobalCache.getString(PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE, cacheKey),
      );

      if (
        currentCacheValue === null ||
        currentCacheValue === presentedKeyHash
      ) {
        await this.boundedCacheOperation(
          "Probe auth cache write",
          GlobalCache.setString(
            PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE,
            cacheKey,
            presentedKeyHash,
            {
              expiresInSeconds: PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS,
            },
          ),
        );
      }
    } catch (err) {
      // Next request re-verifies against the DB. Nothing is broken.
      logger.error("Error in writing probe auth cache", {
        probeId: data.probeId?.toString(),
      } as LogAttributes);
      logger.error(err, {
        probeId: data.probeId?.toString(),
      } as LogAttributes);
    }

    return true;
  }

  /*
   * The global probe that holds this key, or null: what a global probe's
   * registration finds itself by (Telemetry/API/ProbeIngest/Register). A
   * probe's key is kept encrypted (#9012), which no query can find by its
   * value, so each global probe's key is compared with the one presented,
   * in constant time - an installation has a handful of global probes.
   */
  @CaptureSpan()
  public async findGlobalProbeByKey(probeKey: string): Promise<Model | null> {
    const globalProbes: Array<Model> = await this.findBy({
      query: {
        isGlobalProbe: true,
      },
      select: {
        _id: true,
        key: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    let found: Model | null = null;

    // Every key compared, the first one that matches kept: no early exit.
    for (const globalProbe of globalProbes) {
      const isMatch: boolean = PresentedKey.matches({
        presented: probeKey,
        stored: globalProbe.key,
        columnType: TableColumnType.ShortText,
      });

      if (isMatch && !found) {
        found = globalProbe;
      }
    }

    if (found) {
      delete found.key;
    }

    return found;
  }

  /*
   * Whether a probe with this id exists. Asked only for a key that did not
   * match it, so that a wrong key is counted only for a probe there is
   * (WrongComponentKeyLimit): an id no probe has can never be let in,
   * whatever key comes with it.
   */
  public async hasProbeWithId(probeId: ObjectID): Promise<boolean> {
    const probe: Model | null = await this.findOneBy({
      query: {
        _id: probeId.toString(),
      },
      select: {
        _id: true,
      },
      props: {
        isRoot: true,
      },
    });

    return Boolean(probe);
  }

  /*
   * The global probe a probe registering under a key no global probe holds
   * takes over (Telemetry/API/ProbeIngest/Register), or null: among the
   * global probes of its name, the one that already holds the key, else the
   * one whose key is a value this repository ships (ShippedKeyTakeover). That
   * is a bundled probe that ran on the config.example.env key and came back
   * under the random key npm start gave it: it keeps its id, so the monitors
   * assigned to it keep running. A global probe whose key is the
   * installation's own is never taken over by its name.
   */
  @CaptureSpan()
  public async findGlobalProbeToTakeOver(data: {
    name: string;
    presentedKey: string;
  }): Promise<Model | null> {
    const sameNamedGlobalProbes: Array<Model> = await this.findBy({
      query: {
        name: data.name,
        isGlobalProbe: true,
      },
      select: {
        _id: true,
        key: true,
        lastAlive: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return ShippedKeyTakeover.pickRowToTakeOver({
      rows: sameNamedGlobalProbes,
      presentedKey: data.presentedKey,
    });
  }

  /*
   * Replaces cached auth entries with the revocation sentinel so a rotated
   * key stops working everywhere immediately (the cache is Redis-backed and
   * shared by all pods). A sentinel WRITE rather than a delete: a deleted
   * key can be silently re-created by an in-flight verification that
   * DB-checked the old key just before the rotation committed, whereas the
   * sentinel makes that straggler's write-only-if-unchanged check fail.
   * Errors are logged loudly but not thrown: the entries also expire via
   * TTL, and failing the surrounding update/delete over a cache hiccup
   * would be worse than a bounded stale window.
   */
  public async invalidateProbeAuthCache(
    probeIds: Array<ObjectID>,
  ): Promise<void> {
    for (const probeId of probeIds) {
      try {
        await this.boundedCacheOperation(
          "Probe auth cache invalidation",
          GlobalCache.setString(
            PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE,
            this.getAuthCacheKey(probeId),
            PROBE_AUTH_KEY_REVOKED_SENTINEL,
            {
              expiresInSeconds: PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS,
            },
          ),
        );
      } catch (err) {
        logger.error(
          `CRITICAL: failed to invalidate probe auth cache for probe ${probeId.toString()} — a rotated/revoked probe key may keep authenticating for up to ${PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS}s`,
          { probeId: probeId?.toString() } as LogAttributes,
        );
        logger.error(err, { probeId: probeId?.toString() } as LogAttributes);
      }
    }
  }

  public async shouldSaveLastAlive(probeId: ObjectID): Promise<boolean> {
    const probeIdKey: string = probeId.toString();
    const nowMs: number = Date.now();

    if (this.isLocallyThrottledForLastAlive(probeIdKey, nowMs)) {
      return false;
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    try {
      /*
       * Atomic SET ... EX 30 NX: exactly one concurrent caller across all
       * pods claims the 30-second window, preventing UPDATE "Probe" lock
       * convoys when several requests from the same probe arrive at once.
       */
      const acquired: boolean = await this.boundedCacheOperation(
        "Probe last-alive atomic throttle claim",
        GlobalCache.setStringIfNotExists(
          PROBE_LAST_ALIVE_CLAIM_NAMESPACE,
          probeIdKey,
          OneUptimeDate.toString(now),
          {
            expiresInSeconds: PROBE_LAST_ALIVE_THROTTLE_SECONDS,
          },
        ),
      );

      this.setLocalLastAliveThrottle(probeIdKey, nowMs);

      return acquired;
    } catch (err) {
      // failed to hit the cache, so we will hit the database
      logger.error("Error in getting last alive from cache", {
        probeId: probeId?.toString(),
      } as LogAttributes);
      logger.error(err, { probeId: probeId?.toString() } as LogAttributes);
    }

    return true;
  }

  public async updateLastAlive(
    probeId: ObjectID,
    /*
     * What the request says of the release the probe runs
     * (ProbeReportedVersionUtil.readFromRequest), kept in the same write:
     * a request that says nothing of it leaves the kept release alone.
     */
    versionReport?: ProbeVersionReport | undefined,
    /*
     * The address the request came from, as the server sees it
     * (ClientIp.resolveClientIp): the probe's egress address, which the
     * blocklist never blocks (#10338). Kept in the same write; a request
     * whose address cannot be read leaves the kept one alone.
     */
    egressIpAddress?: string | undefined,
  ): Promise<void> {
    if (!probeId) {
      throw new BadDataException("probeId is required");
    }

    const shouldSaveLastAlive: boolean =
      await this.shouldSaveLastAlive(probeId);

    if (!shouldSaveLastAlive) {
      return;
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    const data: PartialEntity<Model> = {
      lastAlive: now,
    };

    /*
     * The release rides along with the liveness stamp (issue #9759): one
     * statement, at most once per probe per 30 seconds. Nothing kept for a
     * probe that says no release: it is older than the first that says one.
     */
    if (versionReport?.isReported) {
      (data as Dictionary<unknown>)["reportedVersion"] = versionReport.version;
    }

    // Written the one way blocks are, so a block of it is refused however it was spelled.
    const egressAddress: string | null = egressIpAddress
      ? NetworkAddressBlockUtil.canonicalAddress(egressIpAddress)
      : null;

    if (egressAddress) {
      (data as Dictionary<unknown>)["egressIpAddress"] = egressAddress;
    }

    /*
     * Heartbeat write: a single-statement UPDATE with no hooks and no
     * `version` bump. This fires from the probe-auth middleware on every
     * authenticated probe request, so it must not head the hot-row Postgres
     * lock convoy the full updateOneById pipeline causes. A lastAlive-only
     * write never sets connectionStatus, so the connection-status-change
     * hooks (onBeforeUpdate/onUpdateSuccess) are inert here. See
     * ServiceService.updateLastSeen.
     */
    try {
      await this.updateColumnsByIdWithoutHooks({
        id: probeId,
        data: data,
      });
    } catch (err) {
      /*
       * The 30s throttle stamp was written BEFORE this write was attempted
       * (shouldSaveLastAlive sets it — deliberately, as dogpile
       * protection). If we leave it in place after a FAILED write, every
       * request for the next 30 seconds silently skips the retry, lastAlive
       * quietly crosses the connection-status worker's staleness threshold,
       * and a healthy probe gets flagged Disconnected. Clear the stamp so
       * the very next request retries the write.
       */
      await this.clearLastAliveThrottle(probeId);
      throw err;
    }
  }

  /*
   * Keeps the addresses on a probe's own network interfaces, as its check-in
   * listed them (#10429; Types/Probe/ProbeInterfaceAddresses): Security
   * Events knows the probe's own polls and checks in the project's flows by
   * them, and the blocklist never blocks them.
   *
   * A probe lists them in every heartbeat, so a report this server already
   * wrote - the cache says so - writes nothing. Otherwise one statement with
   * no hooks, as the liveness stamp is: only a project's own probe keeps
   * them (a global probe's interfaces are OneUptime's own network, which a
   * project's flows never see), so the write is held to a probe that is not
   * global, with no read before it. Returns whether it wrote.
   */
  @CaptureSpan()
  public async recordInterfaceAddresses(data: {
    probeId: ObjectID;
    addresses: Array<string>;
  }): Promise<boolean> {
    if (!data.probeId) {
      throw new BadDataException(
        "Interface addresses are kept for the probe that reported them: send its probe ID with them.",
      );
    }

    const text: string = ProbeInterfaceAddressesUtil.toText(data.addresses);
    const cacheKey: string = data.probeId.toString();

    try {
      const written: string | null = await this.boundedCacheOperation(
        "Probe interface addresses cache read",
        GlobalCache.getString(
          PROBE_INTERFACE_ADDRESSES_CACHE_NAMESPACE,
          cacheKey,
        ),
      );

      if (written !== null && written === text) {
        return false;
      }
    } catch (err) {
      // The cache is an optimization: without it the write goes ahead.
      logger.debug(
        "Error in reading a probe's interface addresses from cache",
        {
          probeId: cacheKey,
        } as LogAttributes,
      );
      logger.debug(err, { probeId: cacheKey } as LogAttributes);
    }

    await this.updateColumnsByIdWithoutHooks({
      id: data.probeId,
      data: {
        interfaceIpAddresses: (text || null) as unknown as string,
      },
      expectedData: { isGlobalProbe: false },
    });

    try {
      await this.boundedCacheOperation(
        "Probe interface addresses cache write",
        GlobalCache.setString(
          PROBE_INTERFACE_ADDRESSES_CACHE_NAMESPACE,
          cacheKey,
          text,
          { expiresInSeconds: PROBE_INTERFACE_ADDRESSES_CACHE_TTL_IN_SECONDS },
        ),
      );
    } catch (err) {
      // The next report writes again, which is all a lost entry costs.
      logger.debug("Error in caching a probe's interface addresses", {
        probeId: cacheKey,
      } as LogAttributes);
      logger.debug(err, { probeId: cacheKey } as LogAttributes);
    }

    return true;
  }

  /*
   * Keeps what a probe last said about its SNMP trap receiver (#11005;
   * Types/Probe/SnmpTrapReceiver), already sanitized by the route. A probe
   * reports every thirty seconds, so one statement that writes only when
   * what is kept changed:
   *
   *   - a project's own probe keeps the report whole: its engine ID, its
   *     users count and the SNMPv3 traps it refused, all its project's own;
   *   - a global probe keeps only what belongs to no project (#11173,
   *     SnmpTrapReceiverUtil.toSharedReport): whether its receiver is on,
   *     its port and its engine ID, which every project that uses it may
   *     read. Its refusals name its projects' addresses and user names, and
   *     are kept for each project apart (SnmpTrapReceiverReports).
   *
   * Says whether the probe keeps a report, and whether it is a global one.
   */
  @CaptureSpan()
  public async recordSnmpTrapReceiverReport(data: {
    probeId: ObjectID;
    report: SnmpTrapReceiverReport;
  }): Promise<{ isKept: boolean; isGlobalProbe: boolean }> {
    const rows: unknown = await this.getRepository().manager.query(
      `
        WITH probe AS (
          SELECT "_id",
            CASE WHEN "isGlobalProbe" = true THEN $3::jsonb ELSE $2::jsonb END AS "kept",
            "isGlobalProbe" = true AS "isGlobalProbe"
          FROM "Probe"
          WHERE "_id" = $1
            AND ("isGlobalProbe" = true OR "projectId" IS NOT NULL)
            AND "deletedAt" IS NULL
        ),
        written AS (
          UPDATE "Probe"
          SET "snmpTrapReceiver" = probe."kept"
          FROM probe
          WHERE "Probe"."_id" = probe."_id"
            AND "Probe"."snmpTrapReceiver" IS DISTINCT FROM probe."kept"
          RETURNING "Probe"."_id"
        )
        SELECT (SELECT count(*) FROM probe)::int AS "isKept",
          coalesce((SELECT bool_or("isGlobalProbe") FROM probe), false) AS "isGlobalProbe"
      `,
      [
        data.probeId.toString(),
        JSON.stringify(data.report),
        JSON.stringify(SnmpTrapReceiverUtil.toSharedReport(data.report)),
      ],
    );

    const first: { isKept?: unknown; isGlobalProbe?: unknown } | undefined = (
      Array.isArray(rows) ? rows[0] : undefined
    ) as { isKept?: unknown; isGlobalProbe?: unknown } | undefined;

    return {
      isKept: Number(first?.isKept) > 0,
      isGlobalProbe: first?.isGlobalProbe === true,
    };
  }

  // Best-effort: on failure the throttle simply expires on its own.
  private async clearLastAliveThrottle(probeId: ObjectID): Promise<void> {
    this.lastAliveLocalThrottleUntilMs.delete(probeId.toString());

    try {
      await this.boundedCacheOperation(
        "Probe last-alive throttle clear",
        GlobalCache.deleteKey(
          PROBE_LAST_ALIVE_CLAIM_NAMESPACE,
          probeId.toString(),
        ),
      );
    } catch (err) {
      logger.error("Error in clearing last alive throttle", {
        probeId: probeId?.toString(),
      } as LogAttributes);
      logger.error(err, { probeId: probeId?.toString() } as LogAttributes);
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    if (!createBy.data.key) {
      createBy.data.key = ObjectID.generate().toString();
    }

    // Never a value this repository ships, whoever writes it (ComponentKeyWrite).
    ComponentKeyWrite.assertCreatedKey(createBy.data.key, "a probe");

    if (!createBy.data.probeVersion) {
      createBy.data.probeVersion = new Version("1.0.0");
    }

    return { createBy: createBy, carryForward: [] };
  }

  /*
   * A probe icon is rendered by the id-based image route, which serves
   * only public files. The file picker uploads it private, so attaching
   * it to a probe is the point at which it becomes public - when it is a
   * file of the probe's own project (FileService.makeRecordFilePublic).
   * The icon is read back from the saved row, like an update's: whichever
   * name the create sent it under, that is the one stored.
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (createdItem.id) {
      await FileService.makeStoredIconsPublic({
        service: this,
        recordIds: [createdItem.id],
      });
    }

    return createdItem;
  }

  /*
   * Only global probes and probes belonging to this project may be attached to
   * that project's monitors. Probe ids reach the server from the browser - the
   * monitor create form and the Monitor > Probes table both post them - so
   * they cannot be trusted to stay inside the tenant. Every path that attaches
   * a probe to a monitor filters through here.
   */
  @CaptureSpan()
  public async getProbesAttachableToProject(data: {
    probeIds: Array<ObjectID>;
    projectId: ObjectID;
  }): Promise<Array<Model>> {
    if (data.probeIds.length === 0) {
      return [];
    }

    const [globalProbes, projectProbes]: [Array<Model>, Array<Model>] =
      await Promise.all([
        this.findBy({
          query: {
            _id: QueryHelper.any(data.probeIds),
            isGlobalProbe: true,
          },
          select: {
            _id: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        }),
        this.findBy({
          query: {
            _id: QueryHelper.any(data.probeIds),
            isGlobalProbe: false,
            projectId: data.projectId,
          },
          select: {
            _id: true,
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          props: {
            isRoot: true,
          },
        }),
      ]);

    return [...globalProbes, ...projectProbes];
  }

  @CaptureSpan()
  public async isProbeAttachableToProject(data: {
    probeId: ObjectID;
    projectId: ObjectID;
  }): Promise<boolean> {
    const probes: Array<Model> = await this.getProbesAttachableToProject({
      probeIds: [data.probeId],
      projectId: data.projectId,
    });

    return probes.length > 0;
  }

  @CaptureSpan()
  public async getOwners(probeId: ObjectID): Promise<Array<User>> {
    if (!probeId) {
      throw new BadDataException("probeId is required");
    }

    const ownerUsers: Array<ProbeOwnerUser> =
      await ProbeOwnerUserService.findBy({
        query: {
          probeId: probeId,
        },
        select: {
          _id: true,
          user: {
            _id: true,
            email: true,
            name: true,
            timezone: true,
            clockFormat: true,
          },
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
      });

    const ownerTeams: Array<ProbeOwnerTeam> =
      await ProbeOwnerTeamService.findBy({
        query: {
          probeId: probeId,
        },
        select: {
          _id: true,
          teamId: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: {
          isRoot: true,
        },
      });

    const users: Array<User> =
      ownerUsers.map((ownerUser: ProbeOwnerUser) => {
        return ownerUser.user!;
      }) || [];

    if (ownerTeams.length > 0) {
      const teamIds: Array<ObjectID> =
        ownerTeams.map((ownerTeam: ProbeOwnerTeam) => {
          return ownerTeam.teamId!;
        }) || [];

      const teamUsers: Array<User> =
        await TeamMemberService.getUsersInTeams(teamIds);

      for (const teamUser of teamUsers) {
        //check if the user is already added.
        const isUserAlreadyAdded: User | undefined = users.find(
          (user: User) => {
            return user.id!.toString() === teamUser.id!.toString();
          },
        );

        if (!isUserAlreadyAdded) {
          users.push(teamUser);
        }
      }
    }

    return users;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    // A key it writes is never a value this repository ships (ComponentKeyWrite).
    ComponentKeyWrite.assertUpdatedKey(updateBy.data, "a probe");

    const carryForward: any = {
      probesToNotifyOwners: [],
      previousKeys: [],
    };

    /*
     * Reset Probe Key: the key each probe had, so a probe still sending it
     * is told apart from a mistyped key on its page (#12958). Read before
     * the update, and remembered once it is done (ProbeKeyRefusals). A read
     * that fails costs the page that one sentence, never the reset.
     */
    if (updateBy.data.key !== undefined) {
      try {
        carryForward.previousKeys = await this.findBy({
          query: updateBy.query,
          select: {
            _id: true,
            key: true,
          },
          props: {
            isRoot: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
        });
      } catch (err) {
        logger.debug(
          `Could not read the keys probes had before their key was reset: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    if (updateBy.data.connectionStatus) {
      const probes: Array<Model> = await this.findRowsAndHoldUpdateToThem(
        updateBy,
        {
          _id: true,
          connectionStatus: true,
        },
      );

      const probesToNotifyOwners: Array<Model> = probes.filter(
        (probe: Model) => {
          return (
            probe.connectionStatus &&
            probe.connectionStatus !== updateBy.data.connectionStatus
          );
        },
      );

      carryForward.probesToNotifyOwners = probesToNotifyOwners;
    }

    return { updateBy: updateBy, carryForward };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * Key rotation: the auth middleware trusts a cached hash of the key, so
     * the moment the key column changes the cached entries for the updated
     * probes must go — otherwise the OLD key keeps authenticating until the
     * cache TTL runs out.
     */
    if (onUpdate.updateBy.data.key !== undefined) {
      await this.invalidateProbeAuthCache(updatedItemIds);

      /*
       * The key is reset whether or not it is remembered, and a Valkey that
       * stalls holds the reset up no longer than the invalidation above.
       */
      for (const probe of (onUpdate.carryForward?.previousKeys ||
        []) as Array<Model>) {
        if (
          probe.id &&
          probe.key &&
          probe.key.toString() !== String(onUpdate.updateBy.data.key)
        ) {
          try {
            await this.boundedCacheOperation(
              "Probe key reset note",
              ProbeKeyRefusals.rememberKeyReset({
                probeId: probe.id,
                previousKey: probe.key,
              }),
            );
          } catch (err) {
            logger.debug(
              `Could not remember the key reset of probe ${probe.id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
            );
          }
        }
      }
    }

    if (
      RelationIdUtil.isWritten(Object.keys(onUpdate.updateBy.data), [
        "iconFileId",
        "iconFile",
      ])
    ) {
      await FileService.makeStoredIconsPublic({
        service: this,
        recordIds: updatedItemIds,
      });
    }

    /*
     * Whether a probe is global, and whose it is, says whose devices and
     * sites hand it their SNMPv3 users: its trap receiver is handed them
     * anew at its next ask (SnmpTrapReceiverUsersGeneration, #12308). Never
     * throws.
     */
    if (
      SnmpTrapReceiverUsersGeneration.isProbeWrite(
        Object.keys(onUpdate.updateBy.data || {}),
      )
    ) {
      await SnmpTrapReceiverUsersGeneration.bumpProbes(updatedItemIds);
    }

    if (
      onUpdate.carryForward &&
      onUpdate.carryForward.probesToNotifyOwners.length > 0
    ) {
      for (const probe of onUpdate.carryForward.probesToNotifyOwners) {
        /*
         * The Probe Status monitors watching this probe first: they are
         * what opens the incident and pages on-call for the outage, so they
         * hear of it with the flip, not on the next minute's sweep. Never
         * throws, so the notifications below go out as they always did.
         */
        await ProbeStatusMonitorEvaluator.evaluateMonitorsWatchingProbe(
          probe.id!,
        );

        await MonitorService.refreshProbeStatus(probe.id!);

        await this.notifyOwnersOnStatusChange({
          probeId: probe.id!,
        });
      }
    }

    return Promise.resolve(onUpdate);
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    // A deleted probe's key must stop authenticating.
    await this.invalidateProbeAuthCache(itemIdsBeforeDelete);

    return Promise.resolve(onDelete);
  }

  /*
   * What a Behind notice says beyond the probe's status (statusDetails in
   * the email): why its devices' monitors keep their last status, and where
   * to read what lets it catch up.
   */
  public static getDevicePollsBehindDetails(
    devicePollsBehind: ProbeDevicePollsBehind,
  ): string {
    const count: number = devicePollsBehind.waitingDeviceCount;
    const devices: string =
      count === 1
        ? "1 of its network devices has"
        : `${count} of its network devices have`;
    const behindBy: string = devicePollsBehind.behindBy
      ? ` by ${devicePollsBehind.behindBy}`
      : "";

    const capacity: string = devicePollsBehind.capacity
      ? ProbeDevicePollCapacityUtil.describe(devicePollsBehind.capacity)
      : "";

    return `${devices} gone longer than three polling intervals without a poll because the probe is behind${behindBy}. Their Network Device monitors keep the status of their last poll until the probe polls them, rather than saying the devices are offline, and a device that is down opens its incident when its poll comes.${capacity ? ` ${capacity}` : ""} The probe's page says what lets it catch up.`;
  }

  /*
   * Tells the probe's owners - or the project's owners when it has none -
   * that its status changed: Connected or Disconnected, as it is now, or
   * Behind on its network device polls when devicePollsBehind says so.
   */
  @CaptureSpan()
  public async notifyOwnersOnStatusChange(data: {
    probeId: ObjectID;
    devicePollsBehind?: ProbeDevicePollsBehind | undefined;
  }): Promise<void> {
    const probe: Model | null = await this.findOneById({
      id: data.probeId,
      props: {
        isRoot: true,
      },
      select: {
        _id: true,
        lastAlive: true,
        connectionStatus: true,
        isGlobalProbe: true,
        name: true,
        description: true,
        projectId: true,
        project: {
          name: true,
        },
      },
    });

    if (!probe || !probe.id) {
      throw new BadDataException("Probe not found");
    }

    if (!probe.projectId) {
      return; // might be global probe. Do not notify.
    }

    if (probe.isGlobalProbe && IsBillingEnabled) {
      return; // do not notify for global probes.
    }

    // notify the probe owner
    let owners: Array<User> = await this.getOwners(probe.id!);

    let doesResourceHasOwners: boolean = true;

    if (owners.length === 0) {
      doesResourceHasOwners = false;

      // find project owners.
      owners = await ProjectService.getOwners(probe.projectId!);
    }

    if (owners.length === 0) {
      return; // no owners to notify.
    }

    const devicePollsBehind: ProbeDevicePollsBehind | undefined =
      data.devicePollsBehind;

    const connectionStatus: string = devicePollsBehind
      ? "Behind"
      : probe.connectionStatus === ProbeConnectionStatus.Connected
        ? "Connected"
        : "Disconnected";

    const devicePollsBehindDetails: string | undefined = devicePollsBehind
      ? Service.getDevicePollsBehindDetails(devicePollsBehind)
      : undefined;

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: owners.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(async (): Promise<void> => {
      for (const user of owners) {
        try {
          const vars: Dictionary<string> = {
            title: `${probe.name} is ${connectionStatus}`,
            probeName: probe.name || "Probe",
            probeDescription: probe.description || "No description provided",
            projectName: probe.project?.name || "Project",
            probeStatus: connectionStatus || "Unknown",
            // The email's Status Since: when it fell behind, or last checked in.
            lastAlive: OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
              date:
                devicePollsBehind?.behindSince ||
                probe.lastAlive ||
                OneUptimeDate.getCurrentDate(),
              timezones: user.timezone ? [user.timezone] : [],
              use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(user),
            }),
            viewProbesLink: (
              await this.getLinkInDashboard(probe.projectId!, probe.id!)
            ).toString(),
          };

          if (devicePollsBehindDetails) {
            vars["statusDetails"] = devicePollsBehindDetails;
          }

          if (doesResourceHasOwners === true) {
            vars["isOwner"] = "true";
          }

          const emailMessage: EmailEnvelope = {
            templateType: EmailTemplateType.ProbeConnectionStatusChange,
            vars: vars,
            subject: `[Probe ${connectionStatus}] ${probe.name}`,
            isSubjectLiteral: true,
          };

          const sms: SMSMessage = {
            message: buildNotificationSms(
              devicePollsBehind
                ? `Probe ${probe.name} is ${connectionStatus} on its network device polls. The monitors of ${devicePollsBehind.waitingDeviceCount} of its devices keep their last status until it polls them.`
                : `Probe ${probe.name} is ${connectionStatus}.`,
            ),
          };

          const callMessage: CallRequestMessage = {
            data: [
              {
                sayMessage: `This is a message from OneUptime. Probe ${probe.name} is ${connectionStatus}.${devicePollsBehind ? " The monitors of its network devices keep their last status until it polls them." : ""} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
              },
            ],
          };

          const pushMessageParams: {
            probeName: string;
            projectName: string;
            connectionStatus: string;
            clickAction?: string;
          } = {
            probeName: probe.name!,
            projectName: probe.project?.name || "Project",
            connectionStatus: connectionStatus,
          };

          if (vars["viewProbesLink"]) {
            pushMessageParams.clickAction = vars["viewProbesLink"];
          }

          const pushMessage: PushNotificationMessage =
            PushNotificationUtil.createProbeStatusChangedNotification(
              pushMessageParams,
            );

          const eventType: NotificationSettingEventType =
            NotificationSettingEventType.SEND_PROBE_STATUS_CHANGED_OWNER_NOTIFICATION;

          const whatsAppMessage: WhatsAppMessagePayload =
            createWhatsAppMessageFromTemplate({
              eventType,
              templateVariables: {
                probe_name: probe.name!,
                probe_status: connectionStatus,
                probe_link: vars["viewProbesLink"] || "",
              },
            });

          await UserNotificationSettingService.sendUserNotification({
            userId: user.id!,
            projectId: probe.projectId!,
            emailEnvelope: emailMessage,
            smsMessage: sms,
            callRequestMessage: callMessage,
            pushNotificationMessage: pushMessage,
            whatsAppMessage,
            eventType,
          });
        } catch (e) {
          logger.error(
            "Error in sending incident created resource notification",
            { projectId: probe.projectId?.toString() } as LogAttributes,
          );
          logger.error(e, {
            projectId: probe.projectId?.toString(),
          } as LogAttributes);
        }
      }
    });
  }

  /*
   * Custom probes live under Monitors > Settings > Probes in the dashboard
   * (PageMap.MONITORS_SETTINGS_PROBE_VIEW). There is no /settings/probes
   * route, so a link without the /monitors segment lands on a missing page.
   */
  @CaptureSpan()
  public async getLinkInDashboard(
    projectId: ObjectID,
    probeId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/monitors/settings/probes/${probeId.toString()}`,
    );
  }
}

export default new Service();
