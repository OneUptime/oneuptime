import { URL } from "url";
import {
  CLUSTER_NAME,
  COST_CURRENCY,
  EXPORT_MAX_RETRIES,
  ONEUPTIME_API_KEY,
  ONEUPTIME_URL,
  SHIP_BATCH_SIZE,
} from "./Config";
import { buildShipment, Shipment } from "./Shipment";
import { httpPostJson, HttpResult } from "./HttpClient";
import Logger from "./Logger";
import {
  KubernetesCostAllocationIngestRow,
  KubernetesCostEngineInfo,
  KubernetesCostIngestPayload,
  ShipperStatus,
} from "./Types";

const MAX_RETRY_AFTER_MS: number = 300_000;
const DIGITS_ONLY_REGEX: RegExp = /^\d+$/;

export function isRetryableCostStatus(statusCode: number): boolean {
  return statusCode === 408 || statusCode === 429 || statusCode >= 500;
}

export function parseCostRetryAfterMs(
  headerValue: string | undefined,
  nowMs: number = Date.now(),
): number | null {
  const raw: string = (headerValue || "").trim();
  if (!raw) {
    return null;
  }
  if (DIGITS_ONLY_REGEX.test(raw)) {
    return Math.min(MAX_RETRY_AFTER_MS, Math.max(1000, Number(raw) * 1000));
  }
  const dateMs: number = Date.parse(raw);
  if (Number.isFinite(dateMs)) {
    return Math.min(MAX_RETRY_AFTER_MS, Math.max(1000, dateMs - nowMs));
  }
  return null;
}

export function computeCostRetryDelayMs(
  attempt: number,
  retryAfterMs?: number | null,
): number {
  if (retryAfterMs !== undefined && retryAfterMs !== null && retryAfterMs > 0) {
    const jitter: number = Math.floor(
      Math.random() * Math.min(Math.round(retryAfterMs * 0.25), 10_000),
    );
    return Math.min(MAX_RETRY_AFTER_MS, retryAfterMs + jitter);
  }
  const base: number = Math.min(30_000, 500 * Math.pow(2, attempt));
  const spread: number = Math.max(1, Math.round(base * 0.25));
  return Math.max(250, base - spread + Math.floor(Math.random() * spread * 2));
}

interface ShipHttpError extends Error {
  retryable: boolean;
  retryAfterMs?: number | null | undefined;
}

const sleep: (ms: number) => Promise<void> = (ms: number): Promise<void> => {
  return new Promise((resolve: () => void): void => {
    setTimeout(resolve, ms);
  });
};

export class Shipper {
  /*
   * The server mounts this route under both "/telemetry" and "/". Post to
   * the "/telemetry" prefix: it is the one every OneUptime ingress has
   * routed to the app since the OTLP endpoints shipped, so the agent
   * reaches instances whose reverse proxy has no /kubernetes-cost location
   * yet (on a billing-enabled deployment the catch-all serves the
   * marketing site, and a root-path POST 404s there).
   */
  private readonly endpoint: URL = new URL(
    `${ONEUPTIME_URL}/telemetry/kubernetes-cost/ingest`,
  );

  private lastShipOk: number = 0;
  private lastShipErr: string | null = null;

  /*
   * Facts only — no verdict. The shipper cannot tell healthy from broken on
   * its own: it is only ever handed rows the poller managed to fetch, so an
   * agent whose engine never answers leaves it untouched and, until this
   * became Health.ts's call, spotless. Health.ts reads this alongside the
   * poller's status, where "never shipped" and "never polled" are visible
   * together.
   */
  public status(): ShipperStatus {
    return {
      lastShipOkAtMs: this.lastShipOk,
      lastShipError: this.lastShipErr,
    };
  }

  public lastError(): string | null {
    return this.lastShipErr;
  }

