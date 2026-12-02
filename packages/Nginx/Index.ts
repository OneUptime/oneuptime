import AcmeWriteCertificatesJob from "./Jobs/AcmeWriteCertificates";
import WriteCustomCertsToDiskJob from "./Jobs/WriteCustomCertsToDisk";
import WriteServerCertToDiskJob from "./Jobs/WriteServerCertToDisk";
import NginxHealthCheck from "./Utils/NginxHealthCheck";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import InfrastructureStatus from "Common/Server/Infrastructure/Status";
import logger from "Common/Server/Utils/Logger";
import App from "Common/Server/Utils/StartServer";
import Telemetry from "Common/Server/Utils/Telemetry";
import Profiling from "Common/Server/Utils/Profiling";

process.env["SERVICE_NAME"] = "ingress";

const APP_NAME: string = process.env["SERVICE_NAME"];

const init: PromiseVoidFunction = async (): Promise<void> => {
  try {
    Telemetry.init({
      serviceName: APP_NAME,
    });

    Profiling.init({
      serviceName: APP_NAME,
    });
    const readyCheck: PromiseVoidFunction = async (): Promise<void> => {
      /*
       * Decoupled from PostgreSQL (issue #12032): nginx continues proxying
       * traffic and serving cached TLS certificates from disk during a brief
       * Postgres hiccup, so a transient DB blip must never eject the entire
       * ingress tier from the LoadBalancer. Certificate sync jobs retry
       * Postgres on their own schedule.
       */
      await InfrastructureStatus.checkStatusWithRetry({
        checkClickhouseStatus: false,
        checkPostgresStatus: false,
        checkRedisStatus: false,
        retryCount: 1,
      });
      await NginxHealthCheck.checkLocalNginxReady();
    };

    // init the app
    await App.init({
      appName: APP_NAME,
      port: undefined,
      isFrontendApp: false,
      statusOptions: {
        // Liveness must not depend on a datastore: see StatusAPIOptions.
        liveCheck: async () => {},
        readyCheck: readyCheck,
      },
    });

    // connect to the database.
    await PostgresAppInstance.connect();

    AcmeWriteCertificatesJob.init();
    WriteCustomCertsToDiskJob.init();
    WriteServerCertToDiskJob.init();

    // add default routes
    await App.addDefaultRoutes();
  } catch (err) {
    logger.error("App Init Failed:", { service: APP_NAME });
    logger.error(err, { service: APP_NAME });
    throw err;
  }
};

init().catch((err: Error) => {
  logger.error(err, { service: APP_NAME });
  logger.error("Exiting node process", { service: APP_NAME });
  process.exit(1);
});
