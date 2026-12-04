import { AsyncLocalStorage } from "async_hooks";
import axios, {
  AxiosAdapter,
  AxiosResponse,
  InternalAxiosRequestConfig,
} from "axios";
import {
  CertificateOrderNetworkFailure,
  CertificateOrderProblem,
} from "./CertificateOrderError";

/*
 * WHAT ONE CERTIFICATE ORDER'S REQUESTS MET, FOR ITS ERROR (#12969).
 *
 * acme-client 5.4 sends every request through an axios instance of its own
 * (acme.axios) and, when a request gets no answer at all - Let's Encrypt out
 * of reach, a refused connection to the domain's own challenge - retries it
 * and then throws "Cannot read properties of undefined (reading 'config')":
 * the reason is gone. And it keeps only the detail of Let's Encrypt's
 * problem, not its type. So each of its requests goes through a wrapped
 * adapter (traceAxiosRequest, a request interceptor of acme.axios), and
 * while an order runs (run) the requests it makes leave here the last one
 * that got no answer and Let's Encrypt's last problem, for
 * CertificateOrderError to read. Orders run side by side; each keeps its
 * own trace (AsyncLocalStorage).
 *
 * The wrapper also keeps a rate-limited order from waiting: acme-client
 * retries a 429 after its Retry-After, which Let's Encrypt sets to the
 * hours or days until the limit passes, five times over - an order that
 * held its name's lock and never ended, so the failure was never recorded.
 * A 429 that asks to wait longer than a minute is not retried: the order
 * fails at once with Let's Encrypt's reason and its time, and the backoff
 * of CertificateOrderFailures orders the name again later.
 */
export interface CertificateOrderTraceData {
  networkFailure?: CertificateOrderNetworkFailure | undefined;
  problem?: CertificateOrderProblem | undefined;
}

const ACME_PROBLEM_PREFIX: string = "urn:ietf:params:acme:error:";

interface RetriedRequestConfig extends InternalAxiosRequestConfig {
  retryAttempt?: number | undefined;
}

// A Retry-After given in seconds, not as a date.
const SECONDS_PATTERN: RegExp = /^\d+$/;

export default class CertificateOrderTrace {
  public static readonly LONGEST_RETRY_AFTER_IN_SECONDS: number = 60;

  private static readonly storage: AsyncLocalStorage<CertificateOrderTraceData> =
    new AsyncLocalStorage<CertificateOrderTraceData>();

  private static readonly wrappedAdapters: WeakSet<AxiosAdapter> =
    new WeakSet<AxiosAdapter>();

  // Runs an order with its trace: the requests it makes fill it in.
  public static run<T>(
    trace: CertificateOrderTraceData,
    order: () => Promise<T>,
  ): Promise<T> {
    return CertificateOrderTrace.storage.run(trace, order);
  }

  /*
   * A request interceptor of acme.axios: the request goes through the
   * adapter it would have used, wrapped. A retry comes back with the
   * wrapped one, and keeps it.
   */
  public static traceAxiosRequest<T extends InternalAxiosRequestConfig>(
    config: T,
  ): T {
    if (
      typeof config.adapter === "function" &&
      CertificateOrderTrace.wrappedAdapters.has(config.adapter)
    ) {
      return config;
    }

    config.adapter = CertificateOrderTrace.wrapAdapter(
      axios.getAdapter(config.adapter || axios.defaults.adapter),
    );

    return config;
  }

  public static wrapAdapter(adapter: AxiosAdapter): AxiosAdapter {
    const wrapped: AxiosAdapter = async (
      config: InternalAxiosRequestConfig,
    ): Promise<AxiosResponse> => {
      try {
        const response: AxiosResponse = await adapter(config);

        CertificateOrderTrace.readResponse(response, config);

        return response;
      } catch (err) {
        /*
         * acme-client has axios reject every answer (its validateStatus
         * says false) and settles them itself: an error with a response is
         * an answer.
         */
        const response: AxiosResponse | undefined =
          err && typeof err === "object"
            ? (err as { response?: AxiosResponse | undefined }).response
            : undefined;

        if (response) {
          CertificateOrderTrace.readResponse(response, config);
        } else {
          CertificateOrderTrace.recordNetworkFailure(err, config);
        }

        throw err;
      }
    };

    CertificateOrderTrace.wrappedAdapters.add(wrapped);

    return wrapped;
  }

  // Seconds to wait, from a Retry-After header: seconds, or an HTTP date.
  public static readRetryAfterInSeconds(
    header: unknown,
    now: Date = new Date(),
  ): number {
    const value: string = String(header ?? "").trim();

    if (!value) {
      return 0;
    }

    if (SECONDS_PATTERN.test(value)) {
      return Number(value);
    }

    const at: number = Date.parse(value);

    return isNaN(at) ? 0 : Math.max(0, Math.ceil((at - now.getTime()) / 1000));
  }

  private static readResponse(
    response: AxiosResponse,
    config: InternalAxiosRequestConfig,
  ): void {
    if (
      response.status === 429 &&
      CertificateOrderTrace.readRetryAfterInSeconds(
        response.headers?.["retry-after"],
      ) > CertificateOrderTrace.LONGEST_RETRY_AFTER_IN_SECONDS
    ) {
      /*
       * acme-client counts its retries on the request's config and stops
       * past acmeSettings.retryMaxAttempts: this one has used them all.
       */
      (config as RetriedRequestConfig).retryAttempt = Number.MAX_SAFE_INTEGER;
    }

    const trace: CertificateOrderTraceData | undefined =
      CertificateOrderTrace.storage.getStore();

    if (!trace) {
      return;
    }

    const problem: CertificateOrderProblem | null =
      CertificateOrderTrace.problemOf(response);

    if (problem) {
      trace.problem = problem;
    }
  }

  /*
   * Let's Encrypt's problem in an answer: an error answer's own problem
   * document, or the error of a challenge or authorization it found invalid.
   */
  private static problemOf(
    response: AxiosResponse,
  ): CertificateOrderProblem | null {
    const data: unknown = response.data;

    if (!data || typeof data !== "object") {
      return null;
    }

    const body: {
      type?: unknown;
      detail?: unknown;
      status?: unknown;
      error?: { type?: unknown; detail?: unknown } | undefined;
    } = data as {
      type?: unknown;
      detail?: unknown;
      status?: unknown;
      error?: { type?: unknown; detail?: unknown } | undefined;
    };

    if (
      response.status >= 400 &&
      typeof body.type === "string" &&
      body.type.startsWith(ACME_PROBLEM_PREFIX)
    ) {
      return {
        type: body.type,
        detail: typeof body.detail === "string" ? body.detail : "",
      };
    }

    if (
      body.status === "invalid" &&
      body.error &&
      typeof body.error.type === "string"
    ) {
      return {
        type: body.error.type,
        detail: typeof body.error.detail === "string" ? body.error.detail : "",
      };
    }

    return null;
  }

  private static recordNetworkFailure(
    err: unknown,
    config: InternalAxiosRequestConfig,
  ): void {
    const trace: CertificateOrderTraceData | undefined =
      CertificateOrderTrace.storage.getStore();

    if (!trace) {
      return;
    }

    const code: unknown =
      err && typeof err === "object"
        ? (err as { code?: unknown }).code
        : undefined;

    trace.networkFailure = {
      url: typeof config.url === "string" ? config.url : "",
      code: typeof code === "string" ? code : undefined,
      message: err instanceof Error ? err.message : String(err),
    };
  }
}
