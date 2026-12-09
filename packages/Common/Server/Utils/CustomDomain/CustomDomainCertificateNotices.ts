import {
  CustomDomainCertificateEmails,
  DashboardClientUrl,
} from "../../EnvironmentConfig";
import DashboardDomainService from "../../Services/DashboardDomainService";
import FormDomainService from "../../Services/FormDomainService";
import ProjectService from "../../Services/ProjectService";
import StatusPageDomainService from "../../Services/StatusPageDomainService";
import CertificateOrderFailures, {
  CertificateOrderFailure,
} from "../Greenlock/CertificateOrderFailures";
import CertificateOwners from "../Greenlock/CertificateOwners";
import GreenlockUtil from "../Greenlock/Greenlock";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { CustomDomainPageKind } from "./CustomDomainPages";
import AcmeCertificate from "../../../Models/DatabaseModels/AcmeCertificate";
import DashboardDomain from "../../../Models/DatabaseModels/DashboardDomain";
import FormDomain from "../../../Models/DatabaseModels/FormDomain";
import Project from "../../../Models/DatabaseModels/Project";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import URL from "../../../Types/API/URL";
import CertificateOrderFailureCauseUtil, {
  CertificateOrderFailureCause,
  CertificateOrderFailureFact,
  CertificateOrderFailureSide,
} from "../../../Types/CustomDomain/CertificateOrderFailureCause";
import CustomDomainCertificateNoticeUtil, {
  CustomDomainCertificateFacts,
  CustomDomainCertificateNotice,
  CustomDomainCertificateNoticeState,
  CustomDomainCertificateNoticeStep,
  CustomDomainCertificateProblem,
  formatCertificateNoticeTime,
} from "../../../Types/CustomDomain/CustomDomainCertificateNotice";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import SafeHtml from "../../../Types/SafeHtml";

/*
 * THE DAILY RUN THAT TELLS A PROJECT'S OWNERS OF ITS CUSTOM DOMAINS'
 * CERTIFICATES (#12983; what is told, and when: CustomDomainCertificateNotice).
 *
 * Once a day it reads every status page, dashboard and form domain, the
 * free certificate each has, the last failed order of each and of HOST,
 * and whose move each failure is - over all of them at once, so port 80
 * closed for every domain is the server's, not each project's. Each row
 * keeps what was found (certificateNotice), written only on a change and
 * without touching the row's updatedAt, which the CNAME sweeps read as the
 * time since the domain last changed (CnameCheckSchedule).
 *
 * Then each project whose owners have something new to hear gets one
 * email, naming every such domain: the page it serves, why, the date it
 * stops opening over HTTPS, and its Custom Domains page. It goes the way
 * every other notice to a project's owners goes
 * (ProjectService.sendEmailToProjectOwners). One run at a time (its
 * CronLock), and the notice is marked told before the email is sent, so a
 * run stopped part way never tells it twice; an email the mail service
 * cannot take is not sent again, and the project's Setup health keeps
 * saying it all the same. CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false sends
 * nothing; the rows still keep what was found, for Setup health.
 */

// A custom domain as the run reads it.
export interface CustomDomainCertificateNoticeRow {
  kind: CustomDomainPageKind;
  id: string;
  // As the certificate table keeps it (CertificateOrderFailures.normalizeDomain).
  domain: string;
  projectId: string;
  // The status page, dashboard or form it serves.
  pageId: string;
  pageName: string;
  isCustomCertificate: boolean;
  uploadedCertificateExpiresAt: Date | null;
  notice: CustomDomainCertificateNotice | null;
}

// A domain its project's owners are emailed of.
export interface CustomDomainCertificateNoticeToTell {
  row: CustomDomainCertificateNoticeRow;
  notice: CustomDomainCertificateNotice;
}

export interface CustomDomainCertificateNoticeRunResult {
  // Rows whose notice changed.
  written: number;
  // Domains whose owners were emailed of them.
  told: number;
  // Projects emailed: one email each.
  emailedProjects: number;
}

const TABLE_BY_KIND: Readonly<Record<CustomDomainPageKind, string>> = {
  [CustomDomainPageKind.StatusPage]: "StatusPageDomain",
  [CustomDomainPageKind.Dashboard]: "DashboardDomain",
  [CustomDomainPageKind.Form]: "FormDomain",
};

// The page a domain serves, as the email names it.
const PAGE_WORDS: Readonly<Record<CustomDomainPageKind, string>> = {
  [CustomDomainPageKind.StatusPage]: "status page",
  [CustomDomainPageKind.Dashboard]: "dashboard",
  [CustomDomainPageKind.Form]: "form",
};

// Its Custom Domains page, under the project's own route in the Dashboard.
const CUSTOM_DOMAINS_PATH: Readonly<
  Record<CustomDomainPageKind, (pageId: string) => string>
