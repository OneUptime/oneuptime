import logger, { OPERATOR_NOTICE } from "./Logger";

process.on("exit", () => {
  logger.debug("Server Shutting Shutdown");
});

/*
 * A crash of this process is written to stderr whatever LOG_LEVEL says,
 * unless it is OFF, chosen on purpose (#12873): it is an OPERATOR_NOTICE,
 * redacted as every line is. A LOG_LEVEL the logger could not read once
 * turned these off with every other line, and a process that crashed said
 * nothing at all.
 */
process.on(
  "unhandledRejection",
  (reason: unknown, promise: Promise<unknown>) => {
    logger.error(
      "Unhandled rejection in server process occurred",
      OPERATOR_NOTICE,
    );
    logger.error(reason, OPERATOR_NOTICE);
    logger.error(promise, OPERATOR_NOTICE);
  },
);

process.on("uncaughtException", (err: Error) => {
  logger.error(
    "Uncaught exception in server process occurred",
    OPERATOR_NOTICE,
  );
  logger.error(err, OPERATOR_NOTICE);
});
