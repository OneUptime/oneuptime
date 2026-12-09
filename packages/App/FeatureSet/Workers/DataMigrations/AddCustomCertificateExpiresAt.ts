import DataMigrationBase from "./DataMigrationBase";
import DashboardDomain from "Common/Models/DatabaseModels/DashboardDomain";
import FormDomain from "Common/Models/DatabaseModels/FormDomain";
import StatusPageDomain from "Common/Models/DatabaseModels/StatusPageDomain";
import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import UploadedCertificate from "Common/Server/Utils/CustomDomain/UploadedCertificate";
import logger from "Common/Server/Utils/Logger";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";

/*
 * WHEN EACH UPLOADED CERTIFICATE EXPIRES, FOR THE DOMAINS THAT HAD ONE
 * BEFORE IT WAS KEPT (#12972).
 *
 * A write that saves a status page's, a dashboard's or a form's uploaded
 * certificate keeps when it expires (customCertificateExpiresAt,
 * UploadedCertificate.normalize), so Setup health, the Custom Domains page
 * and Admin Health say so before it does. The rows saved before that are
 * read here once, a page at a time by id: each certificate's expiry, read
 * from the certificate. A certificate that cannot be read is left without
 * one - it keeps serving as it did, and nothing says it expires.
 *
 * Only the new column is written, as OneUptime, with no hook run and the
 * row's updatedAt left alone, and only while the domain still has the
 * certificate read: a certificate saved meanwhile kept its own expiry. One
 * row that cannot be written costs the others nothing; a page that cannot
 * be read fails the run, so the runner tries it again.
 */

// Domains read at a time.
export const PAGE_SIZE: number = LIMIT_MAX;

// What a domain's row holds of its certificate.
interface UploadedCertificateRow {
  id: ObjectID | null;
  customCertificate?: string | undefined;
}

interface DomainTable {
  kind: string;
  // A page of domains with a certificate and no expiry, after `cursor`.
  read: (cursor: ObjectID | null) => Promise<Array<UploadedCertificateRow>>;
  // Keeps the expiry while the domain still has this certificate.
  write: (data: {
    id: ObjectID;
    certificate: string;
    expiresAt: Date;
  }) => Promise<boolean>;
}

// Domains with a certificate and no expiry kept, after `cursor` by id.
function pageQuery(cursor: ObjectID | null): Record<string, unknown> {
  return {
    customCertificate: QueryHelper.notNull(),
    customCertificateExpiresAt: QueryHelper.isNull(),
    ...(cursor ? { _id: QueryHelper.greaterThan(cursor) } : {}),
  };
}

export default class AddCustomCertificateExpiresAt extends DataMigrationBase {
  public constructor() {
    super("AddCustomCertificateExpiresAt");
  }

  public override async migrate(): Promise<void> {
    await this.backFill({
      kind: "status page",
      read: async (
        cursor: ObjectID | null,
      ): Promise<Array<UploadedCertificateRow>> => {
        return await StatusPageDomainService.findBy({
          query: pageQuery(cursor) as Query<StatusPageDomain>,
          select: { _id: true, customCertificate: true },
          sort: { _id: SortOrder.Ascending },
          skip: 0,
          limit: PAGE_SIZE,
          props: { isRoot: true },
        });
      },
      write: async (data: {
        id: ObjectID;
        certificate: string;
        expiresAt: Date;
      }): Promise<boolean> => {
        return await StatusPageDomainService.compareAndSetColumnsByIdWithoutHooks(
          {
            id: data.id,
            data: { customCertificateExpiresAt: data.expiresAt },
            expectedData: { customCertificate: data.certificate },
            skipUpdateDateColumn: true,
          },
        );
      },
    });

    await this.backFill({
      kind: "dashboard",
      read: async (
        cursor: ObjectID | null,
      ): Promise<Array<UploadedCertificateRow>> => {
        return await DashboardDomainService.findBy({
          query: pageQuery(cursor) as Query<DashboardDomain>,
          select: { _id: true, customCertificate: true },
          sort: { _id: SortOrder.Ascending },
          skip: 0,
          limit: PAGE_SIZE,
          props: { isRoot: true },
        });
      },
      write: async (data: {
        id: ObjectID;
        certificate: string;
        expiresAt: Date;
      }): Promise<boolean> => {
        return await DashboardDomainService.compareAndSetColumnsByIdWithoutHooks(
          {
            id: data.id,
            data: { customCertificateExpiresAt: data.expiresAt },
            expectedData: { customCertificate: data.certificate },
            skipUpdateDateColumn: true,
          },
        );
      },
    });

    await this.backFill({
      kind: "form",
      read: async (
        cursor: ObjectID | null,
      ): Promise<Array<UploadedCertificateRow>> => {
        return await FormDomainService.findBy({
          query: pageQuery(cursor) as Query<FormDomain>,
          select: { _id: true, customCertificate: true },
          sort: { _id: SortOrder.Ascending },
          skip: 0,
          limit: PAGE_SIZE,
          props: { isRoot: true },
        });
      },
      write: async (data: {
        id: ObjectID;
        certificate: string;
        expiresAt: Date;
      }): Promise<boolean> => {
        return await FormDomainService.compareAndSetColumnsByIdWithoutHooks({
          id: data.id,
          data: { customCertificateExpiresAt: data.expiresAt },
          expectedData: { customCertificate: data.certificate },
          skipUpdateDateColumn: true,
        });
      },
    });
  }

  private async backFill(table: DomainTable): Promise<void> {
    let cursor: ObjectID | null = null;
    let written: number = 0;
    let changedMeanwhile: number = 0;
    let unreadable: number = 0;
    let failed: number = 0;

    while (true) {
      const rows: Array<UploadedCertificateRow> = await table.read(cursor);

      if (rows.length === 0) {
        break;
      }

      for (const row of rows) {
        if (!row.id) {
          continue;
        }

        // A row it cannot read or write is not read again.
        cursor = row.id;

        const certificate: string | undefined = row.customCertificate;
        const expiresAt: Date | null =
          UploadedCertificate.expiryOf(certificate);

        if (typeof certificate !== "string" || !expiresAt) {
          unreadable++;
          continue;
        }

        try {
          const isWritten: boolean = await table.write({
            id: row.id,
            certificate: certificate,
            expiresAt: expiresAt,
          });

          if (isWritten) {
            written++;
          } else {
            changedMeanwhile++;
          }
        } catch (err) {
          failed++;

          logger.error(
            `AddCustomCertificateExpiresAt: could not keep the expiry of ${table.kind} domain ${row.id.toString()}: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      }

      if (rows.length < PAGE_SIZE) {
        break;
      }
    }

    logger.info(
      `AddCustomCertificateExpiresAt: kept the expiry of ${written} ${table.kind} domain certificate(s); ${changedMeanwhile} changed meanwhile; ${unreadable} could not be read and keep none; ${failed} could not be written.`,
    );
  }

  public override async rollback(): Promise<void> {
    // Nothing to undo: the expiry is read from the certificate kept.
    return;
  }
}
