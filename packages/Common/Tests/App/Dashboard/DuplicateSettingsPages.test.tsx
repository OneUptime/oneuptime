import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { listScanRoots, listSourceFiles } from "../../ForeignHiddenRuleGuard";

/*
 * Duplicate on the Settings page of a dashboard, a monitor, an on-call
 * schedule and a workflow, and on a form's Duplicate page: each asks for the
 * copy's name with the model's name column - the one DuplicateModel fills in
 * with "<name> 2" (DuplicateName) - and opens the copy once it is made: the
 * route it is handed, with the copy's id added, is the copy's own page.
 *
 * DuplicateModel is replaced here by a stand-in that records what each page
 * hands it; DuplicateModel.test drives the real one, and DuplicatePlans.test
 * has what the copies made by each plan have.
 */

let mockDuplicateProps: Record<string, unknown> | null = null;

jest.mock("../../../UI/Components/DuplicateModel/DuplicateModel", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): React.ReactElement => {
      mockDuplicateProps = props;
      return <div data-testid="duplicate-card">Duplicate</div>;
    },
  };
});

jest.mock("../../../UI/Components/ImportExport/ExportModelCard", () => {
  return {
    __esModule: true,
    default: (): React.ReactElement => {
      return <div data-testid="export-card">Export</div>;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/ArchiveResourceCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="archive-card">Archive</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/DisabledWarning",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <></>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitoringCard",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="monitoring-card">Monitoring</div>;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/IncomingEmailMonitor/IncomingEmailAddressSettings",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <></>;
      },
    };
  },
);

const mockGetItem: MockFunction = getJestMockFunction();

// A test that needs the project's records answers getList itself.
const mockGetList: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      getList: async (...args: Array<unknown>): Promise<unknown> => {
        return (
          (await mockGetList(...args)) || {
            data: [],
            count: 0,
            skip: 0,
            limit: 10,
          }
        );
      },
    },
  };
});

import DashboardSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Dashboards/View/Settings";
import MonitorSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Settings";
import OnCallDutyScheduleSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Settings";
import WorkflowSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/Workflow/View/Settings";
import FormDuplicate from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/Duplicate";
import DashboardDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/DashboardDuplicatePlan";
import FormDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/FormDuplicatePlan";
import MonitorDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/MonitorDuplicatePlan";
import OnCallDutyScheduleDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/OnCallDutyScheduleDuplicatePlan";
import WorkflowDuplicatePlan from "../../../../App/FeatureSet/Dashboard/src/Utils/DuplicatePlans/WorkflowDuplicatePlan";
import FormsCopy from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormsCopy";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import { getDuplicateNameColumn } from "../../../UI/Components/DuplicateModel/DuplicateName";
import {
  DuplicatePlan,
  getCopiedColumns,
} from "../../../UI/Components/DuplicateModel/DuplicatePlan";
import { ModelField } from "../../../UI/Components/Forms/ModelForm";
import Form from "../../../Models/DatabaseModels/Form";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import { JSONArray } from "../../../Types/JSON";
import Includes from "../../../Types/BaseDatabase/Includes";
import FormTargetType from "../../../Types/Form/FormTargetType";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Route from "../../../Types/API/Route";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { getJestSpyOn } from "../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "0198c8ec-2a1d-7f0c-9e75-38419416aaaa",
);
const RECORD_ID: ObjectID = new ObjectID(
  "0198c8ec-2a1d-7f0c-9e75-384194161002",
);
const COPY_ID: ObjectID = new ObjectID("0198c8ec-2a1d-7f0c-9e75-38419416ffff");

// packages/Common/Tests/App/Dashboard -> the repository root.
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/dashboard/settings"),
  currentProject: null,
  hasPaymentMethod: false,
};

interface DuplicatePage {
  label: string;
  // Repository-relative.
  file: string;
  Page: React.FunctionComponent<PageComponentProps>;
  // What the copy is made by, from here as from the list.
  plan: DuplicatePlan<never>;
  // The copy's own page.
  viewPage: PageMap;
  // What the copy is never given, beyond the server-decided columns.
  neverCopied: Array<string>;
}

