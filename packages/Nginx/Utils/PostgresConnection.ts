import DatastoreFailures, {
  Datastore,
  DatastoreFailure,
} from "Common/Server/Infrastructure/DatastoreFailure";
import GracefulShutdown from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";
import Sleep from "Common/Types/Sleep";

/*
 * The certificate sidecar's PostgreSQL connection, however long PostgreSQL
 * takes to answer (#12140).
 *
 * PostgresAppInstance.connect() gives up after about 50 seconds when
 * PostgreSQL does not answer. The sidecar used to exit then, and run.sh
 * started it again 5 seconds later, then 10, 20, 40 and every 60. nginx kept
 * serving, but in Kubernetes the liveness probe asks the sidecar's status
 * server, every 15 seconds, and three failures restart the container: nginx,
 * and all traffic, with it. An outage long enough for run.sh's delay to
 * reach 20 seconds did that.
 *
 * Now the sidecar keeps trying in the same process, with the same delays.
 * Its status server is up before it connects, so liveness keeps passing,
 * while readiness waits for the certificates' first copy (CertificateSync)
 * as before. connect() logs each failure itself.
 */

// The wait after each failed round, in seconds. The last one repeats.
export const CONNECT_RETRY_DELAYS_SECONDS: Array<number> = [5, 10, 20, 40, 60];

/*
 * Transient PostgreSQL startup waits (refused, timeout, starting up) log at
 * WARN for this many rounds and within this grace window before escalating to
 * ERROR, so routine container recreations and host reboots do not trip ERROR
 * log alerts while misconfigurations (wrong password, missing database, TLS)
 * still log at ERROR immediately.
 */
export const STARTUP_TRANSIENT_WARN_ROUNDS: number = 3;
export const STARTUP_TRANSIENT_WARN_WINDOW_MS: number = 60 * 1000;

const LOG_ATTRIBUTES: { service: string } = { service: "ingress" };

export default class PostgresConnection {
  public static async connectUntilConnected(data: {
    connect: () => Promise<unknown>;
    sleep?: ((milliseconds: number) => Promise<void>) | undefined;
  }): Promise<void> {
    const sleep: (milliseconds: number) => Promise<void> =
      data.sleep ||
      (async (milliseconds: number): Promise<void> => {
        await Sleep.sleep(milliseconds);
      });

    const startedAt: number = Date.now();

    for (let failedRounds: number = 0; ; failedRounds++) {
      try {
        await data.connect();
      } catch (error) {
        if (GracefulShutdown.isInProgress()) {
          logger.info(
            "The certificate sidecar stopped waiting for PostgreSQL: shutting down.",
            LOG_ATTRIBUTES,
          );
          return;
        }

        const delaySeconds: number =
          CONNECT_RETRY_DELAYS_SECONDS[
            Math.min(failedRounds, CONNECT_RETRY_DELAYS_SECONDS.length - 1)
          ]!;

        const failure: DatastoreFailure = DatastoreFailures.classify(
          Datastore.Postgres,
          error,
        );
        const withinTransientGrace: boolean =
          DatastoreFailures.isTransientStartupFailure(failure) &&
          failedRounds < STARTUP_TRANSIENT_WARN_ROUNDS &&
          Date.now() - startedAt < STARTUP_TRANSIENT_WARN_WINDOW_MS;

        const message: string = `The certificate sidecar could not connect to PostgreSQL. It tries again in ${delaySeconds} seconds. nginx keeps serving with the certificates on disk.`;

        if (withinTransientGrace) {
          logger.warn(message, LOG_ATTRIBUTES);
        } else {
          logger.error(message, LOG_ATTRIBUTES);
        }

        await sleep(delaySeconds * 1000);
        continue;
      }

      if (failedRounds > 0) {
        logger.info(
          `The certificate sidecar connected to PostgreSQL after ${failedRounds} failed ${failedRounds === 1 ? "round" : "rounds"}.`,
          LOG_ATTRIBUTES,
        );
      }

      return;
    }
  }
}
