import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The exception detail view is a small routed product of its own. Each piece
 * of its navigation is maintained in a different file, so a missing entry can
 * leave a menu link pointing at a blank page without producing a type error.
 *
 * App tests run in Node and cannot render Dashboard route modules. Follow the
 * existing product-wiring suites: inspect the source while ignoring formatting
 * so these assertions pin the contract rather than Prettier's line wrapping.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

type ReadSourceFunction = (...segments: Array<string>) => string;

const readSource: ReadSourceFunction = (...segments: Array<string>): string => {
  return fs.readFileSync(path.join(DASHBOARD_SRC, ...segments), "utf8");
};

const dense: (source: string) => string = (source: string): string => {
  return source.replace(/\s+/g, "");
};

interface DetailPage {
  key: string;
  section: string;
  suffix: string;
  title: string;
}

const DETAIL_PAGES: ReadonlyArray<DetailPage> = [
  {
    key: "EXCEPTIONS_VIEW",
    section: "Overview",
    suffix: "",
    title: "Overview",
  },
  {
    key: "EXCEPTIONS_VIEW_STACK_TRACE",
    section: "StackTrace",
    suffix: "/stack-trace",
    title: "Stack Trace",
  },
  {
    key: "EXCEPTIONS_VIEW_OCCURRENCES",
    section: "Occurrences",
    suffix: "/occurrences",
    title: "Occurrences",
  },
  {
    key: "EXCEPTIONS_VIEW_CONTEXT",
    section: "Context",
    suffix: "/context",
    title: "Context",
  },
  {
    key: "EXCEPTIONS_VIEW_LOGS",
    section: "Logs",
    suffix: "/logs",
    title: "Logs",
  },
  {
    // Fix with AI keeps the address the page had as AI Assistance.
    key: "EXCEPTIONS_VIEW_AI_ASSISTANCE",
    section: "AIAssistance",
    suffix: "/ai-assistance",
    title: "Fix with AI",
  },
  {
    key: "EXCEPTIONS_VIEW_SETTINGS",
    section: "Settings",
    suffix: "/settings",
    title: "Settings",
  },
  {
    key: "EXCEPTIONS_VIEW_AUDIT_LOGS",
    section: "AuditLogs",
    suffix: "/audit-logs",
    title: "Audit Logs",
  },
];