const PAGES: Array<DuplicatePage> = [
  {
    label: "dashboard",
    file: `${DASHBOARD}/Pages/Dashboards/View/Settings.tsx`,
    Page: DashboardSettings,
    plan: DashboardDuplicatePlan as unknown as DuplicatePlan<never>,
    viewPage: PageMap.DASHBOARD_VIEW,
    // Public sharing starts off on a copy: the docs say so.
    neverCopied: [
      "isPublicDashboard",
      "enableMasterPassword",
      "masterPassword",
      "ipWhitelist",
    ],
  },
  {
    label: "monitor",
    file: `${DASHBOARD}/Pages/Monitor/View/Settings.tsx`,
    Page: MonitorSettings,
    plan: MonitorDuplicatePlan as unknown as DuplicatePlan<never>,
    viewPage: PageMap.MONITOR_VIEW,
    neverCopied: ["incomingRequestSecretKey", "serverMonitorSecretKey"],
  },
  {
    label: "on-call schedule",
    file: `${DASHBOARD}/Pages/OnCallDuty/OnCallDutySchedule/Settings.tsx`,
    Page: OnCallDutyScheduleSettings,
    plan: OnCallDutyScheduleDuplicatePlan as unknown as DuplicatePlan<never>,
    viewPage: PageMap.ON_CALL_DUTY_SCHEDULE_VIEW,
    // Its roster is the server's, worked out for the copy's own layers.
    neverCopied: [
      "currentUserIdOnRoster",
      "rosterHandoffAt",
      "rosterOffHoursUntil",
    ],
  },
  {
    label: "workflow",
    file: `${DASHBOARD}/Pages/Workflow/View/Settings.tsx`,
    Page: WorkflowSettings,
    plan: WorkflowDuplicatePlan as unknown as DuplicatePlan<never>,
    viewPage: PageMap.WORKFLOW_VIEW,
    // A copy lands disabled, so its trigger does not fire beside the original's.
    neverCopied: ["isEnabled"],
  },
  {
    label: "form",
    file: `${DASHBOARD}/Pages/Forms/View/Duplicate.tsx`,
    Page: FormDuplicate,
    plan: FormDuplicatePlan as unknown as DuplicatePlan<never>,
    viewPage: PageMap.FORM_VIEW,
    /*
     * A copy gets a link of its own, which the server mints; it starts
     * turned off (prepareFormCopy) - and its submissions are the
     * original's.
     */
    neverCopied: ["shareKey", "isEnabled"],
  },
];

// Columns the server decides on every record; a copy never sends them.
const SERVER_DECIDED_COLUMN: RegExp =
  /^(_id|id|createdAt|updatedAt|deletedAt|archivedAt|isArchived|version|slug)$|ByUser(Id)?$/;

async function renderPage(
  page: DuplicatePage,
): Promise<Record<string, unknown>> {
  render(<page.Page {...PAGE_PROPS} />);

  // The monitor's page waits for the monitor's type before drawing its cards.
  await screen.findByTestId("duplicate-card");

  expect(mockDuplicateProps).not.toBeNull();

  return mockDuplicateProps as Record<string, unknown>;
}

