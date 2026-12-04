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

    for (let failedRounds: number = 0; ; failedRounds++) {
      try {
        await data.connect();
      } catch {
        const delaySeconds: number =
          CONNECT_RETRY_DELAYS_SECONDS[
            Math.min(failedRounds, CONNECT_RETRY_DELAYS_SECONDS.length - 1)
          ]!;

        logger.error(
          `The certificate sidecar could not connect to PostgreSQL. It tries again in ${delaySeconds} seconds. nginx keeps serving with the certificates on disk.`,
          LOG_ATTRIBUTES,
        );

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
