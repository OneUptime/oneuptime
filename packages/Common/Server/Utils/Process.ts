import logger from "./Logger";
import ProcessFaults from "./ProcessFaults";

process.on("exit", () => {
  logger.debug("Server Shutting Shutdown");
});

/*
 * An uncaught exception ends the process, after a short graceful shutdown,
 * so Docker or Kubernetes restarts it; a promise rejection nothing handled
 * is logged with its stack and counted (#12922).
 *
 * A crash of this process is written to stderr whatever LOG_LEVEL says,
 * unless it is OFF, chosen on purpose (#12873): each line ProcessFaults
 * writes is an OPERATOR_NOTICE, redacted as every line is. A LOG_LEVEL the
 * logger could not read once turned these off with every other line, and a
 * process that crashed said nothing at all.
 */
ProcessFaults.install();
