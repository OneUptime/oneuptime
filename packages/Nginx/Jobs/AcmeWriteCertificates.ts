import { EVERY_FIFTEEN_MINUTE, EVERY_MINUTE } from "Common/Utils/CronTime";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import AcmeCertificateService from "Common/Server/Services/AcmeCertificateService";
import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import BasicCron from "Common/Server/Utils/BasicCron";
import LocalFile from "Common/Server/Utils/LocalFile";
import logger from "Common/Server/Utils/Logger";
import AcmeCertificate from "Common/Models/DatabaseModels/AcmeCertificate";
import AtomicCertificateWriter from "../Utils/AtomicCertificateWriter";
import CertificateSync, { CertificateJob } from "../Utils/CertificateSync";

type DomainRow = {
  fullDomain?: string | undefined;
};

/*
 * The certificates read at once: each row is a certificate chain and its
 * key, a few kilobytes.
 */
export const ACME_CERTIFICATES_PER_BATCH: number = 500;

export default class Jobs {
  /*
   * The custom domains whose owner uploaded a certificate, lower-cased.
   *
   * nginx serves one file per name, and WriteCustomCertsToDisk writes the
   * uploaded certificate to it. Such a domain usually still has a Let's
   * Encrypt certificate - its owner keeps it renewed, so switching back is
   * instant - and that one must not be written over the uploaded file, or
   * the two jobs overwrite each other's file every 15 minutes and the domain
   * serves whichever ran last. Same test as WriteCustomCertsToDisk: the
   * switch is on and both the certificate and its key are there.
   *
   * null when the domains cannot be read, and then every certificate is
   * written as before: a domain served the wrong certificate now and then is
   * better than every domain left without one.
   */
  public static async getDomainsWithUploadedCertificates(): Promise<Set<string> | null> {
    try {
      const [statusPageDomains, dashboardDomains, formDomains]: [
        Array<DomainRow>,
        Array<DomainRow>,
        Array<DomainRow>,
      ] = await Promise.all([
        StatusPageDomainService.findAllBy({
          query: {
            isCustomCertificate: true,
            customCertificate: QueryHelper.notNull(),
            customCertificateKey: QueryHelper.notNull(),
          },
          select: {
            fullDomain: true,
          },
          skip: 0,
          props: {
            isRoot: true,
          },
        }),
        DashboardDomainService.findAllBy({
          query: {
            isCustomCertificate: true,
            customCertificate: QueryHelper.notNull(),
            customCertificateKey: QueryHelper.notNull(),
          },
          select: {
            fullDomain: true,
          },
          skip: 0,
          props: {
            isRoot: true,
          },
        }),
        FormDomainService.findAllBy({
          query: {
            isCustomCertificate: true,
            customCertificate: QueryHelper.notNull(),
            customCertificateKey: QueryHelper.notNull(),
          },
          select: {
            fullDomain: true,
          },
          skip: 0,
          props: {
            isRoot: true,
          },
        }),
      ]);

      return new Set<string>(
        [...statusPageDomains, ...dashboardDomains, ...formDomains]
          .map((row: DomainRow) => {
            return row.fullDomain?.toString().trim().toLocaleLowerCase() || "";
          })
          .filter((domain: string) => {
            return domain.length > 0;
          }),
      );
    } catch (err) {
      logger.error(
        "Could not read which domains use an uploaded certificate; writing every Let's Encrypt certificate",
        {
          service: "ingress",
          job: "AcmeWriteCertificates",
        },
      );
      logger.error(err, {
        service: "ingress",
        job: "AcmeWriteCertificates",
      });

      return null;
    }
  }

  public static init(): void {
    BasicCron({
      jobName: "StatusPageCerts:WriteAcmeCertsToDisk",
      options: {
        schedule: IsDevelopment ? EVERY_MINUTE : EVERY_FIFTEEN_MINUTE,
        runOnStartup: true,
      },
      runFunction: async () => {
        await CertificateSync.run({
          job: CertificateJob.LetsEncrypt,
          copy: Jobs.writeAllCertificates,
        });
      },
    });
  }