> = {
  [CustomDomainPageKind.StatusPage]: (pageId: string): string => {
    return `status-pages/${pageId}/domains`;
  },
  [CustomDomainPageKind.Dashboard]: (pageId: string): string => {
    return `dashboards/${pageId}/custom-domains`;
  },
  [CustomDomainPageKind.Form]: (pageId: string): string => {
    return `forms/${pageId}/custom-domains`;
  },
};

export default class CustomDomainCertificateNotices {
  @CaptureSpan()
  public static async run(data?: {
    now?: Date | undefined;
    mayTell?: boolean | undefined;
    // The run's deadline: past it, no other domain is started (#12154).
    deadline?: JobDeadline | undefined;
  }): Promise<CustomDomainCertificateNoticeRunResult> {
    const now: Date = data?.now || OneUptimeDate.getCurrentDate();
    const mayTell: boolean = data?.mayTell ?? CustomDomainCertificateEmails;

    const rows: Array<CustomDomainCertificateNoticeRow> =
      await CustomDomainCertificateNotices.readRows();

    const primaryHost: string = CertificateOrderFailures.normalizeDomain(
      CertificateOwners.getPrimaryHostname(),
    );

    const names: Array<string> = Array.from(
      new Set<string>(
        [
          ...rows.map((row: CustomDomainCertificateNoticeRow): string => {
            return row.domain;
          }),
          primaryHost,
        ].filter((name: string): boolean => {
          return name.length > 0;
        }),
      ),
    );

    const [certificates, failures]: [
      Map<string, AcmeCertificate>,
      Map<string, CertificateOrderFailure>,
    ] = await Promise.all([
      GreenlockUtil.findCertificatesByDomain(names),
      CertificateOrderFailures.get(names),
    ]);

    const sides: Map<string, CertificateOrderFailureSide> =
      CustomDomainCertificateNotices.getSides({
        failures: failures,
        primaryHost: primaryHost,
      });

    const result: CustomDomainCertificateNoticeRunResult = {
      written: 0,
      told: 0,
      emailedProjects: 0,
    };

    const toTellByProject: Map<
      string,
      Array<CustomDomainCertificateNoticeToTell>
    > = new Map<string, Array<CustomDomainCertificateNoticeToTell>>();

    for (const row of rows) {
      /*
       * Past the run's deadline no other domain is started. The domains it
       * kept a notice to tell of are still told, below: their notices say
       * they were.
       */
      if (data?.deadline?.hasPassed()) {
        break;
      }

      try {
        const facts: CustomDomainCertificateFacts = {
          domain: row.domain,
          isCustomCertificate: row.isCustomCertificate,
          uploadedCertificateExpiresAt: row.uploadedCertificateExpiresAt,
          certificateExpiresAt: certificates.get(row.domain)?.expiresAt || null,
          orderFailure: failures.get(row.domain) || null,
          orderFailureSide: sides.get(row.domain),
        };

        const found: CustomDomainCertificateProblem | null =
          CustomDomainCertificateNoticeUtil.findProblem(facts, now);

        const step: CustomDomainCertificateNoticeStep =
          CustomDomainCertificateNoticeUtil.next({
            kept: row.notice,
            found: found,
            facts: facts,
            now: now,
            mayTell: mayTell,
          });

        if (step.tell && step.notice) {
          const told: CustomDomainCertificateNotice = {
            ...step.notice,
            toldAt: now.toISOString(),
          };

          await CustomDomainCertificateNotices.writeNotice(row, told);
          result.written++;

          const toTell: Array<CustomDomainCertificateNoticeToTell> =
            toTellByProject.get(row.projectId) || [];
          toTell.push({ row: row, notice: told });
          toTellByProject.set(row.projectId, toTell);
          continue;
        }

        if (
          !CustomDomainCertificateNoticeUtil.isSame(row.notice, step.notice)
        ) {
          await CustomDomainCertificateNotices.writeNotice(row, step.notice);
          result.written++;
        }
      } catch (err) {
        // One domain that cannot be read or written never stops the others.
        logger.error(
          `CustomDomainCertificateNotices: could not keep the certificate notice of ${row.domain}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    for (const [projectId, toTell] of toTellByProject) {
      try {
        await CustomDomainCertificateNotices.tellOwners({
          projectId: new ObjectID(projectId),
          toTell: toTell,
        });

        result.told += toTell.length;
        result.emailedProjects++;
      } catch (err) {
        logger.error(
          `CustomDomainCertificateNotices: could not email the owners of project ${projectId}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    return result;
  }

  /*
   * Whose move each failed order is, by name: over every name that has one,
   * HOST's included, at once (CertificateOrderFailureCauseUtil.sidesOf).
   */
  public static getSides(data: {
    failures: Map<string, CertificateOrderFailure>;
    primaryHost: string;
  }): Map<string, CertificateOrderFailureSide> {
    const facts: Array<CertificateOrderFailureFact> = [];

    for (const [domain, failure] of data.failures) {
      const cause: CertificateOrderFailureCause | null =
        CertificateOrderFailureCauseUtil.read(failure.cause);

      if (cause) {
        facts.push({
          domain: domain,
          cause: cause,
          isPrimaryHost: domain === data.primaryHost,
        });
      }
    }

    return CertificateOrderFailureCauseUtil.sidesOf(facts);
  }

  // Every status page, dashboard and form domain.
  public static async readRows(): Promise<
    Array<CustomDomainCertificateNoticeRow>
  > {
    const [statusPageDomains, dashboardDomains, formDomains]: [
      Array<StatusPageDomain>,
      Array<DashboardDomain>,
      Array<FormDomain>,
    ] = await Promise.all([
      StatusPageDomainService.findAllBy({
        query: {},
        select: {
          _id: true,
          fullDomain: true,
          projectId: true,
          statusPageId: true,
          statusPage: { name: true },
          isCustomCertificate: true,
          customCertificateExpiresAt: true,
          certificateNotice: true,
        },
        props: { isRoot: true },
      }),
      DashboardDomainService.findAllBy({
        query: {},
        select: {
          _id: true,
          fullDomain: true,
          projectId: true,
          dashboardId: true,
          dashboard: { name: true },
          isCustomCertificate: true,
          customCertificateExpiresAt: true,
          certificateNotice: true,
        },
        props: { isRoot: true },
      }),
      FormDomainService.findAllBy({
        query: {},
        select: {
          _id: true,
          fullDomain: true,
          projectId: true,
          formId: true,
          form: { name: true },
          isCustomCertificate: true,
          customCertificateExpiresAt: true,
          certificateNotice: true,
        },
        props: { isRoot: true },
      }),
    ]);

    const rows: Array<CustomDomainCertificateNoticeRow> = [];

    const add: (
      kind: CustomDomainPageKind,
      row: StatusPageDomain | DashboardDomain | FormDomain,
      pageId: ObjectID | undefined,
      pageName: string | undefined,
    ) => void = (
      kind: CustomDomainPageKind,
      row: StatusPageDomain | DashboardDomain | FormDomain,
      pageId: ObjectID | undefined,
      pageName: string | undefined,
    ): void => {
      const domain: string = CertificateOrderFailures.normalizeDomain(
        row.fullDomain || "",
      );

      if (!row.id || !domain || !row.projectId || !pageId) {
        return;
      }

      rows.push({
        kind: kind,
        id: row.id.toString(),
        domain: domain,
        projectId: row.projectId.toString(),
        pageId: pageId.toString(),
        pageName: pageName || "",
        isCustomCertificate: Boolean(row.isCustomCertificate),
        uploadedCertificateExpiresAt: row.customCertificateExpiresAt
          ? new Date(row.customCertificateExpiresAt)
          : null,
        notice: CustomDomainCertificateNoticeUtil.parse(row.certificateNotice),
      });
    };

    for (const row of statusPageDomains) {
      add(
        CustomDomainPageKind.StatusPage,
        row,
        row.statusPageId,
        row.statusPage?.name,
      );
    }

    for (const row of dashboardDomains) {
      add(
        CustomDomainPageKind.Dashboard,
        row,
        row.dashboardId,
        row.dashboard?.name,
      );
    }

    for (const row of formDomains) {
      add(CustomDomainPageKind.Form, row, row.formId, row.form?.name);
    }

    return rows;
  }

  /*
   * Keep `notice` on the domain's row: one statement, no hooks, and the
   * row's updatedAt left as it is - the CNAME sweeps read it.
   */
  public static async writeNotice(
    row: CustomDomainCertificateNoticeRow,
    notice: CustomDomainCertificateNotice | null,
  ): Promise<void> {
    const sql: string = `UPDATE "${TABLE_BY_KIND[row.kind]}" SET "certificateNotice" = $1 WHERE "_id" = $2`;
    const values: Array<string | null> = [
      notice ? JSON.stringify(notice) : null,
      row.id,
    ];

    switch (row.kind) {
      case CustomDomainPageKind.StatusPage:
        await StatusPageDomainService.getRepository().manager.query(
          sql,
          values,
        );
        return;
      case CustomDomainPageKind.Dashboard:
        await DashboardDomainService.getRepository().manager.query(sql, values);
        return;
      case CustomDomainPageKind.Form:
        await FormDomainService.getRepository().manager.query(sql, values);
        return;
    }
  }

  // One email to the project's owners, naming every domain to tell of.
  public static async tellOwners(data: {
    projectId: ObjectID;
    toTell: Array<CustomDomainCertificateNoticeToTell>;
  }): Promise<void> {
    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: { name: true },
      props: { isRoot: true },
    });

    await ProjectService.sendEmailToProjectOwners(
      data.projectId,
      CustomDomainCertificateNotices.getSubject({
        projectName: project?.name,
        toTell: data.toTell,
      }),
      CustomDomainCertificateNotices.getHtml({
        projectId: data.projectId,
        toTell: data.toTell,
      }),
    );
  }

  /*
   * "status.acme.com stops opening over HTTPS on 2026-12-24 10:00 UTC", or
   * for several, "3 custom domains of Acme stop opening over HTTPS soon".
   */
  public static getSubject(data: {
    projectName?: string | undefined;
    toTell: Array<CustomDomainCertificateNoticeToTell>;
  }): string {
    const first: CustomDomainCertificateNoticeToTell | undefined =
      data.toTell[0];

    if (data.toTell.length === 1 && first) {
      return `${first.row.domain} stops opening over HTTPS on ${formatCertificateNoticeTime(first.notice.stopsWorkingAt)}`;
    }

    return `${data.toTell.length} custom domains of ${
      data.projectName?.trim() || "your project"
    } stop opening over HTTPS soon`;
  }

  /*
   * The email's body, as the HTML the owners' email places it in
   * (SimpleMessage): each domain, soonest to stop working first, with the
   * page it serves, why, when it stops opening over HTTPS, and its Custom
   * Domains page.
   */
  public static getHtml(data: {
    projectId: ObjectID;
    toTell: Array<CustomDomainCertificateNoticeToTell>;
  }): string {
    const toTell: Array<CustomDomainCertificateNoticeToTell> = [
      ...data.toTell,
    ].sort(
      (
        a: CustomDomainCertificateNoticeToTell,
        b: CustomDomainCertificateNoticeToTell,
      ): number => {
        return (
          a.notice.stopsWorkingAt.localeCompare(b.notice.stopsWorkingAt) ||
          a.row.domain.localeCompare(b.row.domain)
        );
      },
    );

    const paragraphs: Array<string> = [
      SafeHtml.escape(
        toTell.length === 1
          ? "A custom domain of your project is about to stop opening over HTTPS, for a cause only your project can fix."
          : "Custom domains of your project are about to stop opening over HTTPS, for causes only your project can fix.",
      ),
    ];

    for (const item of toTell) {
      const page: string = `${PAGE_WORDS[item.row.kind]}${
        item.row.pageName ? ` ${item.row.pageName}` : ""
      }`;

      const lines: Array<string> = [
        `<b>${SafeHtml.escape(item.row.domain)}</b> ${SafeHtml.escape(`(${page})`)}`,
        SafeHtml.escape(CustomDomainCertificateNotices.getWhy(item.notice)),
        SafeHtml.escape(
          `It stops opening over HTTPS on ${formatCertificateNoticeTime(item.notice.stopsWorkingAt)}.`,
        ),
      ];

      const link: URL | null =
        CustomDomainCertificateNotices.getCustomDomainsLink({
          projectId: data.projectId,
          kind: item.row.kind,
          pageId: item.row.pageId,
        });

      if (link) {
        const href: string = SafeHtml.escape(link.toString());
        lines.push(
          `${SafeHtml.escape("Custom Domains:")} <a href="${href}">${href}</a>`,
        );
      } else {
        lines.push(
          SafeHtml.escape(`Open the Custom Domains page of the ${page}.`),
        );
      }

      paragraphs.push(lines.join(" <br/> "));
    }

    paragraphs.push(
      SafeHtml.escape(
        "Once the cause is fixed, OneUptime renews free certificates by itself. Project Owners get this email once for each domain and each change, at most once a day; the project's Setup health lists the domains too.",
      ),
    );

    return paragraphs.join(" <br/> <br/> ");
  }

  // Why, in the words the Status column gives (#12969).
  public static getWhy(notice: CustomDomainCertificateNotice): string {
    if (notice.state === CustomDomainCertificateNoticeState.CnameRemoved) {
      return notice.reason;
    }

    if (notice.state === CustomDomainCertificateNoticeState.RenewalFailing) {
      return `Its certificate has failed to renew for more than a day: ${notice.reason}`;
    }

    return notice.reason;
  }

  /*
   * A domain's Custom Domains page, or null when the dashboard's address is
   * not configured (no HOST). Built from the configured address, like the
   * other owner emails' links, so it reads nothing.
   */
  public static getCustomDomainsLink(data: {
    projectId: ObjectID;
    kind: CustomDomainPageKind;
    pageId: string;
  }): URL | null {
    if (!DashboardClientUrl || !DashboardClientUrl.hostname?.toString()) {
      return null;
    }

    return URL.fromString(DashboardClientUrl.toString()).addRoute(
      `/${data.projectId.toString()}/${CUSTOM_DOMAINS_PATH[data.kind](data.pageId)}`,
    );
  }
}
