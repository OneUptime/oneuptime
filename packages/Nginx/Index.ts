import AcmeWriteCertificatesJob from "./Jobs/AcmeWriteCertificates";
import WriteCustomCertsToDiskJob from "./Jobs/WriteCustomCertsToDisk";
import WriteServerCertToDiskJob from "./Jobs/WriteServerCertToDisk";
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
      // Ready only while Postgres, which the certificate jobs read, is reachable.
      return await InfrastructureStatus.checkStatusWithRetry({
        checkClickhouseStatus: false,
        checkPostgresStatus: true,
        checkRedisStatus: false,
        retryCount: 3,
      });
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
