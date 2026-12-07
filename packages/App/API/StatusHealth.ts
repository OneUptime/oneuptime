import { getInstallationHealthFacts } from "./AdminHealth";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import StatusCode from "Common/Types/API/StatusCode";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";

/*
 * ONE ADDRESS AN OUTSIDE MONITOR WATCHES (#12784).
 *
 * GET /status/health answers 200 {"status":"ok"} while OneUptime Health
 * has nothing to fix, and 503 while it has - no server takes the paging
 * jobs, PostgreSQL or Valkey does not answer, a migration failed -
 * {"status":"degraded"}, or while it cannot tell, {"status":"unknown"}: a
 * check that cannot run never says healthy. An HTTP monitor on OneUptime
 * Cloud or another OneUptime, or any uptime service, points at it to hear
 * when this one needs someone.
 *
 * It takes no token, so anyone can call it, and so it says nothing more:
 * no finding, no count, no version. What it answers is kept a minute, and
 * worked out once at a time, so a monitor that calls it often, or many at
 * once, costs what OneUptime Health's page costs once a minute.
 *
 * /status/ready and /status/live are left as they are: Kubernetes probes
 * them, and a pod is not taken out of its Service, nor restarted, because
 * something here needs fixing.
 */

export enum StatusHealth {
  Ok = "ok",
  Degraded = "degraded",
  Unknown = "unknown",
}

// How long an answer is kept.
export const STATUS_HEALTH_CACHE_MS: number = 60 * 1000;

// How long working one out may take: longer, and it is unknown.
export const STATUS_HEALTH_TIMEOUT_MS: number = 30 * 1000;

// Degraded while anything is to fix.
export const judgeStatusHealth: (
  findings: ReadonlyArray<InstallationHealthFinding>,
) => StatusHealth = (
  findings: ReadonlyArray<InstallationHealthFinding>,
): StatusHealth => {
  return findings.some((finding: InstallationHealthFinding): boolean => {
    return finding.level === InstallationHealthLevel.Fix;
  })
    ? StatusHealth.Degraded
    : StatusHealth.Ok;
};

// What OneUptime Health finds, as its page reads it.
const readFindings: () => Promise<
  Array<InstallationHealthFinding>
> = async (): Promise<Array<InstallationHealthFinding>> => {
  return InstallationHealthUtil.evaluate(await getInstallationHealthFacts());
};

export class StatusHealthReader {
  private kept: { status: StatusHealth; at: number } | null = null;
  private working: Promise<StatusHealth> | null = null;

  public constructor(
    private readonly read: () => Promise<
      Array<InstallationHealthFinding>
    > = readFindings,
    private readonly timeoutInMs: number = STATUS_HEALTH_TIMEOUT_MS,
    private readonly clock: () => number = Date.now,
  ) {}

  // The answer: the one kept, while it is a minute old at most. Never rejects.
  public async getStatus(): Promise<StatusHealth> {
    if (this.kept && this.clock() - this.kept.at < STATUS_HEALTH_CACHE_MS) {
      return this.kept.status;
    }

    if (!this.working) {
      this.working = this.workOut().finally(() => {
        this.working = null;
      });
    }

    return this.working;
  }

  private async workOut(): Promise<StatusHealth> {
    let timer: ReturnType<typeof setTimeout> | null = null;
    let status: StatusHealth;

    try {
      status = await Promise.race([
        this.read().then(judgeStatusHealth),
        new Promise<StatusHealth>((resolve: (value: StatusHealth) => void) => {
          timer = setTimeout(() => {
            logger.warn(
              "GET /status/health: OneUptime Health was not read in time, so it answers unknown.",
            );
            resolve(StatusHealth.Unknown);
          }, this.timeoutInMs);
        }),
      ]);
    } catch (err) {
      logger.error(
        "GET /status/health: OneUptime Health could not be read, so it answers unknown.",
      );
      logger.error(err);
      status = StatusHealth.Unknown;
    } finally {
      if (timer !== null) {
        clearTimeout(timer);
      }
    }

    this.kept = { status, at: this.clock() };

    return status;
  }
}

const reader: StatusHealthReader = new StatusHealthReader();

const router: ExpressRouter = Express.getRouter();

router.get(
  "/status/health",
  async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
    const status: StatusHealth = await reader.getStatus();

    res.setHeader("Cache-Control", "no-store");

    Response.sendJsonObjectResponse(
      req,
      res,
      { status },
      {
        statusCode: new StatusCode(status === StatusHealth.Ok ? 200 : 503),
      },
    );
  },
);

export default router;
