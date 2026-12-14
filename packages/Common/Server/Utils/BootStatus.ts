import DatastoreWait, {
  Datastore,
  DatastoreWaitStatus,
} from "../Infrastructure/DatastoreWait";
import SchemaMigrationWait from "../Infrastructure/Postgres/SchemaMigrationWait";
import MigrationProgressLog, {
  formatMigrationDuration,
  MigrationInProgress,
} from "./Database/MigrationProgressLog";
import MigrationWaitStatus, {
  MigrationWait,
  MigrationWaitPhase,
} from "./Database/MigrationWaitStatus";
import Express, {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "./Express";
import GracefulShutdown from "./GracefulShutdown";
import ProcessLiveness from "./ProcessLiveness";
import StartupGate from "./StartupGate";
import Port from "../../Types/Port";

/*
 * THE STATUS ROUTES WHILE THE APP CONNECTS TO ITS DATASTORES (#12920).
 *
 * The App connected to PostgreSQL, Valkey and ClickHouse before it listened
 * on its port, and exited when one did not answer within about 15 seconds.
 * Nothing answered /status/live or /status/ready meanwhile, so nothing could
 * say which datastore was missing, and in Kubernetes the pod was restarted
 * into CrashLoopBackOff.
 *
 * Now the App starts its HTTP server first, as the ingress's certificate
 * sidecar does (rust/crates/ou-ingress), and waits for its datastores
 * (DatastoreWait). Until StartServer.init mounts the real status routes and
 * hands over:
 *
 *   - /status/live answers 200: the process is up, and a restart cannot
 *     bring a datastore back (StatusAPIOptions.liveCheck);
 *   - /status/ready answers 503 with what it waits for:
 *     {"waitingFor":"clickhouse","reason":"connection refused","since":...},
 *     or the migration it applies and since when (#12924):
 *     {"phase":"migrating","migration":"AddFooIndex1809230000000",...},
 *     or, where the migrate Job applies them, those it waits for (#13078):
 *     {"phase":"waitingForMigrations","pending":[...],"since":...};
 *   - every other route answers "starting", 503 with Retry-After, as
 *     StartupGate does until every route is mounted.
 *
 * Kubernetes' startup and liveness probes ask /status/live, so the pod is
 * not restarted while it waits, and readiness keeps traffic away from it.
 */

const LIVE_PATH: string = "/status/live";
const READY_PATH: string = "/status/ready";
const STATUS_PATH: string = "/status";

// How many of the pending schema migrations /status/ready lists by name.
const PENDING_MIGRATIONS_LISTED: number = 20;

// What /status/ready answers while the App starts: 503, with this body.
export interface NotReadyAnswer {
  error: string;
  // The datastore a connect waits for; null when it waits for none.
  waitingFor: string | null;
  reason?: string;
  since?: string;
  // "migrating", or what a migration wait waits for (MigrationWaitPhase).
  phase?: string;
  // The migration this process applies now.
  migration?: string;
  // The schema migrations waited for, the first of them; null when unread.
  pending?: Array<string> | null;
  pendingCount?: number;
}

export default class BootStatus {
  private static isAnsweringNow: boolean = false;
  private static isMounted: boolean = false;
  private static appName: string = "";

  public static isAnswering(): boolean {
    return this.isAnsweringNow;
  }

  /*
   * Listens on the App's port and answers the status routes from now on,
   * and waits for `waitFor` until they answer (DatastoreWait).
   */
  public static async start(data: {
    appName: string;
    port?: Port | undefined;
    waitFor: Array<Datastore>;
  }): Promise<void> {
    DatastoreWait.waitAtBoot({ datastores: data.waitFor });

    this.appName = data.appName;
    this.isAnsweringNow = true;

    if (!this.isMounted) {
      this.isMounted = true;
      Express.getExpressApp().use(BootStatus.middleware);
    }

    await Express.launchApplication(data.appName, data.port);
  }

  /*
   * The real status routes are mounted (StartServer.init): they answer from
   * now on, and a datastore connected later is given up on as before.
   */
  public static handOver(): void {
    if (!this.isAnsweringNow) {
      return;
    }

    this.isAnsweringNow = false;
    DatastoreWait.stopWaitingAtBoot();
  }

  // For tests.
  public static reset(): void {
    this.isAnsweringNow = false;
    this.appName = "";
    DatastoreWait.stopWaitingAtBoot();
  }

  public static middleware(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    if (!BootStatus.isAnsweringNow) {
      next();
      return;
    }

    const isRead: boolean = req.method === "GET" || req.method === "HEAD";
    const path: string = BootStatus.statusPathOf(req.path);

    if (isRead && (path === LIVE_PATH || path === STATUS_PATH)) {
      res.setHeader("Cache-Control", "no-store");

      // As StatusAPI answers it: never a datastore (#12922).
      const whyNotLive: string | null = ProcessLiveness.whyNotLive();

      if (path === LIVE_PATH && whyNotLive) {
        res.status(500).json({ error: `Server is not live: ${whyNotLive}.` });
        return;
      }

      res.status(200).json({ status: "ok" });
      return;
    }

    if (isRead && path === READY_PATH) {
      BootStatus.answerNotReady(res);
      return;
    }

    // Everything else: "starting", 503 with Retry-After (StartupGate).
    StartupGate.middleware(req, res, next);
  }

  // What /status/ready answers while the App starts.
  public static getNotReadyAnswer(): NotReadyAnswer {
    if (GracefulShutdown.isInProgress()) {
      return { error: "Server is shutting down.", waitingFor: null };
    }

    /*
     * Before the datastore waited for: the schema migrations run inside the
     * PostgreSQL connect, which waits for nothing meanwhile (#12924).
     */
    const migration: MigrationInProgress | null =
      MigrationProgressLog.getInProgress();

    if (migration) {
      return {
        error: `Applying ${migration.kind} ${migration.name}${migration.place}, ${formatMigrationDuration(migration.runningForMs)} so far. The app is ready once its migrations are done: restarting it rolls this one back, and the next start runs it again.`,
        waitingFor: null,
        phase: "migrating",
        migration: migration.name,
        since: migration.since.toISOString(),
      };
    }

    /*
     * Then what a process that leaves the migrations to the migrate Job
     * waits for, inside the PostgreSQL connect too, while PostgreSQL
     * answers (#13078).
     */
    const migrationWait: MigrationWait | null = MigrationWaitStatus.get();

    if (migrationWait) {
      return BootStatus.getMigrationWaitAnswer(migrationWait);
    }

    const waiting: DatastoreWaitStatus | null = DatastoreWait.getWaitingFor();

    if (!waiting) {
      return { error: StartupGate.getStartingMessage(), waitingFor: null };
    }

    return {
      error: `Waiting for ${waiting.name} at ${waiting.target}: ${waiting.reason}.`,
      waitingFor: waiting.datastore,
      reason: waiting.reason,
      since: waiting.since.toISOString(),
    };
  }

  /*
   * What a process that does not apply the migrations itself waits for:
   * the schema migrations its code needs (SchemaMigrationWait), then the
   * migrate Job's sync of ClickHouse's schema (ClickhouseSchemaSyncWait).
   */
  private static getMigrationWaitAnswer(wait: MigrationWait): NotReadyAnswer {
    const waited: string = formatMigrationDuration(
      Date.now() - wait.since.getTime(),
    );

    if (wait.phase === MigrationWaitPhase.ClickhouseSchema) {
      return {
        error: `Waiting for the migrate Job to sync ClickHouse's schema for ${wait.appVersion}, ${waited} so far: what this release adds to ClickHouse fails until then. The Job's log says how it goes.`,
        waitingFor: null,
        phase: wait.phase,
        since: wait.since.toISOString(),
      };
    }

    const pending: Array<string> | null = wait.pending || null;
    const lastReadFailed: string = wait.readError
      ? ` The last read of which ones are applied failed: ${wait.readError}.`
      : "";
    const what: string = pending
      ? `Waiting for ${pending.length} schema migration${
          pending.length === 1 ? "" : "s"
        } to be applied, ${waited} so far: ${SchemaMigrationWait.describeMigrations(
          pending,
        )}.${lastReadFailed}`
      : `Waiting for the schema migrations to be applied, ${waited} so far: which ones are applied could not be read (${wait.readError}).`;

    return {
      error: `${what} This process does not apply them itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go.`,
      waitingFor: null,
      phase: wait.phase,
      // On a new database, every migration this code has: the first of them.
      pending: pending ? pending.slice(0, PENDING_MIGRATIONS_LISTED) : null,
      ...(pending ? { pendingCount: pending.length } : {}),
      since: wait.since.toISOString(),
    };
  }

  private static answerNotReady(res: ExpressResponse): void {
    res.setHeader("Retry-After", String(StartupGate.RETRY_AFTER_SECONDS));
    res.setHeader("Cache-Control", "no-store");
    res.status(503).json(BootStatus.getNotReadyAnswer());
  }

  // "/status/ready" for "/status/ready" and "/api/status/ready" alike.
  private static statusPathOf(path: string): string {
    const prefix: string = BootStatus.appName ? `/${BootStatus.appName}` : "";

    if (prefix && path.startsWith(`${prefix}/`)) {
      return path.slice(prefix.length);
    }

    return path;
  }
}
