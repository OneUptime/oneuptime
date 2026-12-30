import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import DataSourceSuggestionsCard from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataSourceSuggestionsCard";
import SuggestedDataChecks, {
  SUGGESTED_CHECK_NAME_TEST_ID,
  SUGGESTED_CHECKS_ERROR_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/SuggestedDataChecks";
import CloudAccountMonitorRecommendations from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/CloudAccountMonitorRecommendations";
import MonitorRecommendations from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/MonitorRecommendations";
import { RECOMMENDATIONS_NO_ACCESS_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationsNoAccess";
import DataObservabilityStoresPage from "../../../../App/FeatureSet/Dashboard/src/Pages/DataObservability/Stores";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "../../../Models/DatabaseModels/Host";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  DataObservabilitySourceOrigin,
  DataObservabilitySourceSuggestion,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import { JSONObject } from "../../../Types/JSON";
import hostRecommendations from "../../../Types/Monitor/Recommendation/Catalog/HostRecommendations";
import { MonitorRecommendationResourceType } from "../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import { readRustModuleSource } from "../../Helpers/RustSource";
import { getJestSpyOn } from "../../Spy";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

/*
 * WHAT EACH ROLE SEES OF A PAGE'S SUGGESTIONS, AND MAY DO WITH THEM (#22148).
 *
 * What was dismissed is kept in a table of its own, which the project's
 * roles alone may read, and every page read it with the rest: whoever had
 * only a product's role was shown the refusal in place of a table's
 * suggested checks, no database to connect, and an error for a resource's
 * Recommendations; and whoever could add a check or create a monitor could
 * dismiss neither. What was dismissed about a record is told to whoever
 * opens the record now, whoever may do as a suggestion says may dismiss it,
 * and for everybody else its buttons are locked and name what they take.
 *
 * The real pages, over a server that answers each role by its tables' lists.
 */
jest.unmock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationDismissalUtil",
);

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: { language: "en" },
      };
    },
  };
});

const TABLE: ObjectID = new ObjectID("22148000-0000-4000-8000-0000000000a1");
const HOST: ObjectID = new ObjectID("22148000-0000-4000-8000-0000000000a2");

const DISMISS_LOCK: string =
  "You do not have permission to dismiss suggestions.";

// What every member of a project holds, whatever their role.
const EVERY_MEMBER: Array<Permission> = [
  Permission.Public,
  Permission.CurrentUser,
  Permission.ProjectUser,
];

let held: Array<Permission> = [];
// The tables whose lists were asked for, and the requests to /recommendation-dismissal.
let listed: Array<string> = [];
let asked: Array<{ path: string; data: JSONObject }> = [];
// What was dismissed on the record the page is about.
let dismissed: Array<string> = [];

const mayRead: (model: BaseModel) => boolean = (model: BaseModel): boolean => {
  return model.getReadPermissions().some((permission: Permission): boolean => {
    return held.includes(permission);
  });
};

const holding: (
  permissions: Array<Permission>,
  blocked?: Array<Permission>,
) => void = (
  permissions: Array<Permission>,
  blocked: Array<Permission> = [],
): void => {
  held = [...permissions, ...EVERY_MEMBER];
  getJestSpyOn(PermissionUtil, "getAllPermissions").mockReturnValue(held);
  getJestSpyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
    permissions: [
      ...held.map((permission: Permission): JSONObject => {
        return { permission, labelIds: [], isBlockPermission: false };
      }),
      ...blocked.map((permission: Permission): JSONObject => {
        return { permission, labelIds: [], isBlockPermission: true };
      }),
    ],
  });
};

// What a project is made with, for whoever may read it.
const RECORDS: Array<{
  model: { new (): BaseModel };
  rows: Array<Record<string, unknown>>;
}> = [
  {
    model: MonitorStatus,
    rows: [
      {
        _id: "22148000-0000-4000-8000-0000000000b1",
        name: "Operational",
        isOperationalState: true,
        priority: 1,
      },
      {
        _id: "22148000-0000-4000-8000-0000000000b2",
        name: "Offline",
        isOfflineState: true,
        priority: 2,
      },
    ],
  },
  {
    model: IncidentSeverity,
    rows: [
      {
        _id: "22148000-0000-4000-8000-0000000000b3",
        name: "Critical",
        order: 1,
      },
    ],
  },
  {
    model: AlertSeverity,
    rows: [
      {
        _id: "22148000-0000-4000-8000-0000000000b4",
        name: "Critical",
        order: 1,
      },
    ],
  },
];

