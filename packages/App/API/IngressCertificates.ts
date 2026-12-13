import { Host } from "Common/Server/EnvironmentConfig";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import AcmeCertificateService from "Common/Server/Services/AcmeCertificateService";
import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import AcmeCertificate from "Common/Models/DatabaseModels/AcmeCertificate";
import BadDataException from "Common/Types/Exception/BadDataException";
import Domain from "Common/Types/Domain";
import { JSONObject } from "Common/Types/JSON";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import crypto from "crypto";

/*
 * THE INGRESS'S TLS CERTIFICATES (#12140)
 *
 * The ingress's certificate sidecar (rust/crates/ou-ingress/src/from_app.rs)
 * asks here for the certificates nginx serves, with the installation's
 * cluster key, instead of reading them from PostgreSQL itself. The certificates come
 * with their private keys, so only the cluster key opens this route, in the
 * header alone (ClusterKeyAuthorization), as it opens every route that
 * OneUptime's own services call.
 *
 * Two sets, as the sidecar copies them from the database where it cannot
 * ask here (rust/crates/ou-ingress/src/from_database.rs):
 *   - primary-host: the Let's Encrypt certificate of HOST, without its port,
 *     when it has been issued;
 *   - custom-domains: each status page's, dashboard's and form's domain with
 *     the certificate its owner uploaded, in that order, and then every other
 *     domain's Let's Encrypt certificate. A domain with an uploaded
 *     certificate is served with it, never with its Let's Encrypt one. The
 *     ACME account key's record is never sent, and neither is a certificate
 *     whose key cannot be read.
 *
 * The answer is one JSON object a line, written as the certificates are
 * read, a batch at a time, so neither side holds them all at once: a domain,
 * its certificate and its key on each line, and on the last line { end:
 * true, etag, unchanged, count }. The ETag is a SHA-256 of what the lines
 * carry. A request that sends the ETag of the set as it still is gets the
 * last line alone, with unchanged: true. A read that fails before the first
 * line is an error answer; one that fails after it ends the answer before
 * its last line, which the ingress counts for nothing.
 */

export enum IngressCertificateSet {
  PrimaryHost = "primary-host",
  CustomDomains = "custom-domains",
}

export interface IngressCertificate {
  domain: string;
  certificate: string;
  key: string;
}

export type IngressCertificateHandler = (
  certificate: IngressCertificate,
) => Promise<void> | void;

// The Let's Encrypt certificates read at once, as the ingress's database sidecar reads them (#12192).
export const ACME_CERTIFICATES_PER_BATCH: number = 500;

// How the ingress names the route's sets in its request.
export const INGRESS_CERTIFICATE_SETS: Array<string> = Object.values(
  IngressCertificateSet,
);

const LOG_ATTRIBUTES: { service: string } = {
  service: "ingress-certificates",
};

interface UploadedCertificateRow {
  fullDomain?: string | undefined;
  customCertificate?: string | undefined;
  customCertificateKey?: string | undefined;
}

interface UploadedCertificateKind {
  kind: string;
  read: () => Promise<Array<UploadedCertificateRow>>;
}

/*
 * The domains whose owners upload certificates, in the order the ingress's
 * database sidecar writes them: a domain two of them name ends with the
 * last one's. Each is read as WriteCustomCertsToDisk reads it.
 */
