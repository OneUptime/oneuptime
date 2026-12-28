import BrowserRun, {
  BrowserRunRequest,
  BrowserRunResponse,
  parseBrowserRunRequest,
} from "./BrowserRun";
import { BrowserRunnerSettings } from "./BrowserRunnerSettings";
import ProcessTreeMemory from "./SyntheticRuntime/ProcessTreeMemory";
import SyntheticBrowserTrust, {
  SyntheticBrowserTrustResult,
} from "./SyntheticRuntime/SyntheticBrowserTrust";
import logger from "./Utils/Logger";
import crypto from "crypto";
import fs from "fs";
import http from "http";
import path from "path";

/*
 * THE BROWSER RUNNER'S HTTP SERVER (#14006).
 *
 * POST /run takes one synthetic check from the Rust probe beside it and
 * answers with its result (BrowserRun). GET /healthz says it is up.
 *
 * Only the probe may submit a check: every POST must carry the runner's key,
 * `Authorization: Bearer <key>`, or it is refused before its body is read.
 * The key is PROBE_BROWSER_RUNNER_KEY, or, when that is not set, one the
 * runner makes as it starts and writes to PROBE_BROWSER_RUNNER_KEY_FILE, a
 * file only its own user may read, for a probe sharing that directory to
 * read. The runner listens on 127.0.0.1 unless BIND_HOST says otherwise.
 */

// No check's script comes near this; anything larger is refused unread.
export const MAX_REQUEST_BYTES: number = 16 * 1024 * 1024;

// How long a client may take to send a request: a check's own time is the answer's.
const REQUEST_TIMEOUT_IN_MS: number = 60_000;

export class BrowserRunnerKeyError extends Error {}

/*
 * The key every submission must carry: PROBE_BROWSER_RUNNER_KEY, else a new
 * one written to PROBE_BROWSER_RUNNER_KEY_FILE. Throws when neither is set:
 * a runner nothing may submit to, or anything may, is no use.
 */
export function establishKey(
  settings: Pick<BrowserRunnerSettings, "key" | "keyFile">,
): string {
  if (settings.key) {
    return settings.key;
  }

  if (!settings.keyFile) {
    throw new BrowserRunnerKeyError(
      "Set PROBE_BROWSER_RUNNER_KEY, the key the probe sends with each check, or PROBE_BROWSER_RUNNER_KEY_FILE, a file the runner writes a key of its own to for the probe to read.",
    );
  }

  const key: string = crypto.randomBytes(32).toString("hex");
  const directory: string = path.dirname(settings.keyFile);
  const temporaryFile: string = path.join(
    directory,
    `.${path.basename(settings.keyFile)}.${process.pid}.tmp`,
  );

  try {
    fs.mkdirSync(directory, { recursive: true });
    fs.writeFileSync(temporaryFile, `${key}\n`, { mode: 0o600 });
    // Whole or not at all: the probe reads it for each check.
    fs.renameSync(temporaryFile, settings.keyFile);
  } catch (error: unknown) {
    try {
      fs.rmSync(temporaryFile, { force: true });
    } catch {
      // Its directory is not one: there is nothing to remove.
    }
    throw new BrowserRunnerKeyError(
      `Could not write the browser runner's key to ${settings.keyFile} (${error instanceof Error ? error.message : String(error)}).`,
    );
  }

  return key;
}

// Whether `header` carries `key`, compared in constant time.
export function carriesKey(header: string | undefined, key: string): boolean {
  const match: RegExpMatchArray | null = (header || "").match(
    /^Bearer[ ]+(\S+)\s*$/i,
  );

  if (!match) {
    return false;
  }

  const given: Buffer = crypto.createHash("sha256").update(match[1]!).digest();
  const expected: Buffer = crypto.createHash("sha256").update(key).digest();
  return crypto.timingSafeEqual(given, expected);
}

function send(
  res: http.ServerResponse,
  status: number,
  body: unknown,
  headers: http.OutgoingHttpHeaders = {},
): void {
  const payload: string = JSON.stringify(body);
  res.writeHead(status, {
    "content-type": "application/json",
    "content-length": Buffer.byteLength(payload),
    ...headers,
  });
  res.end(payload);
}

function readBody(req: http.IncomingMessage): Promise<Buffer | null> {
  return new Promise<Buffer | null>(
    (
      resolve: (body: Buffer | null) => void,
      reject: (error: Error) => void,
    ) => {
      const chunks: Array<Buffer> = [];
      let size: number = 0;
      let tooLarge: boolean = false;

      req.on("data", (chunk: Buffer) => {
        size += chunk.length;

        if (size > MAX_REQUEST_BYTES) {
          tooLarge = true;
          chunks.length = 0;
          return;
        }

        if (!tooLarge) {
          chunks.push(chunk);
        }
      });
      req.on("end", () => {
        resolve(tooLarge ? null : Buffer.concat(chunks));
      });
      req.on("error", reject);
    },
  );
}

export interface BrowserRunnerServerOptions {
  key: string;
  run: (request: BrowserRunRequest) => Promise<BrowserRunResponse>;
  maxScriptTimeoutInMs: number;
  /*
   * Effective concurrent synthetic check limit exposed on GET/HEAD /healthz
   * and via `x-browser-runner-concurrency` so `ou-probe` syncs its own cap.
   */
  concurrency?: number | undefined;
}

