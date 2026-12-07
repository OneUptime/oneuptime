import os from "os";
import Redis from "../../Infrastructure/Redis";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger from "../Logger";
import { FleetRole } from "../../../Types/Fleet/FleetRole";
import {
  FLEET_PROCESS_FORGET_AFTER_MS,
  FLEET_PROCESS_MAX_HOSTNAME_LENGTH,
  FLEET_PROCESS_MAX_VERSION_LENGTH,
  FLEET_PROCESS_REPORT_EVERY_MS,
  FleetProcess,
  FleetProcessSource,
  FleetProcessesAnswer,
  parseFleetProcess,
  summarizeFleetProcesses,
} from "../../../Types/Fleet/FleetProcess";

/*
 * EVERY RUNNING ONEUPTIME PROCESS, KEPT IN ONE VALKEY HASH (#12796). See
 * Types/Fleet/FleetProcess for what a process says of itself.
 *
 * Writing. Each process of the App image starts this once Valkey is
 * connected (App/Index.ts): it writes itself now and every
 * FLEET_PROCESS_REPORT_EVERY_MS, and takes itself out when it shuts down.
 * The app process that takes a global probe's check-in or the global
 * Runner's heartbeat writes that process (record). A field is the
 * process's role and hostname, so each process has one, rewritten in
 * place.
 *
 * Valkey runs with maxmemory-policy noeviction, so the hash is bounded:
 * every value is a few short fields, a process unseen for a day is taken
 * out by the next process that prunes (each does, once an hour) or reads,
 * and the key expires a day after its last write.
 *
 * Nothing here ever throws, or waits on Valkey for longer than
 * WRITE_TIMEOUT_MS: a Valkey that cannot be reached loses a report, and a
 * read answers with the answering process alone, saying why.
 */

export const FLEET_PROCESSES_KEY: string = "fleet-processes";

// The hash outlives its last write by a day and an hour.
const KEY_TTL_SECONDS: number = (FLEET_PROCESS_FORGET_AFTER_MS / 1000) * 1.05;

// A process prunes the hash once every this many reports: once an hour.
const PRUNE_EVERY_REPORTS: number = 60;

export const FLEET_PROCESS_WRITE_TIMEOUT_MS: number = 5000;

// The slice of the Valkey client the registry needs; injectable for tests.
export interface FleetProcessClient {
  hset(key: string, field: string, value: string): Promise<unknown>;
  hgetall(key: string): Promise<Record<string, string> | null>;
  hdel(key: string, ...fields: Array<string>): Promise<unknown>;
  expire(key: string, seconds: number): Promise<unknown>;
}

// What a process says of itself: when it was last seen is when it is said.
export interface FleetProcessReport {
  role: FleetRole;
  hostname: string;
  version?: string | null | undefined;
  gitSha?: string | null | undefined;
  startedAt?: string | null | undefined;
}

// A process's field: its role and its hostname.
export const fleetProcessField: (
  role: FleetRole,
  hostname: string,
) => string = (role: FleetRole, hostname: string): string => {
  return JSON.stringify([role, hostname]);
};

const boundedOrNull: (
  value: string | null | undefined,
  max: number,
) => string | null = (
  value: string | null | undefined,
  max: number,
): string | null => {
  const text: string = (value || "").trim();

  if (!text) {
    return null;
  }

  return text.length > max ? text.substring(0, max) : text;
};

// A release or a commit as said, or null: "unknown" is what one unset says.
const releaseOrNull: (value: string | null | undefined) => string | null = (
  value: string | null | undefined,
): string | null => {
  const release: string | null = boundedOrNull(
    value,
    FLEET_PROCESS_MAX_VERSION_LENGTH,
  );

  return release && release.toLowerCase() !== "unknown" ? release : null;
};

const withTimeout: <T>(operation: Promise<T>) => Promise<T> = <T>(
  operation: Promise<T>,
): Promise<T> => {
  let timer: ReturnType<typeof setTimeout> | null = null;

  const timeout: Promise<T> = new Promise<T>(
    (_resolve: (value: T) => void, reject: (reason: Error) => void): void => {
      timer = setTimeout((): void => {
        reject(
          new Error(
            `Valkey did not answer in ${FLEET_PROCESS_WRITE_TIMEOUT_MS / 1000} seconds`,
          ),
        );
      }, FLEET_PROCESS_WRITE_TIMEOUT_MS);
    },
  );

  return Promise.race([operation, timeout]).finally((): void => {
    if (timer) {
      clearTimeout(timer);
    }
  });
};

