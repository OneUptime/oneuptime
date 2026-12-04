/* eslint-disable no-console */
import logger from "./Logger";
import ProcessFaults from "./ProcessFaults";

process.on("exit", () => {
  logger.debug("Server Shutting Shutdown");
});

/*
 * An uncaught exception ends the process, after a short graceful shutdown,
 * so Docker or Kubernetes restarts it; a promise rejection nothing handled
 * is logged with its stack and counted (#12922).
 */
ProcessFaults.install();
