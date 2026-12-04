import AcmeWriteCertificatesJob from "./Jobs/AcmeWriteCertificates";
import WriteCustomCertsToDiskJob from "./Jobs/WriteCustomCertsToDisk";
import WriteServerCertToDiskJob from "./Jobs/WriteServerCertToDisk";
import CertificateSync from "./Utils/CertificateSync";
import NginxHealthCheck from "./Utils/NginxHealthCheck";
import PostgresConnection from "./Utils/PostgresConnection";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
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
       * traffic and serving TLS certificates from disk while Postgres is
       * down or refuses a rotated password, so the database must never
       * eject the entire ingress tier from the LoadBalancer. Certificate
       * sync jobs retry Postgres on their own schedule.
       *
       * What readiness does wait for is the certificates' first copy to
       * disk: a new pod starts without them, and serves no custom domain
       * until it has them. See CertificateSync.
       */
      await NginxHealthCheck.checkLocalNginxReady();
      CertificateSync.assertFirstCopyDone();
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

    /*
     * Connect to the database, however long it takes to answer: the status
     * server above keeps answering liveness meanwhile (PostgresConnection).
     */
    await PostgresConnection.connectUntilConnected({
      connect: async (): Promise<void> => {
        await PostgresAppInstance.connect();
      },
    });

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