// The records the server opens for the reader before it says what was dismissed on them.
const RECORDS_OF_SUGGESTIONS: Record<string, { new (): BaseModel }> = {
  DataAsset: DataAsset,
  Project: Project,
  Host: Host,
};

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/data-observability`);
  listed = [];
  asked = [];
  dismissed = [];

  getJestSpyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
  getJestSpyOn(ModelAPI, "getList").mockImplementation(
    async (request: { modelType: { new (): BaseModel } }): Promise<unknown> => {
      const model: BaseModel = new request.modelType();

      listed.push(model.tableName!);

      if (!mayRead(model)) {
        throw new HTTPErrorResponse(
          422,
          {
            message: `You do not have permission to read ${model.pluralName}.`,
          },
          {},
        );
      }

      const data: Array<BaseModel> = (
        RECORDS.find((records: { model: { new (): BaseModel } }): boolean => {
          return records.model === request.modelType;
        })?.rows || []
      ).map((row: Record<string, unknown>): BaseModel => {
        return Object.assign(new request.modelType(), row);
      });

      return { data, count: data.length, skip: 0, limit: data.length };
    },
  );
  getJestSpyOn(API, "post").mockImplementation(
    async (request: { url: unknown; data: JSONObject }): Promise<unknown> => {
      const path: string = String(request.url).split(
        "/recommendation-dismissal/",
      )[1]!;

      asked.push({ path, data: request.data });

      if (path !== "read") {
        return new HTTPResponse<JSONObject>(200, {}, {});
      }

      const record: { new (): BaseModel } =
        RECORDS_OF_SUGGESTIONS[request.data["resourceType"] as string]!;

      return new HTTPResponse<JSONObject>(
        200,
        {
          dismissals: mayRead(new record())
            ? dismissed.map((recommendationId: string): JSONObject => {
                return {
                  _id: ObjectID.generate().toString(),
                  recommendationId,
                  resourceId: (request.data["resourceIds"] as Array<string>)[0],
                  dismissalReason: null,
                };
              })
            : [],
        },
        {},
      );
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

/*
 * Why a button is locked, as the pointer over it shows it: read from what
 * holds the button, which itself takes neither pointer nor focus.
 */
const reasonOf: (button: HTMLElement) => Promise<string> = async (
  button: HTMLElement,
): Promise<string> => {
  const holder: HTMLElement =
    button.closest<HTMLElement>('[tabindex="0"]') || button;

  fireEvent.mouseEnter(holder);

  return await waitFor((): string => {
    const reason: HTMLElement | null = document.getElementById(
      holder.getAttribute("aria-describedby") || "no reason is shown",
    );

    expect(reason).not.toBeNull();

    return reason!.textContent || "";
  });
};

const button: (name: string) => HTMLElement = (name: string): HTMLElement => {
  return screen.getAllByRole("button", { name })[0]!;
};

const expectLocked: (name: string, reason: string) => Promise<void> = async (
  name: string,
  reason: string,
): Promise<void> => {
  expect({ name, isLocked: button(name).hasAttribute("disabled") }).toEqual({
    name,
    isLocked: true,
  });
  expect(await reasonOf(button(name))).toBe(reason);
};

const expectOffered: (name: string) => void = (name: string): void => {
  expect({ name, isLocked: button(name).hasAttribute("disabled") }).toEqual({
    name,
    isLocked: false,
  });
};

describe("a table's suggested checks", () => {
  const drawChecks: () => Promise<void> = async (): Promise<void> => {
    getJestSpyOn(DataObservabilityApi, "getTableSensitivity").mockResolvedValue(
      [],
    );

    render(
      <MemoryRouter>
        <SuggestedDataChecks
          dataAssetId={TABLE}
          dataStoreId={null}
          tableName="orders"
          columns={[
            { name: "id", dataType: "bigint", isNullable: false, position: 1 },
          ]}
          onChecksAdded={() => {}}
        />
      </MemoryRouter>,
    );

    await screen.findByText("Suggested Checks");
  };

  test.each([
    Permission.DataObservabilityAdmin,
    Permission.DataObservabilityMember,
    Permission.TelemetryAdmin,
    Permission.TelemetryMember,
    Permission.ProjectMember,
  ])(
    "a %s sees them, adds them and dismisses them",
    async (role: Permission) => {
      holding([role]);
      await drawChecks();

      expect(screen.queryByTestId(SUGGESTED_CHECKS_ERROR_TEST_ID)).toBeNull();
      expect(screen.getAllByTestId(SUGGESTED_CHECK_NAME_TEST_ID)).toHaveLength(
        1,
      );
      expectOffered("Add All");
      expectOffered("Add");
      expectOffered("Dismiss");

      fireEvent.click(button("Dismiss"));

      await waitFor(() => {
        expect(screen.queryByTestId(SUGGESTED_CHECK_NAME_TEST_ID)).toBeNull();
      });
      expect(asked).toEqual([
        {
          path: "read",
          data: {
            recommendationType: "DataCheck",
            resourceType: "DataAsset",
            resourceIds: [TABLE.toString()],
          },
        },
        {
          path: "dismiss",
          data: {
            recommendationType: "DataCheck",
            recommendationId: expect.any(String),
            resourceType: "DataAsset",
            resourceId: TABLE.toString(),
          },
        },
      ]);
    },
  );

  test.each([
    Permission.DataObservabilityViewer,
    Permission.TelemetryViewer,
    Permission.Viewer,
    // A custom role that may only look at tables.
    Permission.ReadDataAsset,
  ])(
    "a %s sees them, and why the buttons are locked",
    async (role: Permission) => {
      holding([role]);
      await drawChecks();

      expect(screen.queryByTestId(SUGGESTED_CHECKS_ERROR_TEST_ID)).toBeNull();
      expect(screen.getAllByTestId(SUGGESTED_CHECK_NAME_TEST_ID)).toHaveLength(
        1,
      );

      const takes: string = "You need this permission: Edit Data Asset.";

      await expectLocked(
        "Add All",
        `You do not have permission to add checks. ${takes}`,
      );
      await expectLocked(
        "Add",
        `You do not have permission to add checks. ${takes}`,
      );
      await expectLocked("Dismiss", `${DISMISS_LOCK} ${takes}`);
    },
  );

  test("what somebody dismissed is not suggested to anybody who opens the table", async () => {
    holding([Permission.DataObservabilityViewer]);
    await drawChecks();

    const suggested: number = screen.getAllByTestId(
      SUGGESTED_CHECK_NAME_TEST_ID,
    ).length;

    cleanup();
    // The server's name for the one suggested: a duplicate in the key's column.
    dismissed = ["DuplicateCount:id"];
    render(
      <MemoryRouter>
        <SuggestedDataChecks
          dataAssetId={TABLE}
          dataStoreId={null}
          tableName="orders"
          columns={[
            { name: "id", dataType: "bigint", isNullable: false, position: 1 },
          ]}
          onChecksAdded={() => {}}
        />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(asked).toHaveLength(2);
    });

    expect(suggested).toBe(1);
    expect(screen.queryByTestId(SUGGESTED_CHECK_NAME_TEST_ID)).toBeNull();
  });
});

describe("the databases a project could connect", () => {
  const ORDERS_DB: DataObservabilitySourceSuggestion = {
    id: "traces:orders-db",
    dataStoreId: "22148000-0000-4000-8000-0000000000c1",
    name: "orders-db",
    kind: "PostgreSQL",
    origin: DataObservabilitySourceOrigin.Traces,
    hasSavedConnection: false,
    databaseServerId: null,
    connectionExample: null,
  } as unknown as DataObservabilitySourceSuggestion;

  const drawDatabases: () => Promise<jest.Mock> =
    async (): Promise<jest.Mock> => {
      const onConnect: jest.Mock = jest.fn();

      getJestSpyOn(
        DataObservabilityApi,
        "getSourceSuggestions",
      ).mockResolvedValue([ORDERS_DB]);
      render(
        <MemoryRouter>
          <DataSourceSuggestionsCard onConnect={onConnect} />
        </MemoryRouter>,
      );

      await screen.findByText("orders-db");

      return onConnect;
    };

  test.each([
    Permission.DataObservabilityAdmin,
    Permission.TelemetryAdmin,
    Permission.ProjectAdmin,
  ])("a %s connects one, or dismisses it", async (role: Permission) => {
    holding([role]);

    const onConnect: jest.Mock = await drawDatabases();

    expectOffered("Connect");
    fireEvent.click(button("Connect"));
    expect(onConnect).toHaveBeenCalledWith(ORDERS_DB);

    expectOffered("Dismiss");
    fireEvent.click(button("Dismiss"));

    await waitFor(() => {
      expect(screen.queryByText("orders-db")).toBeNull();
    });
    expect(asked[1]).toEqual({
      path: "dismiss",
      data: {
        recommendationType: "DataSource",
        recommendationId: "traces:orders-db",
        resourceType: "Project",
        resourceId: PROJECT_ID,
      },
    });
  });

  test.each([
    Permission.DataObservabilityMember,
    Permission.DataObservabilityViewer,
    Permission.TelemetryViewer,
    Permission.ReadDataAsset,
  ])(
    "a %s sees them, and why the buttons are locked",
    async (role: Permission) => {
      holding([role]);

      const onConnect: jest.Mock = await drawDatabases();
      const takes: string = "You need this permission: Create Data Asset.";

      await expectLocked(
        "Connect",
        `You do not have permission to connect databases. ${takes}`,
      );
      await expectLocked("Dismiss", `${DISMISS_LOCK} ${takes}`);

      fireEvent.click(button("Connect"));
      expect(onConnect).not.toHaveBeenCalled();
    },
  );

  // The dismissals' own list lets a Project Member in, who may not connect.
  test("a Project Member dismisses one, and does not connect it", async () => {
    holding([Permission.ProjectMember]);
    await drawDatabases();

    await expectLocked(
      "Connect",
      "You do not have permission to connect databases. You need this permission: Create Data Asset.",
    );
    expectOffered("Dismiss");
  });
});

describe("connecting a database nobody suggested", () => {
  const drawDatabases: () => Promise<void> = async (): Promise<void> => {
    getJestSpyOn(DataObservabilityApi, "getStores").mockResolvedValue([]);
    getJestSpyOn(
      DataObservabilityApi,
      "getSourceSuggestions",
    ).mockResolvedValue([]);
    render(
      <MemoryRouter>
        <DataObservabilityStoresPage {...({} as PageComponentProps)} />
      </MemoryRouter>,
    );

    await screen.findByText(/^No database yet\./);
  };

  test("on the Databases page, for whoever may add data assets", async () => {
    holding([Permission.DataObservabilityAdmin]);
    await drawDatabases();

    expectOffered("Connect a Database");
  });

  test("locked for whoever may not, and what it takes", async () => {
    holding([Permission.DataObservabilityMember]);
    await drawDatabases();

    await expectLocked(
      "Connect a Database",
      "You do not have permission to connect databases. You need this permission: Create Data Asset.",
    );
    expectOffered("Refresh");
  });

  test("is locked for exactly who the server refuses", () => {
    const allowed: RegExpMatchArray | null = readRustModuleSource(
      path.resolve(
        __dirname,
        "../../../../../rust/crates/ou-domain-platform/src/security_data",
      ),
    ).match(/const DATA_OBSERVABILITY_CONNECT: &\[&str\] = &\[([^\]]+)\]/);

    expect([...new DataAsset().getCreatePermissions()].sort()).toEqual(
      Array.from(
        allowed![1]!.matchAll(/"([^"]+)"/g),
        (role: RegExpMatchArray): string => {
          return role[1]!;
        },
      ).sort(),
    );
  });
});

describe("the monitors recommended for a resource", () => {
  const drawRecommendations: () => void = (): void => {
    goTo(`/dashboard/${PROJECT_ID}/hosts/${HOST.toString()}/recommendations`);
    render(
      <MemoryRouter>
        <MonitorRecommendations
          resourceType={MonitorRecommendationResourceType.Host}
          catalogDefinition={hostRecommendations}
          resourceIdentifier="web-1"
          resourceDisplayName="web-1"
          resourceId={HOST}
        />
      </MemoryRouter>,
    );
  };

  // The first recommendation of the list, whichever it is.
  const firstCross: () => Promise<HTMLElement> =
    async (): Promise<HTMLElement> => {
      return (await screen.findAllByRole("button", { name: /^Dismiss / }))[0]!;
    };

  test.each([
    [[Permission.HostAdmin]],
    [[Permission.HostMember]],
    [[Permission.HostViewer]],
    [[Permission.DataObservabilityAdmin]],
    // Every other part of what a monitor is made with, but no monitors.
    [
      [
        Permission.HostAdmin,
        Permission.IncidentAdmin,
        Permission.AlertAdmin,
        Permission.OnCallAdmin,
      ],
    ],
  ])(
    "%j alone is told what is missing, and nothing is asked for in vain",
    async (roles: Array<Permission>) => {
      holding(roles);
      drawRecommendations();

      const note: HTMLElement = await screen.findByTestId(
        RECOMMENDATIONS_NO_ACCESS_TEST_ID,
      );

      expect(note).toHaveTextContent("Read Monitor");
      expect(screen.getByText("Recommended Monitors")).toBeInTheDocument();
      expect(listed).toEqual([]);
      expect(asked).toEqual([]);
    },
  );

  test("whoever may see monitors sees what is recommended, and why nothing can be done about it", async () => {
    holding([Permission.HostViewer, Permission.MonitorViewer]);
    drawRecommendations();

    const cross: HTMLElement = await firstCross();
    const takes: string = "You need this permission: Create Monitor.";

    expect(cross).toBeDisabled();
    expect(await reasonOf(cross)).toBe(`${DISMISS_LOCK} ${takes}`);
    await expectLocked(
      "Create Monitors",
      `You do not have permission to create monitors. ${takes}`,
    );
    // What a monitor is made with is nobody's to read who makes none.
    expect(listed).not.toContain("IncidentSeverity");
    expect(listed).not.toContain("OnCallDutyPolicy");
  });

  test("whoever may create monitors but not read what one is made with dismisses, and is told what is missing", async () => {
    holding([Permission.HostMember, Permission.MonitorMember]);
    drawRecommendations();

    expect(await firstCross()).toBeEnabled();
    await expectLocked(
      "Create Monitors",
      "You do not have permission to create monitors. You need this permission: Read Incident Severity.",
    );
  });

  /*
   * A block on another product's role is no block on what a monitor is made
   * with (#22213).
   */
  test.each([
    Permission.NetworkViewer,
    Permission.NetworkMember,
    Permission.VMwareViewer,
  ])(
    "a Project Member whose team blocks %s creates and dismisses",
    async (blocked: Permission) => {
      holding([Permission.ProjectMember], [blocked]);
      drawRecommendations();

      expect(await firstCross()).toBeEnabled();
      expect(await reasonOf(button("Create Monitors"))).not.toContain(
        "permission",
      );
      expect(listed).toContain(new MonitorStatus().tableName);
    },
  );

  /*
   * Every member reads what a status is called (#22213). To set a monitor up
   * takes more: which status says that it works, and which that it is down.
   */
  test("whoever may create monitors but not read what a status counts as is told what is missing", async () => {
    holding([
      Permission.HostMember,
      Permission.ReadProjectMonitor,
      Permission.CreateProjectMonitor,
      Permission.IncidentViewer,
      Permission.AlertViewer,
      Permission.OnCallViewer,
    ]);
    drawRecommendations();

    expect(await firstCross()).toBeEnabled();
    await expectLocked(
      "Create Monitors",
      "You do not have permission to create monitors. You need this permission: Read Monitor Status.",
    );
    expect(listed).not.toContain(new MonitorStatus().tableName);
  });

  test("whoever may do all of it creates and dismisses", async () => {
    holding([
      Permission.HostMember,
      Permission.MonitorMember,
      Permission.IncidentViewer,
      Permission.AlertViewer,
      Permission.OnCallViewer,
    ]);
    drawRecommendations();

    expect(await firstCross()).toBeEnabled();
    expect(button("Create Monitors")).toBeDisabled();
    // Nothing is ticked yet: that is why, and no permission is named.
    expect(await reasonOf(button("Create Monitors"))).not.toContain(
      "permission",
    );
    expect(listed).toEqual(
      expect.arrayContaining([
        new MonitorStatus().tableName,
        new IncidentSeverity().tableName,
        new AlertSeverity().tableName,
        new OnCallDutyPolicy().tableName,
      ]),
    );
  });

  test("a browser that does not know the reader's permissions yet learns them from the refusal", async () => {
    holding([Permission.HostViewer, Permission.MonitorViewer]);
    // None until the first answer comes, whose headers bring them.
    getJestSpyOn(PermissionUtil, "getAllPermissions").mockImplementation(
      (): Array<Permission> => {
        return listed.length > 0 ? held : [];
      },
    );
    drawRecommendations();

    expect(await firstCross()).toBeDisabled();
  });

  test("a project without a status to give a monitor is told so, by whoever may create one", async () => {
    const statuses: Array<Record<string, unknown>> = RECORDS[0]!.rows;

    RECORDS[0]!.rows = [];

    try {
      holding([Permission.ProjectMember]);
      drawRecommendations();

      expect(
        await screen.findByText(
          /^This project has no operational monitor status\./,
        ),
      ).toBeInTheDocument();
    } finally {
      RECORDS[0]!.rows = statuses;
    }
  });
});

describe("the monitors recommended for a cloud account", () => {
  test("whoever may not see monitors is told what is missing, and nothing is asked for in vain", async () => {
    goTo(
      `/dashboard/${PROJECT_ID}/cloud/accounts/22148000-0000-4000-8000-0000000000d1/recommendations`,
    );
    holding([Permission.CloudAdmin]);
    render(
      <MemoryRouter>
        <CloudAccountMonitorRecommendations
          provider="aws"
          cloudAccountId="123456789012"
        />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId(RECOMMENDATIONS_NO_ACCESS_TEST_ID),
    ).toHaveTextContent("Read Monitor");
    expect(listed).toEqual([]);
    expect(asked).toEqual([]);
  });
});
