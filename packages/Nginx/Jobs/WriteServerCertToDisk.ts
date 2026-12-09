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
import {
  HostCertificateFinding,
  HostCertificateRead,
  fixOf,
  readInIngress,
  settingsOf,
  whereOf,
} from "../HostCertificate";

const JOB_NAME: string = "CoreSSL:WritePrimaryHostCertificateToDisk";
const SERVER_CERTS_DIRECTORY: string = "/etc/nginx/certs/ServerCerts";

export default class WriteServerCertToDiskJob {
  // What was last said about your own certificate, until it can be served.
  private static ownCertificateProblem: string | null = null;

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
    /*
     * Your own certificate for HOST (SSL_CERTIFICATE_FILE and
     * SSL_CERTIFICATE_KEY_FILE, #12971), from its files rather than from
     * PostgreSQL, as CertificateFetch.js copies it: never the one Let's
     * Encrypt issued then.
     */
    if (settingsOf(process.env)) {
      await WriteServerCertToDiskJob.writeOwnCertificate();
      return true;
    }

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

  /*
   * Copies your own certificate for HOST into ServerCerts, and reloads
   * nginx when it changed (HostCertificate.js). A pair that cannot be
   * served is not copied, and is said once, until what is wrong with it
   * changes: nginx keeps serving what it has.
   */
  public static async writeOwnCertificate(): Promise<void> {
    const read: HostCertificateRead | null = readInIngress({
      env: process.env,
    });

    if (!read) {
      return;
    }

    if (!read.certificatePem || !read.keyPem) {
      const problem: string = read.findings
        .filter((entry: HostCertificateFinding): boolean => {
          return entry.level !== "ok";
        })
        .map((entry: HostCertificateFinding): string => {
          const fix: string = fixOf(entry.id, whereOf(process.env));

          return fix ? `${entry.message} ${fix}` : entry.message;
        })
        .join(" ");

      if (problem !== WriteServerCertToDiskJob.ownCertificateProblem) {
        WriteServerCertToDiskJob.ownCertificateProblem = problem;
        logger.error(
          `${JOB_NAME}: Not serving your own certificate for HOST: ${problem} Until it can be served, HOST keeps the certificate it has, and the files are read again every minute.`,
        );
      }

      return;
    }

    WriteServerCertToDiskJob.ownCertificateProblem = null;

    await LocalFile.makeDirectory(SERVER_CERTS_DIRECTORY);

    const wroteCertificate: boolean =
      await AtomicCertificateWriter.writeFileIfChanged({
        filePath: `${SERVER_CERTS_DIRECTORY}/${read.hostname}.crt`,
        content: read.certificatePem,
        isPrivateKey: false,
      });
    const wroteKey: boolean = await AtomicCertificateWriter.writeFileIfChanged({
      filePath: `${SERVER_CERTS_DIRECTORY}/${read.hostname}.key`,
      content: read.keyPem,
      isPrivateKey: true,
    });
    const changed: boolean = wroteCertificate || wroteKey;

    if (changed) {
      for (const entry of read.findings) {
        logger.info(`${JOB_NAME}: ${entry.message}`);
      }
    }

    try {
      await NginxConfigurator.ensurePrimarySslConfigured({
        hostname: read.hostname,
        forceReload: changed,
      });
    } catch (err) {
      logger.error(
        `${JOB_NAME}: failed to reload nginx for your own certificate of ${read.hostname}.`,
      );
      logger.error(err);
    }
  }
}