beforeEach(() => {
  mockDuplicateProps = null;
  mockGetItem.mockReset();
  mockGetList.mockReset();
  mockGetItem.mockImplementation(async (): Promise<Monitor> => {
    const monitor: Monitor = new Monitor();
    monitor.monitorType = MonitorType.Manual;
    return monitor;
  });
  getJestSpyOn(Navigation, "getLastParamAsObjectID").mockReturnValue(RECORD_ID);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe.each(PAGES)(
  "Duplicate on a $label's Settings page",
  (page: DuplicatePage) => {
    test("copies this record", async () => {
      const props: Record<string, unknown> = await renderPage(page);

      expect(props["plan"]).toBe(page.plan);
      expect(props["modelId"]).toBe(RECORD_ID);
    });

    test("asks for the copy's name with the model's name column, so it starts filled in", () => {
      const { modelType, fields } = page.plan;

      expect(
        getDuplicateNameColumn({
          model: new modelType(),
          fieldsToChange: fields,
        }),
      ).toBe("name");

      // The name comes first: the field the dialog opens on.
      expect(Object.keys(fields[0]?.field || {})).toEqual(["name"]);
      expect(fields[0]?.required).toBe(true);
    });

    test("opens the copy: the route it is handed, with the copy's id, is the copy's own page", async () => {
      const props: Record<string, unknown> = await renderPage(page);
      const listRoute: Route | undefined = props["navigateToOnSuccess"] as
        | Route
        | undefined;

      expect(listRoute).toBeDefined();

      // What DuplicateModel navigates to.
      const opened: Route = new Route(listRoute!.toString()).addRoute(
        `/${COPY_ID.toString()}`,
      );

      expect(opened.toString()).toBe(
        RouteUtil.populateRouteParams(RouteMap[page.viewPage] as Route, {
          modelId: COPY_ID,
        }).toString(),
      );
      expect(opened.toString()).toContain(PROJECT_ID.toString());
    });

    test("never copies the record's id or what the server decides", () => {
      const copied: Array<string> = getCopiedColumns(
        page.plan.modelType,
        page.plan.leftOut,
      );

      expect(copied.length).toBeGreaterThan(0);

      for (const column of copied) {
        expect(column).not.toMatch(SERVER_DECIDED_COLUMN);
      }

      for (const column of page.neverCopied) {
        expect(copied).not.toContain(column);
      }
    });
  },
);

describe("the monitor's Duplicate", () => {
  test("still asks whether the copy starts with monitoring off, and it does unless told otherwise", () => {
    const disable: ModelField<Monitor> | undefined =
      MonitorDuplicatePlan.fields.find(
        (field: ModelField<Monitor>): boolean => {
          return (
            Object.keys(field.field || {})[0] === "disableActiveMonitoring"
          );
        },
      );

    expect(disable).toBeDefined();
    expect(disable?.defaultValue).toBe(true);
  });
});

describe("the on-call schedule's Duplicate", () => {
  /*
   * An office-hours schedule's copy is an office-hours schedule (#12654):
   * its layers' hours are told in the same time zone, and it covers only
   * them - not around the clock, with every evening a gap.
   */
  test("copies when it is meant to have somebody on call: its time zone and its on-call hours", () => {
    expect(
      getCopiedColumns(
        OnCallDutyScheduleDuplicatePlan.modelType,
        OnCallDutyScheduleDuplicatePlan.leftOut,
      ).sort(),
    ).toEqual(
      [
        "name",
        "description",
        "labels",
        "timezone",
        "coversOnlyActiveHours",
      ].sort(),
    );
  });
});

describe("the form's Duplicate", () => {
  // The copy as it is saved, of an original with the same values.
  const prepareFormCopy: (copy: Form) => Promise<void> = async (
    copy: Form,
  ): Promise<void> => {
    await FormDuplicatePlan.prepareCopy?.(copy, new Form());
  };

  test("copies everything a form is built from, and who may use it", () => {
    expect(
      getCopiedColumns(
        FormDuplicatePlan.modelType,
        FormDuplicatePlan.leftOut,
      ).sort(),
    ).toEqual(
      [
        "name",
        "description",
        "targetType",
        "fields",
        "templates",
        "targetSettings",
        "successMessage",
        "enableFollowUps",
        "allowSignedInVisitorsToSeeAllRequests",
        "ipWhitelist",
        "requireSignIn",
        "requireSsoForLogin",
        "logoFileId",
        "logoAltText",
        "faviconFileId",
      ].sort(),
    );
  });

  test("says what the copy has, and that it starts off", () => {
    expect(FormDuplicatePlan.description).toBe(FormsCopy.duplicateFormNote);
    expect(FormsCopy.duplicateFormNote).toContain("starts off");
  });

  test("the copy is saved turned off, whatever the original was", async () => {
    const copy: Form = new Form();
    copy.isEnabled = true;
    copy.ipWhitelist = "10.0.0.0/8";

    await prepareFormCopy(copy);

    expect(copy.isEnabled).toBe(false);
    // An allowlist the original has is kept: never dropped silently.
    expect(copy.ipWhitelist).toBe("10.0.0.0/8");
  });

  test.each([null, undefined, "", "  \n "])(
    "an allowlist the original does not have (%j) is not sent, so the copy needs no Scale plan",
    async (ipWhitelist: string | null | undefined) => {
      const copy: Form = new Form();
      copy.ipWhitelist = ipWhitelist as string;

      await prepareFormCopy(copy);

      expect(copy.ipWhitelist).toBeUndefined();
      expect(copy.isEnabled).toBe(false);
    },
  );

  /*
   * The server judges a new form's templates whole, so the copy must not
   * carry an answer to, or a setting for, a question removed since the
   * template was saved: the original never used it, and it would get the
   * copy refused.
   */
  test("the copy's templates keep their answers and settings for the form's questions, and only those", async () => {
    const copy: Form = new Form();
    copy.fields = [
      {
        id: "title",
        source: "TargetField",
        targetField: "title",
        label: "Title",
        isRequired: true,
      },
      {
        id: "office",
        source: "Question",
        type: "Text",
        label: "Office",
        isRequired: false,
      },
    ] as unknown as JSONArray;
    copy.templates = [
      {
        id: "outage",
        name: "Outage",
        isDefault: true,
        answers: { title: "Down", removed: "x" },
        fieldSettings: { office: "Required", removed: "Hidden" },
      },
      {
        id: "plain",
        name: "Plain",
        answers: { title: "Up" },
        fieldSettings: { removed: "Hidden" },
      },
    ] as unknown as JSONArray;

    await prepareFormCopy(copy);

    expect(copy.templates).toEqual([
      {
        id: "outage",
        name: "Outage",
        isDefault: true,
        answers: { title: "Down" },
        fieldSettings: { office: "Required" },
      },
      { id: "plain", name: "Plain", answers: { title: "Up" } },
    ]);
  });

  test("a form without templates is copied without any", async () => {
    const copy: Form = new Form();

    await prepareFormCopy(copy);

    expect(copy.templates).toBeUndefined();
  });

  const OFFICE_FORM_FIELDS: JSONArray = [
    {
      id: "title",
      source: "TargetField",
      targetField: "title",
      label: "Title",
      isRequired: true,
    },
    {
      id: "office",
      source: "Question",
      type: "Dropdown",
      dropdownOptions: "Berlin\nLondon",
      label: "Office",
      isRequired: false,
    },
  ] as unknown as JSONArray;

  test("an answer its question would now refuse - an option removed since - is left behind too", async () => {
    const copy: Form = new Form();
    copy.fields = OFFICE_FORM_FIELDS;
    copy.templates = [
      {
        id: "outage",
        name: "Outage",
        answers: { title: "Down", office: "Paris" },
        fieldSettings: { office: "Required" },
      },
      {
        id: "berlin",
        name: "Berlin",
        answers: { office: "Berlin" },
      },
    ] as unknown as JSONArray;

    await prepareFormCopy(copy);

    expect(copy.templates).toEqual([
      {
        id: "outage",
        name: "Outage",
        answers: { title: "Down" },
        fieldSettings: { office: "Required" },
      },
      { id: "berlin", name: "Berlin", answers: { office: "Berlin" } },
    ]);
  });

  test("a record a question no longer offers is left behind, read from the project's own records", async () => {
    const SEVERITY_KEPT: string = "c1c1c1c1-0000-4000-8000-000000000001";
    const SEVERITY_DELETED: string = "c1c1c1c1-0000-4000-8000-000000000002";

    mockGetList.mockImplementation(async (): Promise<unknown> => {
      return {
        data: [{ _id: SEVERITY_KEPT, name: "Critical" }],
        count: 1,
        skip: 0,
        limit: 10,
      };
    });

    const copy: Form = new Form();
    copy.fields = [
      {
        id: "severity",
        source: "TargetField",
        targetField: "incidentSeverityId",
        label: "Severity",
        isRequired: false,
      },
    ] as unknown as JSONArray;
    copy.templates = [
      { id: "kept", name: "Kept", answers: { severity: SEVERITY_KEPT } },
      { id: "gone", name: "Gone", answers: { severity: SEVERITY_DELETED } },
    ] as unknown as JSONArray;

    await prepareFormCopy(copy);

    // The current project's severities, read once.
    expect(mockGetList).toHaveBeenCalledTimes(1);
    expect(mockGetList.mock.calls[0]?.[0]).toMatchObject({
      modelType: IncidentSeverity,
      query: { projectId: PROJECT_ID },
    });
    expect(copy.templates).toEqual([
      { id: "kept", name: "Kept", answers: { severity: SEVERITY_KEPT } },
      { id: "gone", name: "Gone", answers: {} },
    ]);
  });

  test("when the project's records cannot be read, the copy keeps what the questions' ids allow", async () => {
    mockGetList.mockImplementation(async (): Promise<never> => {
      throw new Error("The network is down.");
    });

    const copy: Form = new Form();
    copy.fields = [
      ...OFFICE_FORM_FIELDS,
      {
        id: "severity",
        source: "TargetField",
        targetField: "incidentSeverityId",
        label: "Severity",
        isRequired: false,
      },
    ] as unknown as JSONArray;
    copy.templates = [
      {
        id: "outage",
        name: "Outage",
        answers: { office: "Paris", removed: "x" },
        fieldSettings: { removed: "Hidden" },
      },
    ] as unknown as JSONArray;

    await prepareFormCopy(copy);

    // Still turned off, and the removed question's answer and setting gone.
    expect(copy.isEnabled).toBe(false);
    expect(copy.templates).toEqual([
      { id: "outage", name: "Outage", answers: { office: "Paris" } },
    ]);
  });

  /*
   * #10646: the records a copy names are read by their ids - never looked
   * for in the project's first 10,000 of a kind, where a monitor past them
   * read as gone and the copy's template lost its answer naming it. One
   * deleted since is left out, so the server takes the copy (a new form is
   * judged whole); the original keeps it.
   */
  describe("the records the copy names, read by their ids", () => {
    const LATE_MONITOR: string = "e1e1e1e1-0000-4000-8000-0000000000aa";
    const GONE_MONITOR: string = "e1e1e1e1-0000-4000-8000-0000000000dd";
    const GONE_LABEL: string = "e1e1e1e1-0000-4000-8000-0000000000de";

    const MONITORS_QUESTION: Record<string, unknown> = {
      id: "monitors",
      source: "TargetField",
      targetField: "monitors",
      label: "Affected Monitors",
      isRequired: false,
      allowedOptionIds: [LATE_MONITOR, GONE_MONITOR],
    };

    // The project as it is: the late monitor there, the others gone.
    const answerByIds: () => void = (): void => {
      mockGetList.mockImplementation(async (options: unknown) => {
        const query: Record<string, unknown> = (
          options as { query: Record<string, unknown> }
        ).query;
        const ids: Array<string> =
          query["_id"] instanceof Includes
            ? (query["_id"] as Includes).values.map((value: unknown) => {
                return String(value).toLowerCase();
              })
            : [];

        return {
          data:
            (options as { modelType: unknown }).modelType === Monitor &&
            ids.includes(LATE_MONITOR)
              ? [
                  Object.assign(new Monitor(), {
                    _id: LATE_MONITOR,
                    name: "WB1500KSK02",
                  }),
                ]
              : [],
          count: 0,
          skip: 0,
          limit: 10,
        };
      });
    };

    test("a monitor past the project's first 10,000 is kept, in the question, the settings and a template", async () => {
      answerByIds();

      const copy: Form = new Form();
      copy.targetType = FormTargetType.Incident;
      copy.fields = [
        {
          id: "title",
          source: "TargetField",
          targetField: "title",
          label: "Title",
          isRequired: true,
        },
        { ...MONITORS_QUESTION, allowedOptionIds: [LATE_MONITOR] },
      ] as unknown as JSONArray;
      copy.targetSettings = { monitorIds: [LATE_MONITOR] };
      copy.templates = [
        {
          id: "kiosk",
          name: "Kiosk down",
          answers: { monitors: [LATE_MONITOR] },
        },
      ] as unknown as JSONArray;

      await prepareFormCopy(copy);

      expect(
        (copy.fields as unknown as Array<Record<string, unknown>>)[1]![
          "allowedOptionIds"
        ],
      ).toEqual([LATE_MONITOR]);
      expect(copy.targetSettings).toEqual({ monitorIds: [LATE_MONITOR] });
      expect(copy.templates).toEqual([
        {
          id: "kiosk",
          name: "Kiosk down",
          answers: { monitors: [LATE_MONITOR] },
        },
      ]);

      // Read by their ids: never the project's monitors whole.
      for (const call of mockGetList.mock.calls) {
        const query: Record<string, unknown> = (
          call[0] as { query: Record<string, unknown> }
        ).query;

        expect(query["_id"]).toBeInstanceOf(Includes);
      }
    });

    test("a record deleted since is left out of the copy's questions and settings", async () => {
      answerByIds();

      const copy: Form = new Form();
      copy.targetType = FormTargetType.Incident;
      copy.fields = [MONITORS_QUESTION] as unknown as JSONArray;
      copy.targetSettings = {
        defaultTitle: "Reported",
        monitorIds: [GONE_MONITOR, LATE_MONITOR],
        labelIds: [GONE_LABEL],
      };
      copy.templates = [
        { id: "late", name: "Late", answers: { monitors: [LATE_MONITOR] } },
        { id: "gone", name: "Gone", answers: { monitors: [GONE_MONITOR] } },
      ] as unknown as JSONArray;

      await prepareFormCopy(copy);

      expect(
        (copy.fields as unknown as Array<Record<string, unknown>>)[0]![
          "allowedOptionIds"
        ],
      ).toEqual([LATE_MONITOR]);
      expect(copy.targetSettings).toEqual({
        defaultTitle: "Reported",
        monitorIds: [LATE_MONITOR],
        labelIds: [],
      });
      /*
       * A template keeps an answer its question still offers; one naming
       * only the monitor deleted since is left behind, as the public page
       * leaves it (getFormTemplateAnswers).
       */
      expect(copy.templates).toEqual([
        { id: "late", name: "Late", answers: { monitors: [LATE_MONITOR] } },
        { id: "gone", name: "Gone", answers: {} },
      ]);
    });

    /*
     * #10692: one monitor deleted since used to cost the copy the whole
     * answer, the late monitor still there with it.
     */
    test("a template answering a monitor deleted since beside one still there keeps the one still there", async () => {
      answerByIds();

      const copy: Form = new Form();
      copy.targetType = FormTargetType.Incident;
      copy.fields = [MONITORS_QUESTION] as unknown as JSONArray;
      copy.templates = [
        {
          id: "kiosks",
          name: "Kiosks down",
          answers: { monitors: [LATE_MONITOR, GONE_MONITOR] },
        },
      ] as unknown as JSONArray;

      await prepareFormCopy(copy);

      expect(copy.templates).toEqual([
        {
          id: "kiosks",
          name: "Kiosks down",
          answers: { monitors: [LATE_MONITOR] },
        },
      ]);
    });

    test("when the records cannot be read, the copy names them as the original does", async () => {
      mockGetList.mockImplementation(async (): Promise<never> => {
        throw new Error("The network is down.");
      });

      const copy: Form = new Form();
      copy.targetType = FormTargetType.Incident;
      copy.fields = [MONITORS_QUESTION] as unknown as JSONArray;
      copy.targetSettings = { monitorIds: [GONE_MONITOR, LATE_MONITOR] };

      await prepareFormCopy(copy);

      expect(
        (copy.fields as unknown as Array<Record<string, unknown>>)[0]![
          "allowedOptionIds"
        ],
      ).toEqual([LATE_MONITOR, GONE_MONITOR]);
      expect(copy.targetSettings).toEqual({
        monitorIds: [GONE_MONITOR, LATE_MONITOR],
      });
    });
  });
});

/*
 * A Duplicate card anywhere else would be one these checks never see: one
 * that asks for no name (so nothing is filled in), or opens nothing once
 * the copy is made. Every page that draws DuplicateModel is listed above.
 */
describe("every Duplicate in the product", () => {
  // A JSX use of the component, generic or not: `<DuplicateModel` + space, `<` or end of line.
  const DUPLICATE_MODEL_JSX: RegExp = /<DuplicateModel[\s<]/;
  // A list that copies by a plan (ModelTable), and the plans it brings in.
  const LIST_WITH_PLAN: RegExp = /\bduplicatePlan=\{/;
  const PLAN_IMPORT: RegExp =
    /^import (\w+) from "[./]*Utils\/DuplicatePlans\/\1";$/m;
  // A list that copies through its create form.
  const LIST_WITH_FORM: RegExp = /\bshowDuplicateButton=/;
  const LIST_OF_RULES: RegExp = /\/(\w+Rules)\.tsx$/;

  const scanRoots: Array<string> = listScanRoots(REPOSITORY_ROOT);

  const pages: Array<{ file: string; source: string }> = scanRoots
    .flatMap((root: string): Array<string> => {
      return listSourceFiles(root);
    })
    .filter((file: string): boolean => {
      return file.endsWith(".tsx");
    })
    .map((file: string): { file: string; source: string } => {
      return {
        file: path.relative(REPOSITORY_ROOT, file).split(path.sep).join("/"),
        source: fs.readFileSync(file, "utf8"),
      };
    });

  const getFilesWith: (pattern: RegExp) => Array<string> = (
    pattern: RegExp,
  ): Array<string> => {
    return pages
      .filter((page: { source: string }): boolean => {
        return pattern.test(page.source);
      })
      .map((page: { file: string }): string => {
        return page.file;
      })
      .sort();
  };

  test("is read: the walk finds the Duplicate cards and lists", () => {
    expect(scanRoots.length).toBeGreaterThan(3);
    expect(getFilesWith(DUPLICATE_MODEL_JSX)).toContain(PAGES[0]!.file);
    expect(getFilesWith(LIST_WITH_PLAN)).toContain(
      `${DASHBOARD}/Pages/Dashboards/Dashboards.tsx`,
    );
  });

  test("on a page of its own is one of those checked above", () => {
    expect(getFilesWith(DUPLICATE_MODEL_JSX)).toEqual(
      PAGES.map((page: DuplicatePage): string => {
        return page.file;
      }).sort(),
    );
  });

  // So a copy made in a list is the one made on the record's own page.
  test("in a list goes by the one plan of its kind of record", () => {
    const files: Array<string> = getFilesWith(LIST_WITH_PLAN);

    expect(files).toEqual(
      files.filter((file: string): boolean => {
        return getFilesWith(PLAN_IMPORT).includes(file);
      }),
    );
  });

  /*
   * A rule is copied in its create form, which asks for all there is to one:
   * RuleCopies.test saves the form of each of these lists as it opens. A
   * record with settings elsewhere, or parts, would lose them there.
   */
  test("through a list's create form is a rule's", () => {
    const files: Array<string> = getFilesWith(LIST_WITH_FORM);

    expect(files.length).toBeGreaterThan(5);
    expect(
      files.filter((file: string): boolean => {
        return !LIST_OF_RULES.test(file);
      }),
    ).toEqual([]);
  });
});