describe("exception detail page wiring", () => {
  test.each(DETAIL_PAGES)("PageMap declares $key", (page: DetailPage) => {
    expect(readSource("Utils", "PageMap.ts")).toContain(
      `${page.key} = "${page.key}"`,
    );
  });

  test.each(DETAIL_PAGES)(
    "$key keeps its expected route suffix",
    (page: DetailPage) => {
      const routeMap: string = dense(readSource("Utils", "RouteMap.ts"));
      const expectedPath: string = page.suffix
        ? `\`${"${RouteParams.ModelID}"}${page.suffix}\``
        : "`${RouteParams.ModelID}`";

      expect(routeMap).toContain(`[PageMap.${page.key}]:${expectedPath}`);
      expect(routeMap).toContain(`[PageMap.${page.key}]:newRoute(`);
    },
  );

  test("preserves the legacy /exceptions/:id overview URL", () => {
    const routeMap: string = dense(readSource("Utils", "RouteMap.ts"));

    expect(routeMap).toContain(
      "[PageMap.EXCEPTIONS_VIEW]:`${RouteParams.ModelID}`",
    );
    expect(routeMap).toContain(
      "[PageMap.EXCEPTIONS_VIEW_ROOT]:newRoute(`/dashboard/${RouteParams.ProjectID}/exceptions`,)",
    );
    expect(routeMap).toContain(
      "[PageMap.EXCEPTIONS_VIEW]:newRoute(`/dashboard/${RouteParams.ProjectID}/exceptions/${ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW]}`,)",
    );
  });

  test("mounts the eight pages beneath one exception layout", () => {
    const routes: string = dense(
      readSource("Routes", "ExceptionsRoutes.tsx"),
    ).replace(/,\)/g, ")");

    expect(routes).toContain(
      'path={ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW]||""}element={<ExceptionViewLayout{...props}/>}',
    );
    expect(routes).toContain(
      "<PageRouteindexelement={<ExceptionView{...props}pageRoute={RouteMap[PageMap.EXCEPTIONS_VIEW]asRoute}section={ExceptionDetailSection.Overview}/>} />".replace(
        /\s+/g,
        "",
      ),
    );

    for (const page of DETAIL_PAGES.slice(1)) {
      expect(routes).toContain(
        `path={RouteUtil.getLastPathForKey(PageMap.${page.key})}element={<ExceptionView{...props}pageRoute={RouteMap[PageMap.${page.key}]asRoute}section={ExceptionDetailSection.${page.section}}/>}`,
      );
    }
  });

  test.each(DETAIL_PAGES)(
    "the side menu links to $title exactly once",
    (page: DetailPage) => {
      const sideMenu: string = dense(
        readSource("Pages", "Exceptions", "View", "SideMenu.tsx"),
      );
      const destination: string = `getRoute(PageMap.${page.key})`;
      const denseTitle: string = page.title.replace(/\s+/g, "");

      expect(sideMenu.split(destination)).toHaveLength(2);
      expect(sideMenu).toContain(`title:"${denseTitle}",to:${destination}`);
    },
  );

  test("groups investigation, AI, and management destinations deliberately", () => {
    const sideMenu: string = dense(
      readSource("Pages", "Exceptions", "View", "SideMenu.tsx"),
    );

    expect(sideMenu).toContain('<SideMenuSectiontitle="Investigate">');
    expect(sideMenu).toContain('<SideMenuSectiontitle="Resolve">');
    expect(sideMenu).toContain('<SideMenuSectiontitle="Manage">');
  });

  test("starts every newly mounted section in its loading state", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    expect(exceptionExplorer).toContain(
      "const[isLoading,setIsLoading]=useState<boolean>(true);",
    );
  });

  test("each section renders its own focused component", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    const expectations: Array<[string, Array<string>]> = [
      [
        "Overview",
        [
          "<ExceptionAIExplanation",
          "<ExceptionCrashPoint",
          "<ExceptionOccurrenceTrend",
          "<ExceptionLatestOccurrence",
        ],
      ],
      ["StackTrace", ["<StackFrameViewer"]],
      ["Occurrences", ["<ExceptionOccurrences"]],
      [
        "Context",
        [
          "<ExceptionLatestOccurrence",
          "<ExceptionOccurrenceAttributes",
          "<ReplayCard",
          "<BreadcrumbTimeline",
        ],
      ],
      ["Logs", ["<ExceptionLogs"]],
      ["AIAssistance", ["<ExceptionAIAssistance"]],
      ["Settings", ["<ExceptionSettings"]],
      ["AuditLogs", ["<AuditLogsTable"]],
    ];

    const sectionStarts: Array<[string, number]> = expectations.map(
      ([section]: [string, Array<string>]): [string, number] => {
        const marker: string = `{props.section===ExceptionDetailSection.${section}&&(`;
        const index: number = exceptionExplorer.indexOf(marker);
        expect(index).toBeGreaterThan(-1);
        return [section, index];
      },
    );

    sectionStarts.forEach(
      ([section, start]: [string, number], position: number) => {
        const end: number =
          position + 1 < sectionStarts.length
            ? sectionStarts[position + 1]![1]
            : exceptionExplorer.length;
        const block: string = exceptionExplorer.slice(start, end);

        for (const component of expectations[position]![1]) {
          expect({ section, has: block.includes(component) }).toEqual({
            section,
            has: true,
          });
        }
      },
    );
  });

  test("header triage actions follow the data plan so Settings does not duplicate them", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    /*
     * Two buttons - Resolve and Archive - and the ⋯ with Resolve in next
     * release and Create monitor (an Exceptions monitor for this
     * exception), all only where the data plan shows them.
     */
    expect(exceptionExplorer).toContain(
      "{...(dataPlan.showHeaderActions?{actions:{buttons:(<ExceptionTriageActionsisResolved={isResolved}isArchived={isArchived}pendingActionId={pendingActionId}onAction={onTriageAction}/>),more:(<ExceptionMoreActionsisResolved={isResolved}isArchived={isArchived}lastSeenInRelease={telemetryException.lastSeenInRelease}pendingActionId={pendingActionId}onAction={onTriageAction}onCreateMonitor={canCreateMonitor?navigateToCreateMonitor:undefined}onAddToDashboard={canAddToDashboard?()=>{setShowAddToDashboardModal(true);}:undefined}onDeclareIncident={canDeclareIncident?navigateToDeclareIncident:undefined}/>),},}:{})}",
    );
    // No third button beside them: Create monitor waits in the ⋯.
    expect(exceptionExplorer).not.toContain('<Buttontitle="Createmonitor"');
  });

  test("who owns it is a fact of the header on every page, changed in place", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    expect(exceptionExplorer).toContain(
      "assignee={<ExceptionAssigneeexception={telemetryException}isSaving={isAssigning}onAssign={onAssign}/>}",
    );
    expect(exceptionExplorer.split("<ExceptionAssignee")).toHaveLength(2);
  });

  /*
   * Who created the exception and who last modified it (#10461): its line,
   * at the foot of the header over its Overview - the page's first card -
   * and over no other section, where it would only say it again.
   */
  test("the Overview's header ends with the exception's line, and no other section's", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx")
        .replace(/\/\*[\s\S]*?\*\//g, "")
        .replace(/(^|[^:])\/\/[^\n]*/g, "$1"),
    );

    expect(exceptionExplorer).toContain(
      "recordLine={props.section===ExceptionDetailSection.Overview?(<RecordActivityLinemodelType={TelemetryException}recordId={props.telemetryExceptionId}/>):undefined}",
    );
    expect(exceptionExplorer.split("<RecordActivityLine")).toHaveLength(2);
    expect(
      dense(readSource("Components", "Exceptions", "ExceptionSummary.tsx")),
    ).toContain(
      '{props.recordLine?(<divclassName="border-tborder-gray-100px-4py-3sm:px-5"data-testid={EXCEPTION_SUMMARY_TEST_IDS.recordLine}>{props.recordLine}</div>):(<></>)}',
    );
  });

  test("the Overview no longer repeats the header in a Details card", () => {
    const exceptionExplorer: string = readSource(
      "Components",
      "Exceptions",
      "ExceptionExplorer.tsx",
    );

    expect(exceptionExplorer).not.toMatch(/<ExceptionDetail[\s/>]/);
    expect(exceptionExplorer).not.toContain("CardGrid");
    expect(
      fs.existsSync(
        path.join(
          DASHBOARD_SRC,
          "Components",
          "Exceptions",
          "ExceptionDetail.tsx",
        ),
      ),
    ).toBe(false);
    // The latest occurrence takes the page's width, in three columns.
    expect(dense(exceptionExplorer)).toContain(
      "<ExceptionLatestOccurrenceinstance={latestInstance}isLoading={isOccurrenceLoading}columns={3}",
    );
  });

  test("Fix with AI starts the fix the exception's triage verdict calls for", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    expect(exceptionExplorer).toContain(
      "<ExceptionAIAssistancetelemetryExceptionId={props.telemetryExceptionId}isResolved={isResolved}isArchived={isArchived}errorClass={telemetryException.errorClass}/>",
    );
    // The verdict is read with the exception itself, on every page.
    expect(exceptionExplorer).toMatch(/[{,]errorClass:true,/);
  });

  test("Where it happened gets the stack trace, the latest occurrence's frames and their source maps", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    expect(exceptionExplorer).toContain(
      "<ExceptionCrashPointstackTrace={telemetryException.stackTrace}{...(latestInstance?.parsedFrames?{parsedFrames:latestInstance.parsedFrames}:{})}{...(resolvedFrames?{resolvedFrames:resolvedFrames}:{})}isLoading={isOccurrenceLoading}stackTraceRoute={getExceptionRoute(PageMap.EXCEPTIONS_VIEW_STACK_TRACE,)}/>",
    );
  });

  test("the Fix with AI page no longer carries its own data fetching in the explorer", () => {
    const exceptionExplorer: string = readSource(
      "Components",
      "Exceptions",
      "ExceptionExplorer.tsx",
    );

    expect(exceptionExplorer).not.toContain("get-ai-agent-task");
    expect(exceptionExplorer).not.toContain("ai-fix-readiness");
    expect(
      readSource("Components", "Exceptions", "ExceptionAIAssistance.tsx"),
    ).toContain("/telemetry-exception/get-ai-agent-task/");
  });

  test("passes the complete exception entity scope to replay correlation", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    expect(exceptionExplorer).toContain(
      "<ReplayCardfingerprint={telemetryException.fingerprint}primaryEntityId={telemetryException.primaryEntityId}primaryEntityType={telemetryException.primaryEntityType}",
    );
  });

  test("reads the occurrence's attributes only when the page's data plan asks, and hands them to the card", () => {
    const exceptionExplorer: string = dense(
      readSource("Components", "Exceptions", "ExceptionExplorer.tsx"),
    );

    expect(exceptionExplorer).toContain(
      "...(dataPlan.loadOccurrenceAttributes?{attributes:true}:{}),",
    );
    // The heavy attributes map is never selected unconditionally.
    expect(exceptionExplorer).not.toMatch(/[{,]attributes:true,release:true/);
    expect(exceptionExplorer).toContain(
      "<ExceptionOccurrenceAttributesinstance={latestInstance}isLoading={isOccurrenceLoading}/>",
    );
  });

  // The Overview is the exception's own page: its trail ends at the exception.
  test.each(DETAIL_PAGES)(
    "$title has a breadcrumb trail under the exception",
    (page: DetailPage) => {
      const breadcrumbs: string = dense(
        readSource("Utils", "Breadcrumbs", "ExceptionsBreadcrumbs.ts"),
      );
      const denseTitle: string = page.title.replace(/\s+/g, "");
      const ownCrumb: string =
        page.key === "EXCEPTIONS_VIEW" ? "" : `"${denseTitle}",`;

      expect(breadcrumbs).toContain(
        `BuildBreadcrumbLinksByTitles(PageMap.${page.key},["Project","Exceptions","Exception",${ownCrumb}])`,
      );
    },
  );
});
