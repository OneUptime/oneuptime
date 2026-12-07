import DashboardDomainService from "../../Services/DashboardDomainService";
import FormDomainService from "../../Services/FormDomainService";
import StatusPageDomainService from "../../Services/StatusPageDomainService";
import QueryHelper from "../../Types/Database/QueryHelper";
import { CustomDomainPageKind } from "./CustomDomainPages";
import DashboardDomain from "../../../Models/DatabaseModels/DashboardDomain";
import FormDomain from "../../../Models/DatabaseModels/FormDomain";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE CERTIFICATES PROJECTS UPLOADED FOR THEIR CUSTOM DOMAINS THAT ARE
 * ABOUT TO EXPIRE (#12972).
 *
 * A status page's, a dashboard's or a form's custom domain served with a
 * certificate its owner uploaded keeps when that certificate expires
 * (customCertificateExpiresAt). Nobody renews it but its owner, whose
 * project's Setup health says so and whose owners are emailed (#12983).
 * Admin > Health > Network & domains counts the ones that expire within two
 * weeks, never naming them (#13012). One query per kind of page.
 */

// A custom domain served with an uploaded certificate, and when it expires.
export interface UploadedCertificateOfDomain {
  kind: CustomDomainPageKind;
  domainId: string;
  // In lower case.
  domain: string;
  projectId: string;
  // The status page, dashboard or form it serves.
  pageId: string;
  expiresAt: Date;
}

export default class UploadedCertificateExpiry {
  // Every domain whose uploaded certificate expires by `before`, expired ones included.
  public static async findExpiringBy(
    before: Date,
  ): Promise<Array<UploadedCertificateOfDomain>> {
    const query: {
      isCustomCertificate: boolean;
      customCertificateExpiresAt: unknown;
    } = {
      isCustomCertificate: true,
      customCertificateExpiresAt: QueryHelper.lessThanEqualTo(before),
    };

    const [statusPageDomains, dashboardDomains, formDomains]: [
      Array<StatusPageDomain>,
      Array<DashboardDomain>,
      Array<FormDomain>,
    ] = await Promise.all([
      StatusPageDomainService.findBy({
        query: query as never,
        select: {
          _id: true,
          fullDomain: true,
          projectId: true,
          statusPageId: true,
          customCertificateExpiresAt: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      }),
      DashboardDomainService.findBy({
        query: query as never,
        select: {
          _id: true,
          fullDomain: true,
          projectId: true,
          dashboardId: true,
          customCertificateExpiresAt: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      }),
      FormDomainService.findBy({
        query: query as never,
        select: {
          _id: true,
          fullDomain: true,
          projectId: true,
          formId: true,
          customCertificateExpiresAt: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      }),
    ]);

    const certificates: Array<UploadedCertificateOfDomain> = [];

    const add: (data: {
      kind: CustomDomainPageKind;
      domainId: ObjectID | null | undefined;
      fullDomain: string | undefined;
      projectId: ObjectID | undefined;
      pageId: ObjectID | undefined;
      expiresAt: Date | undefined;
    }) => void = (data: {
      kind: CustomDomainPageKind;
      domainId: ObjectID | null | undefined;
      fullDomain: string | undefined;
      projectId: ObjectID | undefined;
      pageId: ObjectID | undefined;
      expiresAt: Date | undefined;
    }): void => {
      const expiresAt: Date | null = data.expiresAt
        ? new Date(data.expiresAt)
        : null;

      if (
        !data.domainId ||
        !data.fullDomain ||
        !data.projectId ||
        !data.pageId ||
        !expiresAt ||
        Number.isNaN(expiresAt.getTime())
      ) {
        return;
      }

      certificates.push({
        kind: data.kind,
        domainId: data.domainId.toString(),
        domain: data.fullDomain.trim().toLowerCase(),
        projectId: data.projectId.toString(),
        pageId: data.pageId.toString(),
        expiresAt: expiresAt,
      });
    };

    for (const row of statusPageDomains) {
      add({
        kind: CustomDomainPageKind.StatusPage,
        domainId: row.id,
        fullDomain: row.fullDomain,
        projectId: row.projectId,
        pageId: row.statusPageId,
        expiresAt: row.customCertificateExpiresAt,
      });
    }

    for (const row of dashboardDomains) {
      add({
        kind: CustomDomainPageKind.Dashboard,
        domainId: row.id,
        fullDomain: row.fullDomain,
        projectId: row.projectId,
        pageId: row.dashboardId,
        expiresAt: row.customCertificateExpiresAt,
      });
    }

    for (const row of formDomains) {
      add({
        kind: CustomDomainPageKind.Form,
        domainId: row.id,
        fullDomain: row.fullDomain,
        projectId: row.projectId,
        pageId: row.formId,
        expiresAt: row.customCertificateExpiresAt,
      });
    }

    return certificates.sort(
      (
        a: UploadedCertificateOfDomain,
        b: UploadedCertificateOfDomain,
      ): number => {
        return a.expiresAt.getTime() - b.expiresAt.getTime();
      },
    );
  }
}
