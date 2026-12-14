import { startBrowserRunner } from "./BrowserRunnerServer";
import { readBrowserRunnerSettings } from "./BrowserRunnerSettings";
import logger from "Common/Server/Utils/Logger";
import type { Server } from "http";

/*
 * The browser runner (the oneuptime/browser-runner image): the process the
 * Rust probe hands its synthetic checks to (BrowserRunnerServer, #14006).
 */

const SHUTDOWN_GRACE_IN_MS: number = 25_000;

startBrowserRunner(readBrowserRunnerSettings())
  .then((server: Server) => {
    const stop: () => void = (): void => {
      // The checks running finish, up to the grace period; new ones are refused.
      server.close(() => {
        process.exit(0);
      });
      setTimeout(() => {
        process.exit(0);
      }, SHUTDOWN_GRACE_IN_MS).unref();
    };

    process.once("SIGTERM", stop);
    process.once("SIGINT", stop);
  })
  .catch((error: unknown) => {
    logger.error(
      `The browser runner did not start: ${error instanceof Error ? error.message : String(error)}`,
    );
    process.exit(1);
  });