export function createBrowserRunnerServer(
  options: BrowserRunnerServerOptions,
): http.Server {
  const concurrency: number | undefined =
    typeof options.concurrency === "number" &&
    Number.isSafeInteger(options.concurrency) &&
    options.concurrency >= 1
      ? options.concurrency
      : undefined;
  const concurrencyHeaders: http.OutgoingHttpHeaders =
    concurrency !== undefined
      ? { "x-browser-runner-concurrency": String(concurrency) }
      : {};

  const server: http.Server = http.createServer(
    (req: http.IncomingMessage, res: http.ServerResponse) => {
      const url: string = (req.url || "").split("?")[0] || "";

      if (
        url === "/healthz" &&
        (req.method === "GET" || req.method === "HEAD")
      ) {
        send(
          res,
          200,
          concurrency !== undefined
            ? { status: "ok", concurrency }
            : { status: "ok" },
          concurrencyHeaders,
        );
        return;
      }

      if (url !== "/run") {
        send(res, 404, { error: "Not found." });
        return;
      }

      if (req.method !== "POST") {
        send(res, 405, { error: "Use POST." }, { allow: "POST" });
        return;
      }

      // Refused unread: Node.js discards the body once the answer is sent.
      if (!carriesKey(req.headers.authorization, options.key)) {
        send(
          res,
          401,
          { error: "The browser runner's key is missing or wrong." },
          { "www-authenticate": "Bearer" },
        );
        return;
      }

      readBody(req)
        .then(async (body: Buffer | null) => {
          if (!body) {
            send(res, 413, {
              error: `The request is larger than ${MAX_REQUEST_BYTES} bytes.`,
            });
            return;
          }

          let parsed: unknown;

          try {
            parsed = JSON.parse(body.toString("utf8"));
          } catch {
            send(res, 400, { error: "The request is not JSON." });
            return;
          }

          const request: BrowserRunRequest | string = parseBrowserRunRequest(
            parsed,
            options.maxScriptTimeoutInMs,
          );

          if (typeof request === "string") {
            send(res, 400, { error: request });
            return;
          }

          send(res, 200, await options.run(request), concurrencyHeaders);
        })
        .catch((error: unknown) => {
          logger.error(error);

          if (!res.headersSent) {
            send(res, 500, { error: "The browser runner failed to run it." });
          } else {
            res.destroy();
          }
        });
    },
  );

  server.requestTimeout = REQUEST_TIMEOUT_IN_MS;
  return server;
}

/*
 * Starts the runner: makes its key, then listens. Resolves with the server
 * once it is listening.
 */
// The Node probe's words (packages/Probe/Index.ts).
export const CHROMIUM_SANDBOX_DISABLED_WARNING: string =
  "Synthetic Chromium OS sandbox is disabled. Install a Playwright-compatible seccomp profile and set PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED=true for defense in depth.";

export async function startBrowserRunner(
  settings: BrowserRunnerSettings,
  browserRun: BrowserRun = new BrowserRun({ settings }),
  installBrowserTrust: () => SyntheticBrowserTrustResult = (): SyntheticBrowserTrustResult => {
    return SyntheticBrowserTrust.install();
  },
): Promise<http.Server> {
  /*
   * The certificate authorities in the file NODE_EXTRA_CA_CERTS names, given
   * to both browsers before any check runs, as the Node probe gave them when
   * it started.
   */
  const browserTrust: SyntheticBrowserTrustResult = installBrowserTrust();
  const browserTrustLine: string | null =
    SyntheticBrowserTrust.describe(browserTrust);

  if (browserTrustLine) {
    logger.info(browserTrustLine);
  }

  for (const problem of browserTrust.problems) {
    logger.warn(problem);
  }

  // What the Node probe warned of its synthetic checks when it started.
  if (!settings.chromiumSandboxEnabled) {
    logger.warn(CHROMIUM_SANDBOX_DISABLED_WARNING);
  }

  const memoryWarning: string | null = ProcessTreeMemory.getStartupWarning();

  if (memoryWarning) {
    logger.warn(memoryWarning);
  }

  const key: string = establishKey(settings);
  const server: http.Server = createBrowserRunnerServer({
    key,
    run: (request: BrowserRunRequest): Promise<BrowserRunResponse> => {
      return browserRun.run(request);
    },
    maxScriptTimeoutInMs: settings.maxScriptTimeoutInMs,
    concurrency: settings.memoryBudget.concurrency,
  });

  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      server.once("error", reject);
      server.listen(settings.port, settings.bindHost, () => {
        server.off("error", reject);
        resolve();
      });
    },
  );

  // How it fitted its checks to its memory, as the Node probe said it.
  if (settings.memoryBudget.note) {
    if (settings.memoryBudget.noteIsWarning) {
      logger.warn(settings.memoryBudget.note);
    } else {
      logger.info(settings.memoryBudget.note);
    }
  }

  logger.info(
    `Browser runner listening on ${settings.bindHost}:${settings.port}, ${settings.memoryBudget.concurrency} checks at a time.`,
  );

  return server;
}