const messageOf: (err: unknown) => string = (err: unknown): string => {
  return err instanceof Error ? err.message : String(err);
};

export class FleetProcessRegistry {
  private own: FleetProcessReport | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;
  private reportsSincePrune: number = 0;

  public constructor(
    private readonly client: () => FleetProcessClient | null = (): FleetProcessClient | null => {
      return Redis.isConnected()
        ? (Redis.getClient() as unknown as FleetProcessClient | null)
        : null;
    },
    private readonly now: () => number = Date.now,
  ) {}

  /*
   * Say from now on, every FLEET_PROCESS_REPORT_EVERY_MS, that this process
   * runs, as `role` on `hostname` running `version`: once, after Valkey
   * connects. It takes itself out when it shuts down.
   */
  public start(data: {
    role: FleetRole;
    hostname?: string | undefined;
    version?: string | null | undefined;
    gitSha?: string | null | undefined;
  }): void {
    this.own = {
      role: data.role,
      hostname: data.hostname || os.hostname() || "unknown",
      version: data.version,
      gitSha: data.gitSha,
      startedAt: new Date(
        this.now() - Math.round(process.uptime() * 1000),
      ).toISOString(),
    };

    void this.reportOwn();

    if (!this.timer) {
      this.timer = setInterval((): void => {
        void this.reportOwn();
      }, FLEET_PROCESS_REPORT_EVERY_MS);

      // Never what keeps the process up.
      this.timer.unref?.();
    }

    GracefulShutdown.registerHandler(
      "fleet-process-registry",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        await this.stop();
      },
    );
  }

  // Stop saying this process runs, and take it out. Never throws.
  public async stop(): Promise<void> {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }

    const own: FleetProcess | null = this.getOwn();
    const client: FleetProcessClient | null = this.connectedClient();

    if (!own || !client) {
      return;
    }

    try {
      await withTimeout(
        client.hdel(
          FLEET_PROCESSES_KEY,
          fleetProcessField(own.role, own.hostname),
        ),
      );
    } catch (err) {
      logger.debug(
        `Could not take this process out of the running OneUptime processes: ${messageOf(err)}`,
      );
    }
  }

  // This process, as it says itself now: null before start.
  public getOwn(): FleetProcess | null {
    return this.own ? this.toProcess(this.own) : null;
  }

  /*
   * Say that a process runs, now: a global probe from its check-in, or the
   * global Runner from its heartbeat. Best-effort: never throws, and the
   * caller need not wait for it.
   */
  public async record(report: FleetProcessReport): Promise<void> {
    const fleetProcess: FleetProcess | null = this.toProcess(report);
    const client: FleetProcessClient | null = this.connectedClient();

    if (!fleetProcess || !client) {
      return;
    }

    try {
      await withTimeout(
        client.hset(
          FLEET_PROCESSES_KEY,
          fleetProcessField(fleetProcess.role, fleetProcess.hostname),
          JSON.stringify(fleetProcess),
        ),
      );
      await withTimeout(
        client.expire(FLEET_PROCESSES_KEY, Math.round(KEY_TTL_SECONDS)),
      );
    } catch (err) {
      logger.debug(
        `Could not say that ${fleetProcess.role} process ${fleetProcess.hostname} runs: ${messageOf(err)}`,
      );
    }
  }

  /*
   * Every OneUptime process that runs, and every one that stopped
   * reporting in the last day, with this process taken live. Those unseen
   * for a day, or that are not one, are taken out. With Valkey not
   * connected or not answering: this process alone, saying why. Never
   * throws.
   */
  public async read(): Promise<FleetProcessesAnswer> {
    const own: FleetProcess | null = this.getOwn();
    const client: FleetProcessClient | null = this.connectedClient();

    if (!client) {
      return this.thisProcessOnly(own, "Valkey is not connected.");
    }

    try {
      const written: Record<string, string> =
        (await withTimeout(client.hgetall(FLEET_PROCESSES_KEY))) || {};
      const processes: Array<FleetProcess> = [];
      const forgotten: Array<string> = [];
      const ownField: string | null = own
        ? fleetProcessField(own.role, own.hostname)
        : null;

      for (const [field, value] of Object.entries(written)) {
        if (field === ownField) {
          continue;
        }

        const fleetProcess: FleetProcess | null = this.parse(field, value);

        if (!fleetProcess) {
          forgotten.push(field);
          continue;
        }

        processes.push(fleetProcess);
      }

      if (own) {
        processes.push(own);
      }

      await this.forget(client, forgotten);

      return summarizeFleetProcesses({
        processes,
        nowMs: this.now(),
        source: FleetProcessSource.Fleet,
        unavailableReason: null,
      });
    } catch (err) {
      logger.debug(
        `Could not read the running OneUptime processes: ${messageOf(err)}`,
      );

      return this.thisProcessOnly(
        own,
        `Valkey could not be read (${messageOf(err)}), so the other OneUptime processes cannot be listed.`,
      );
    }
  }

  private async reportOwn(): Promise<void> {
    if (!this.own) {
      return;
    }

    await this.record(this.own);

    this.reportsSincePrune++;

    if (this.reportsSincePrune >= PRUNE_EVERY_REPORTS) {
      this.reportsSincePrune = 0;
      await this.prune();
    }
  }

  // Take out what is unseen for a day, or is not a process. Never throws.
  private async prune(): Promise<void> {
    const client: FleetProcessClient | null = this.connectedClient();

    if (!client) {
      return;
    }

    try {
      const written: Record<string, string> =
        (await withTimeout(client.hgetall(FLEET_PROCESSES_KEY))) || {};

      await this.forget(
        client,
        Object.entries(written)
          .filter(([field, value]: [string, string]): boolean => {
            return this.parse(field, value) === null;
          })
          .map(([field]: [string, string]): string => {
            return field;
          }),
      );
    } catch (err) {
      logger.debug(
        `Could not prune the running OneUptime processes: ${messageOf(err)}`,
      );
    }
  }

  private async forget(
    client: FleetProcessClient,
    fields: Array<string>,
  ): Promise<void> {
    if (fields.length === 0) {
      return;
    }

    try {
      await withTimeout(client.hdel(FLEET_PROCESSES_KEY, ...fields));
    } catch {
      // Taken out by the next prune or read.
    }
  }

  // A value written under `field`, unseen for less than a day: or null.
  private parse(field: string, value: string): FleetProcess | null {
    let fleetProcess: FleetProcess | null = null;

    try {
      fleetProcess = parseFleetProcess(JSON.parse(value));
    } catch {
      return null;
    }

    if (
      !fleetProcess ||
      field !== fleetProcessField(fleetProcess.role, fleetProcess.hostname) ||
      this.now() - Date.parse(fleetProcess.lastSeenAt) >
        FLEET_PROCESS_FORGET_AFTER_MS
    ) {
      return null;
    }

    return fleetProcess;
  }

  // A report as it is kept, seen now: null when it names no host.
  private toProcess(report: FleetProcessReport): FleetProcess | null {
    const hostname: string | null = boundedOrNull(
      report.hostname,
      FLEET_PROCESS_MAX_HOSTNAME_LENGTH,
    );

    if (!hostname) {
      return null;
    }

    return {
      role: report.role,
      hostname,
      version: releaseOrNull(report.version),
      gitSha: releaseOrNull(report.gitSha),
      startedAt: report.startedAt || null,
      lastSeenAt: new Date(this.now()).toISOString(),
    };
  }

  private thisProcessOnly(
    own: FleetProcess | null,
    reason: string,
  ): FleetProcessesAnswer {
    return summarizeFleetProcesses({
      processes: own ? [own] : [],
      nowMs: this.now(),
      source: FleetProcessSource.ThisProcess,
      unavailableReason: reason,
    });
  }

  // The Valkey client, or null when it is not connected - or asking threw.
  private connectedClient(): FleetProcessClient | null {
    try {
      return this.client();
    } catch {
      return null;
    }
  }
}

const FleetProcessRegistryInstance: FleetProcessRegistry =
  new FleetProcessRegistry();

export default FleetProcessRegistryInstance;
