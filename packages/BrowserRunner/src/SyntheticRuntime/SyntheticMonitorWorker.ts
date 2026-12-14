import { Browser } from "playwright";
import SyntheticBrowser, { SyntheticBrowserSession } from "./SyntheticBrowser";
import SyntheticMonitorWorkerRun from "./SyntheticMonitorWorkerRun";
import {
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerResult,
  isSyntheticMonitorWorkerConfig,
} from "./SyntheticMonitorWorkerTypes";
import {
  SyntheticWorkerStartEnvelope,
  createWorkerFailureEnvelope,
  createWorkerSuccessEnvelope,
  isWorkerStartEnvelope,
} from "./WorkerProtocol";
import SyntheticEgressProxy from "./SyntheticEgressProxy";

let hasHandledMessage: boolean = false;
let activeBrowser: Browser | null = null;
let activeEgress: SyntheticEgressProxy | null = null;
let isShuttingDown: boolean = false;

for (const signal of ["SIGTERM", "SIGINT"] as const) {
  process.once(signal, (): void => {
    void closeForSignal(signal);
  });
}

process.once("message", (message: unknown): void => {
  if (hasHandledMessage) {
    return;
  }
  hasHandledMessage = true;

  const validation: {
    value: unknown;
    validateConfig: typeof isSyntheticMonitorWorkerConfig;
  } = {
    value: message,
    validateConfig: isSyntheticMonitorWorkerConfig,
  };

  if (!isWorkerStartEnvelope<SyntheticMonitorWorkerConfig>(validation)) {
    process.exitCode = 1;
    process.disconnect?.();
    return;
  }

  void runAndReply(validation.value);
});

async function runAndReply(
  envelope: SyntheticWorkerStartEnvelope<SyntheticMonitorWorkerConfig>,
): Promise<void> {
  try {
    const result: SyntheticMonitorWorkerResult =
      await SyntheticMonitorWorkerRun.execute({
        config: envelope.config,
        onLaunched: (browser: Browser): void => {
          activeBrowser = browser;
        },
        onStarted: (session: SyntheticBrowserSession): void => {
          activeEgress = session.egress;
        },
      });
    await sendMessage(
      createWorkerSuccessEnvelope({
        nonce: envelope.nonce,
        result,
      }),
    );
  } catch (error: unknown) {
    await sendMessage(
      createWorkerFailureEnvelope({
        nonce: envelope.nonce,
        error,
      }),
    );
  } finally {
    /*
     * Reply first, close second. The result is complete before the browser
     * closes, and closing used to come first: on storage that is slow to
     * acknowledge writes, a finished check then spent its last half-minute
     * waiting for the browser to flush, and could run out its deadline with
     * the answer already in hand.
     */
    const browser: Browser | null = activeBrowser;
    const egress: SyntheticEgressProxy | null = activeEgress;
    activeBrowser = null;
    activeEgress = null;
    if (browser) {
      // The egress proxy after the browser, whose connections it carries.
      await SyntheticBrowser.close(egress ? { browser, egress } : { browser });
    }
    process.disconnect?.();
  }
}

async function closeForSignal(signal: "SIGTERM" | "SIGINT"): Promise<void> {
  if (isShuttingDown) {
    return;
  }
  isShuttingDown = true;

  try {
    await activeBrowser?.close();
  } catch {
    // The parent follows with SIGKILL if graceful browser cleanup stalls.
  } finally {
    process.exit(signal === "SIGTERM" ? 0 : 1);
  }
}

async function sendMessage(message: unknown): Promise<void> {
  if (!process.send || !process.connected) {
    return;
  }

  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      process.send?.(message, (error: Error | null): void => {
        if (error) {
          reject(error);
          return;
        }
        resolve();
      });
    },
  );
}
