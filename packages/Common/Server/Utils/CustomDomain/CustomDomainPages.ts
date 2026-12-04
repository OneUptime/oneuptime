import DashboardDomainService from "../../Services/DashboardDomainService";
import FormDomainService from "../../Services/FormDomainService";
import StatusPageDomainService from "../../Services/StatusPageDomainService";
import QueryHelper from "../../Types/Database/QueryHelper";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import DashboardDomain from "../../../Models/DatabaseModels/DashboardDomain";
import FormDomain from "../../../Models/DatabaseModels/FormDomain";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import ObjectID from "../../../Types/ObjectID";

export enum CustomDomainPageKind {
  StatusPage = "status-page",
  Dashboard = "dashboard",
  Form = "form",
}

// A custom domain, and the project and page it serves.
export interface CustomDomainPage {
  kind: CustomDomainPageKind;
  // In lower case, as certificates are kept by it.
  domain: string;
  projectId: string;
  // The status page, dashboard or form.
  pageId: string;
}

/*
 * Which projects' status pages, dashboards and forms use these domains:
 * for Admin Health, which links each custom domain whose certificate fails
 * to its project (#12969). One query per kind of page, for all of them.
 */
export default class CustomDomainPages {
  public static async findByDomains(
    domains: Array<string>,
  ): Promise<Array<CustomDomainPage>> {
    const names: Array<string> = Array.from(
      new Set<string>(
        domains
          .map((domain: string): string => {
            return (domain || "").trim().toLowerCase();
          })
          .filter((domain: string): boolean => {
            return domain.length > 0;
          }),
      ),
    );

    if (names.length === 0) {
      return [];
    }

    const [statusPageDomains, dashboardDomains, formDomains]: [
      Array<StatusPageDomain>,
      Array<DashboardDomain>,
      Array<FormDomain>,
    ] = await Promise.all([
      StatusPageDomainService.findBy({
        query: { fullDomain: QueryHelper.any(names) },
        select: { fullDomain: true, projectId: true, statusPageId: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      }),
      DashboardDomainService.findBy({
        query: { fullDomain: QueryHelper.any(names) },
        select: { fullDomain: true, projectId: true, dashboardId: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      }),
      FormDomainService.findBy({
        query: { fullDomain: QueryHelper.any(names) },
        select: { fullDomain: true, projectId: true, formId: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      }),
    ]);

    const pages: Array<CustomDomainPage> = [];

    const add: (
      kind: CustomDomainPageKind,
      fullDomain: string | undefined,
      projectId: ObjectID | undefined,
      pageId: ObjectID | undefined,
    ) => void = (
      kind: CustomDomainPageKind,
      fullDomain: string | undefined,
      projectId: ObjectID | undefined,
      pageId: ObjectID | undefined,
    ): void => {
      if (!fullDomain || !projectId || !pageId) {
        return;
      }

      pages.push({
        kind: kind,
        domain: fullDomain.trim().toLowerCase(),
        projectId: projectId.toString(),
        pageId: pageId.toString(),
      });
    };

    for (const row of statusPageDomains) {
      add(
        CustomDomainPageKind.StatusPage,
        row.fullDomain,
        row.projectId,
        row.statusPageId,
      );
    }

    for (const row of dashboardDomains) {
      add(
        CustomDomainPageKind.Dashboard,
        row.fullDomain,
        row.projectId,
        row.dashboardId,
      );
    }

    for (const row of formDomains) {
      add(CustomDomainPageKind.Form, row.fullDomain, row.projectId, row.formId);
    }

    return pages;
  }

  // The projects using each domain, by domain in lower case.
  public static async getProjectIdsByDomain(
    domains: Array<string>,
  ): Promise<Map<string, Array<string>>> {
    const byDomain: Map<string, Array<string>> = new Map<
      string,
      Array<string>
    >();

    for (const page of await CustomDomainPages.findByDomains(domains)) {
      const projectIds: Array<string> = byDomain.get(page.domain) || [];

      if (!projectIds.includes(page.projectId)) {
        projectIds.push(page.projectId);
      }

      byDomain.set(page.domain, projectIds);
    }

    return byDomain;
  }
}