const UPLOADED_CERTIFICATE_KINDS: Array<UploadedCertificateKind> = [
  {
    kind: "status page",
    read: async (): Promise<Array<UploadedCertificateRow>> => {
      return await StatusPageDomainService.findAllBy({
        query: {
          isCustomCertificate: true,
          customCertificate: QueryHelper.notNull(),
          customCertificateKey: QueryHelper.notNull(),
        },
        select: {
          fullDomain: true,
          customCertificate: true,
          customCertificateKey: true,
        },
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    },
  },
  {
    kind: "dashboard",
    read: async (): Promise<Array<UploadedCertificateRow>> => {
      return await DashboardDomainService.findAllBy({
        query: {
          isCustomCertificate: true,
          customCertificate: QueryHelper.notNull(),
          customCertificateKey: QueryHelper.notNull(),
        },
        select: {
          fullDomain: true,
          customCertificate: true,
          customCertificateKey: true,
        },
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    },
  },
  {
    kind: "form",
    read: async (): Promise<Array<UploadedCertificateRow>> => {
      return await FormDomainService.findAllBy({
        query: {
          isCustomCertificate: true,
          customCertificate: QueryHelper.notNull(),
          customCertificateKey: QueryHelper.notNull(),
        },
        select: {
          fullDomain: true,
          customCertificate: true,
          customCertificateKey: true,
        },
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    },
  },
];

function domainOf(value: unknown): string {
  return value ? value.toString().trim().toLocaleLowerCase() : "";
}

export class IngressCertificates {
  // The set a request names, or a BadDataException.
  public static readSet(body: unknown): IngressCertificateSet {
    const set: unknown =
      body && typeof body === "object"
        ? (body as JSONObject)["set"]
        : undefined;

    if (typeof set !== "string" || !INGRESS_CERTIFICATE_SETS.includes(set)) {
      throw new BadDataException(
        `Name the set of certificates: ${INGRESS_CERTIFICATE_SETS.join(" or ")}.`,
      );
    }

    return set as IngressCertificateSet;
  }

  // The ETag a request sends, or "" for none.
  public static readEtag(body: unknown): string {
    const etag: unknown =
      body && typeof body === "object"
        ? (body as JSONObject)["etag"]
        : undefined;

    return typeof etag === "string" ? etag : "";
  }

  // Each certificate of a set, in the order the ingress writes them.
  public static async forEachCertificate(
    set: IngressCertificateSet,
    onCertificate: IngressCertificateHandler,
  ): Promise<void> {
    if (set === IngressCertificateSet.PrimaryHost) {
      await IngressCertificates.forEachPrimaryHostCertificate(onCertificate);
      return;
    }

    await IngressCertificates.forEachCustomDomainCertificate(onCertificate);
  }

  // A set's ETag: a SHA-256 of what its lines carry, in their order.
  public static async etagOf(set: IngressCertificateSet): Promise<string> {
    const hash: crypto.Hash = crypto.createHash("sha256");

    await IngressCertificates.forEachCertificate(
      set,
      (certificate: IngressCertificate): void => {
        IngressCertificates.addToEtag(hash, certificate);
      },
    );

    return hash.digest("hex");
  }

  // Answers a request for a set, one line at a time.
  public static async answer(data: {
    set: IngressCertificateSet;
    etag: string;
    res: ExpressResponse;
  }): Promise<void> {
    const { set, etag, res } = data;

    // The set as it still is: the last line alone.
    if (etag && (await IngressCertificates.etagOf(set)) === etag) {
      IngressCertificates.startAnswer(res);
      res.end(
        `${JSON.stringify({ end: true, etag: etag, unchanged: true, count: 0 })}\n`,
      );
      return;
    }

    const hash: crypto.Hash = crypto.createHash("sha256");
    let count: number = 0;

    try {
      await IngressCertificates.forEachCertificate(
        set,
        async (certificate: IngressCertificate): Promise<void> => {
          if (!res.headersSent) {
            IngressCertificates.startAnswer(res);
          }

          IngressCertificates.addToEtag(hash, certificate);
          count++;

          await IngressCertificates.writeLine(res, {
            domain: certificate.domain,
            certificate: certificate.certificate,
            key: certificate.key,
          });
        },
      );
    } catch (err) {
      if (!res.headersSent) {
        throw err;
      }

      // Too late for an error answer: the ingress sees it end before its last line.
      logger.error(
        `Stopped sending the ${set} certificates to the ingress after ${count} of them.`,
        LOG_ATTRIBUTES,
      );
      logger.error(err, LOG_ATTRIBUTES);
      res.destroy();
      return;
    }

    if (!res.headersSent) {
      IngressCertificates.startAnswer(res);
    }

    res.end(
      `${JSON.stringify({
        end: true,
        etag: hash.digest("hex"),
        unchanged: false,
        count: count,
      })}\n`,
    );
  }

  private static startAnswer(res: ExpressResponse): void {
    res.status(200);
    res.setHeader("Content-Type", "application/x-ndjson; charset=utf-8");
    // Private keys: never kept by anything between here and the ingress.
    res.setHeader("Cache-Control", "no-store");
  }

  private static addToEtag(
    hash: crypto.Hash,
    certificate: IngressCertificate,
  ): void {
    hash.update(
      `${JSON.stringify([certificate.domain, certificate.certificate, certificate.key])}\n`,
    );
  }

  // Writes a line, and waits while the ingress reads what it was sent.
  private static async writeLine(
    res: ExpressResponse,
    line: JSONObject,
  ): Promise<void> {
    if (res.write(`${JSON.stringify(line)}\n`)) {
      return;
    }

    await new Promise<void>(
      (resolve: () => void, reject: (error: Error) => void) => {
        const settle: (error?: Error) => void = (error?: Error): void => {
          res.off("drain", onDrain);
          res.off("close", onClose);

          if (error) {
            reject(error);
          } else {
            resolve();
          }
        };
        const onDrain: () => void = (): void => {
          settle();
        };
        const onClose: () => void = (): void => {
          settle(new Error("The ingress closed the connection."));
        };

        res.on("drain", onDrain);
        res.on("close", onClose);
      },
    );
  }

  private static async forEachPrimaryHostCertificate(
    onCertificate: IngressCertificateHandler,
  ): Promise<void> {
    /*
     * HOST without its port, as the app orders the certificate for it
     * (CoreSSL) and the ingress names its files.
     */
    const hostname: string = HostAddressUtil.stripPort(
      Host.trim().toLowerCase(),
    );

    if (
      !hostname ||
      !Domain.isValidDomain(hostname) ||
      AcmeCertificate.isInternalRecordDomain(hostname)
    ) {
      return;
    }

    const certificate: AcmeCertificate | null =
      await AcmeCertificateService.findOneBy({
        query: {
          domain: hostname,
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
      return;
    }

    await onCertificate({
      domain: hostname,
      certificate: certificate.certificate.toString(),
      key: certificate.certificateKey.toString(),
    });
  }

  private static async forEachCustomDomainCertificate(
    onCertificate: IngressCertificateHandler,
  ): Promise<void> {
    const domainsWithUploadedCertificates: Set<string> = new Set<string>();
    /*
     * A name two kinds hold is sent once, with the last kind's certificate:
     * the one the database sidecar's files end with.
     */
    const uploaded: Map<string, IngressCertificate> = new Map<
      string,
      IngressCertificate
    >();

    for (const kind of UPLOADED_CERTIFICATE_KINDS) {
      const rows: Array<UploadedCertificateRow> = (await kind.read())
        .map((row: UploadedCertificateRow) => {
          return { ...row, fullDomain: domainOf(row.fullDomain) };
        })
        .filter((row: UploadedCertificateRow) => {
          return Boolean(row.fullDomain);
        })
        // In the same order every time, so the set's ETag changes only with it.
        .sort((a: UploadedCertificateRow, b: UploadedCertificateRow) => {
          return a.fullDomain! < b.fullDomain!
            ? -1
            : a.fullDomain! > b.fullDomain!
              ? 1
              : 0;
        });

      for (const row of rows) {
        const domain: string = row.fullDomain!;

        domainsWithUploadedCertificates.add(domain);

        if (!row.customCertificate || !row.customCertificateKey) {
          logger.error(
            `Not sending the uploaded certificate of the ${kind.kind} domain ${domain} to the ingress: its certificate or key is missing.`,
            { ...LOG_ATTRIBUTES, domain: domain },
          );
          continue;
        }

        uploaded.set(domain, {
          domain: domain,
          certificate: row.customCertificate.toString(),
          key: row.customCertificateKey.toString(),
        });
      }
    }

    for (const certificate of uploaded.values()) {
      await onCertificate(certificate);
    }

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
      onBatch: async (certificates: Array<AcmeCertificate>): Promise<void> => {
        for (const certificate of certificates) {
          const domain: string = domainOf(certificate.domain);

          if (
            !domain ||
            AcmeCertificate.isInternalRecordDomain(domain) ||
            domainsWithUploadedCertificates.has(domain)
          ) {
            continue;
          }

          const certificatePem: string =
            certificate.certificate?.toString() || "";
          const keyPem: string = certificate.certificateKey?.toString() || "";

          /*
           * The key is kept encrypted at rest, and one encrypted under
           * another ENCRYPTION_SECRET reads back empty. Sent, it would take
           * the domain off HTTPS: the ingress keeps the files it has.
           */
          if (!certificatePem || !keyPem) {
            logger.error(
              `Not sending the Let's Encrypt certificate of ${domain} to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with.`,
              { ...LOG_ATTRIBUTES, domain: domain },
            );
            continue;
          }

          await onCertificate({
            domain: domain,
            certificate: certificatePem,
            key: keyPem,
          });
        }
      },
    });
  }
}

const router: ExpressRouter = Express.getRouter();

// The ingress's certificate sidecar (rust/crates/ou-ingress/src/from_app.rs), with the cluster key.
router.post(
  "/certificates",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      await IngressCertificates.answer({
        set: IngressCertificates.readSet(req.body),
        etag: IngressCertificates.readEtag(req.body),
        res: res,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