  /**
   * Ship one window's rows, chunked. Throws if any chunk exhausts its
   * retries, so the caller does not advance its checkpoint past a window
   * that never landed.
   */
  public async ship(
    rows: Array<KubernetesCostAllocationIngestRow>,
    costEngine?: KubernetesCostEngineInfo | undefined,
    options?: {
      /*
       * A later reading of a window shipped before (#9969): the server
       * brings what it holds in line with it rather than skip the window.
       */
      correction?: boolean | undefined;
    },
  ): Promise<void> {
    /*
     * Every chunk carries the same shipment id and its own index. The server
     * needs both to accept a multi-chunk window whole while still rejecting a
     * window an earlier shipment already delivered — see Shipment.ts. Rows are
     * shipped in the shipment's deterministic order so chunk N of a re-shipped
     * window holds exactly the rows it held the first time.
     */
    const correction: boolean = options?.correction === true;
    const shipment: Shipment = buildShipment(rows, { correction });

    for (let i: number = 0; i < shipment.rows.length; i += SHIP_BATCH_SIZE) {
      const chunk: Array<KubernetesCostAllocationIngestRow> =
        shipment.rows.slice(i, i + SHIP_BATCH_SIZE);
      const payload: KubernetesCostIngestPayload = {
        clusterName: CLUSTER_NAME,
        currency: COST_CURRENCY,
        shipmentId: shipment.id,
        shipmentChunk: i / SHIP_BATCH_SIZE,
        // Every chunk says it: the server stamps it on the rows it carries.
        ...(costEngine ? { costEngine } : {}),
        ...(correction ? { correction: true } : {}),
        allocations: chunk,
      };
      await this.post(payload, chunk.length);
    }
  }

  private async post(
    payload: KubernetesCostIngestPayload,
    rowCount: number,
  ): Promise<void> {
    for (let attempt: number = 0; attempt <= EXPORT_MAX_RETRIES; attempt++) {
      try {
        const result: HttpResult = await httpPostJson(
          this.endpoint,
          payload,
          {
            "x-oneuptime-token": ONEUPTIME_API_KEY,
          },
          { gzip: true },
        );

        if (result.statusCode === 401) {
          /*
           * Non-retryable (mirrors the OTLP endpoints): the token is
           * missing/revoked, so retrying cannot help. Surface loudly.
           */
          const authErr: ShipHttpError = Object.assign(
            new Error(
              "OneUptime rejected the ingestion token (HTTP 401). Create or copy a live key from Project Settings > Telemetry & APM > Ingestion Keys and redeploy the agent.",
            ),
            { retryable: false },
          );
          throw authErr;
        }

        if (result.statusCode < 200 || result.statusCode >= 300) {
          const httpErr: ShipHttpError = Object.assign(
            new Error(
              `OneUptime answered HTTP ${result.statusCode}: ${result.body.slice(0, 300)}`,
            ),
            {
              retryable: isRetryableCostStatus(result.statusCode),
              retryAfterMs: parseCostRetryAfterMs(result.retryAfter),
            },
          );
          throw httpErr;
        }

        this.lastShipOk = Date.now();
        this.lastShipErr = null;
        Logger.debug("shipped cost allocation batch", { rows: rowCount });
        return;
      } catch (err: unknown) {
        const message: string =
          err instanceof Error ? err.message : String(err);
        this.lastShipErr = message;

        /*
         * Retry ONLY transient HTTP statuses (408, 429, 5xx) and network/
         * timeout errors (where `retryable` is undefined). Permanent 4xx
         * responses (400, 401, 403, 404, 413, 422) fail immediately without
         * retry storms.
         */
        const shipErr: Partial<ShipHttpError> | undefined =
          err instanceof Error ? (err as Partial<ShipHttpError>) : undefined;
        const retryable: boolean = shipErr?.retryable !== false;
        if (!retryable || attempt >= EXPORT_MAX_RETRIES) {
          throw err instanceof Error ? err : new Error(message);
        }

        const backoff: number = computeCostRetryDelayMs(
          attempt,
          shipErr?.retryAfterMs,
        );
        Logger.warn("cost allocation ship failed; retrying", {
          rows: rowCount,
          attempt,
          backoffMs: backoff,
          error: message,
        });
        await sleep(backoff);
      }
    }
  }
}