  /*
   * Copies every custom domain's Let's Encrypt certificate to disk. Throws
   * when the certificates cannot be read; one domain whose files cannot be
   * written is logged and skipped.
   *
   * The certificates are read a batch at a time, in the order of their
   * primary key (forEachBatchByKeyset, #12192): each row carries a
   * certificate chain and its decrypted key, and every domain's at once
   * came to megabytes, every 15 minutes.
   */
  public static async writeAllCertificates(): Promise<boolean> {
    const domainsWithUploadedCertificates: Set<string> | null =
      await Jobs.getDomainsWithUploadedCertificates();

    let ensuredDirectory: boolean = false;

    await AcmeCertificateService.forEachBatchByKeyset({
      query: {},
      select: {
        domain: true,
        certificate: true,
        certificateKey: true,
      },
      props: {
        isRoot: true,
      },
      batchSize: ACME_CERTIFICATES_PER_BATCH,
      onBatch: async (certs: Array<AcmeCertificate>): Promise<void> => {
        for (const cert of certs) {
          const domain: string =
            cert.domain?.toString().trim().toLocaleLowerCase() || "";

          if (!domain || AcmeCertificate.isInternalRecordDomain(domain)) {
            continue;
          }

          if (domainsWithUploadedCertificates?.has(domain)) {
            logger.debug(
              `Not writing the Let's Encrypt certificate of ${domain}: it is served with the certificate its owner uploaded`,
              {
                service: "ingress",
                job: "AcmeWriteCertificates",
                domain: domain,
              },
            );
            continue;
          }

          const certificatePem: string = cert.certificate?.toString() || "";
          const certificateKeyPem: string =
            cert.certificateKey?.toString() || "";

          /*
           * The key is kept encrypted at rest, and one encrypted under
           * another ENCRYPTION_SECRET reads back empty. Written, it would
           * take the domain off HTTPS: the files on disk keep the last
           * certificate and key written, which still serve it. Neither is
           * logged.
           */
          if (!certificatePem || !certificateKeyPem) {
            logger.error(
              `Not writing the Let's Encrypt certificate of ${domain}: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with.`,
              {
                service: "ingress",
                job: "AcmeWriteCertificates",
                domain: domain,
              },
            );
            continue;
          }

          if (!ensuredDirectory) {
            ensuredDirectory = true;
            try {
              await LocalFile.makeDirectory("/etc/nginx/certs/StatusPageCerts");
            } catch (err) {
              // directory already exists, ignore.
              logger.error("Create directory err", {
                service: "ingress",
                job: "AcmeWriteCertificates",
              });
              logger.error(err, {
                service: "ingress",
                job: "AcmeWriteCertificates",
              });
            }
          }

          try {
            // Write atomically to disk only when the on-disk PEM bytes changed.
            const wroteCert: boolean =
              await AtomicCertificateWriter.writeFileIfChanged({
                filePath: `/etc/nginx/certs/StatusPageCerts/${domain}.crt`,
                content: certificatePem,
                isPrivateKey: false,
              });

            const wroteKey: boolean =
              await AtomicCertificateWriter.writeFileIfChanged({
                filePath: `/etc/nginx/certs/StatusPageCerts/${domain}.key`,
                content: certificateKeyPem,
                isPrivateKey: true,
              });

            if (wroteCert || wroteKey) {
              logger.debug(`Wrote custom certs to disk for domain: ${domain}`, {
                service: "ingress",
                job: "AcmeWriteCertificates",
                domain: domain,
              });
            }
          } catch (err) {
            // one domain that cannot be written must not keep the rest off disk.
            logger.error(
              `Could not write the Let's Encrypt certificate of ${domain}`,
              {
                service: "ingress",
                job: "AcmeWriteCertificates",
                domain: domain,
              },
            );
            logger.error(err, {
              service: "ingress",
              job: "AcmeWriteCertificates",
              domain: domain,
            });
          }
        }
      },
    });

    return true;
  }
}
