import { Host, ProvisionSsl } from "Common/Server/EnvironmentConfig";
import AcmeCertificate from "Common/Models/DatabaseModels/AcmeCertificate";
import AcmeCertificateService from "Common/Server/Services/AcmeCertificateService";
import BasicCron from "Common/Server/Utils/BasicCron";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import LocalFile from "Common/Server/Utils/LocalFile";
import logger from "Common/Server/Utils/Logger";
import Domain from "Common/Types/Domain";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import AtomicCertificateWriter, {
  NGINX_WORKER_USER,
  PRIVATE_KEY_FILE_MODE,
} from "../Utils/AtomicCertificateWriter";
import CertificateSync, { CertificateJob } from "../Utils/CertificateSync";
import NginxConfigurator from "../Utils/NginxConfigurator";

const JOB_NAME: string = "CoreSSL:WritePrimaryHostCertificateToDisk";
const SERVER_CERTS_DIRECTORY: string = "/etc/nginx/certs/ServerCerts";

export default class WriteServerCertToDiskJob {
  public static init(): void {
    BasicCron({
      jobName: JOB_NAME,
      options: {
        schedule: EVERY_MINUTE,
        runOnStartup: true,
      },
      runFunction: async () => {
        await CertificateSync.run({
          job: CertificateJob.PrimaryHost,
          copy: WriteServerCertToDiskJob.writePrimaryHostCertificate,
        });
      },
    });
  }

  /*
   * Copies the primary host's certificate to disk, when SSL is provisioned
   * and the certificate has been issued. True unless it throws: there is
   * nothing to wait for when either is not the case.
   */
  public static async writePrimaryHostCertificate(): Promise<boolean> {
    if (!ProvisionSsl) {
      logger.debug(`${JOB_NAME}: SSL provisioning disabled; skipping write.`);
      return true;
    }

    /*
     * HOST without its port, as the app orders the certificate for it
     * (CoreSSL) and run.sh's PRIMARY_DOMAIN names its files: an IPv6
     * address keeps its brackets.
     */
    const hostnameOnly: string = HostAddressUtil.stripPort(
      Host.trim().toLowerCase(),
    );

    if (!hostnameOnly) {
      logger.warn(
        `${JOB_NAME}: HOST environment variable is empty; cannot write certificate.`,
      );
      return true;
    }

    if (!Domain.isValidDomain(hostnameOnly)) {
      logger.warn(
        `${JOB_NAME}: HOST "${hostnameOnly}" is not a valid domain; skipping write.`,
      );
      return true;
    }

    const certificate: AcmeCertificate | null =
      await AcmeCertificateService.findOneBy({
        query: {
          domain: hostnameOnly,
        },
        select: {
          certificate: true,
          certificateKey: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!certificate?.certificate || !certificate.certificateKey) {
      logger.debug(
        `${JOB_NAME}: certificate data not yet available for ${hostnameOnly}; will retry later.`,
      );
      return true;
    }

    await LocalFile.makeDirectory(SERVER_CERTS_DIRECTORY);

    const certificatePath: string = `${SERVER_CERTS_DIRECTORY}/${hostnameOnly}.crt`;
    const keyPath: string = `${SERVER_CERTS_DIRECTORY}/${hostnameOnly}.key`;

    const certificatePem: string = certificate.certificate.toString();
    const certificateKeyPem: string = certificate.certificateKey.toString();

    const existingCertificate: string | null = (await LocalFile.doesFileExist(
      certificatePath,
    ))
      ? await LocalFile.read(certificatePath)
      : null;
    const existingKey: string | null = (await LocalFile.doesFileExist(keyPath))
      ? await LocalFile.read(keyPath)
      : null;

    const certificateChanged: boolean =
      existingCertificate !== certificatePem ||
      existingKey !== certificateKeyPem;

    if (!certificateChanged) {
      await LocalFile.ensurePermissions(keyPath, {
        mode: PRIVATE_KEY_FILE_MODE,
        ownerUser: NGINX_WORKER_USER,
      });
      logger.debug(
        `${JOB_NAME}: certificate for ${hostnameOnly} already up to date; no changes written.`,
      );
      try {
        await NginxConfigurator.ensurePrimarySslConfigured({
          hostname: hostnameOnly,
          forceReload: false,
        });
      } catch (err) {
        logger.error(
          `${JOB_NAME}: failed to ensure nginx configuration for ${hostnameOnly} while certificate unchanged.`,
        );
        logger.error(err);
      }
      return true;
    }

    await AtomicCertificateWriter.writeFile({
      filePath: certificatePath,
      content: certificatePem,
      isPrivateKey: false,
    });
    await AtomicCertificateWriter.writeFile({
      filePath: keyPath,
      content: certificateKeyPem,
      isPrivateKey: true,
    });

    logger.debug(`${JOB_NAME}: wrote certificate for ${hostnameOnly} to disk.`);

    try {
      await NginxConfigurator.ensurePrimarySslConfigured({
        hostname: hostnameOnly,
        forceReload: true,
      });
    } catch (err) {
      logger.error(
        `${JOB_NAME}: failed to reload nginx after writing certificate for ${hostnameOnly}.`,
      );
      logger.error(err);
    }

    return true;
  }
}
