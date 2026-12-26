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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * Cloud > Connect > Connected accounts. Only what the list hands to
 * ModelTable, and what it draws around it, is under test, so ModelTable is
 * captured instead of rendered:
 *
 *   - it reads the connections of this project with what the list shows,
 *     never their credentials or what a read keeps for the next one;
 *   - each row, in three columns that fit beside the side menu: the
 *     account (its name, then its cloud and what it reads on one quiet
 *     line, without repeating what the name says); how it is doing, when it
 *     was last read and how often it is read - not while it is turned off;
 *     and how many resources its last read found, as the way to them, with
 *     the first two regions and how many more;
 *   - its actions: View error only while it is not working, Read now and
 *     Turn off while it is on, Turn on while it is off, Test, Edit, Stream
 *     metrics and logs on an AWS or Azure connection, Stream logs on a
 *     Google Cloud one - and Stop streaming once it streams, asked first,
 *     in its cloud's words, with the command that deletes what streams -
 *     each greyed, with why, without the right to change connections;
 *   - what each collects, under its status: its metrics and how often,
 *     and its logs - which come only through a stream set up in the
 *     cloud - with Set up logs beside logs not collected, which opens its
 *     streaming dialog on its logs, locked with why for a reader who may
 *     not change connections (#12549);
 *   - a connection that streams says how streaming is doing under how it
 *     is read, in its cloud's words;
 *   - Read now queues a read, and the row says it is reading - Read now
 *     put away - until the connection's last read time moves, asked of the
 *     one connection now and then, when the list loads again by itself; it
 *     gives up after a read's longest time. Test opens a test of the saved
 *     connection; View error says what went wrong in a test's words, the
 *     stored error under them.
 */

const mockCapturedTableProps: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): null => {
      mockCapturedTableProps.push(props);
      return null;
    },
  };
});

import CloudConnectionsTable from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectionsTable";
import { LinkedConnectionState } from "../../../../App/FeatureSet/Dashboard/src/Components/Connections/LinkedConnection";
import { CLOUD_STREAM_COMMAND_MAX_HEIGHT } from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudStreamParts";
import {
  READ_NOW_GIVE_UP_MS,
  READ_NOW_POLL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/Connect/CloudConnectApi";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import ActionButtonSchema from "../../../UI/Components/ActionButton/ActionButtonSchema";
import splitActionButtons, {
  SplitActionButtonsResult,
  getActionButtonLock,
} from "../../../UI/Components/ActionButton/SplitActionButtons";
import Route from "../../../Types/API/Route";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { AWS_STREAM_TEMPLATE_VERSION } from "../../../Types/Cloud/CloudKeyMetrics";
import { CloudConnectionFailureKind } from "../../../Types/CloudConnection/CloudConnectionTest";
import {
  AWS_ROLE_WITHOUT_EXTERNAL_ID_REFUSAL,
  AWS_ROLE_WITHOUT_EXTERNAL_ID_WORDS,
} from "../../../Types/CloudConnection/AwsRoleExternalIdRefusal";
import {
  getAwsExternalIdConditionText,
  getAwsExternalIdForProject,
} from "../../../Types/CloudConnection/CloudConnectionSetupCommands";
import { getRefusalText } from "../../../Types/Exception/RefusalWithValues";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { CloudStreamRefusalReason } from "../../../Types/CloudConnection/CloudStream";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { PermissionGateResult } from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

interface CapturedAction {
  title: string;
  disabled?: boolean;
  tooltip?: string;
  isVisible?: (item: CloudConnection) => boolean;
  getDisabledReason?: (item: CloudConnection) => string | undefined;
  getConfirmation?: (item: CloudConnection) =>
    | {
        title: string;
        description: string | React.ReactElement;
        submitButtonText: string;
        submitButtonType?: ButtonStyleType | undefined;
        details?: React.ReactElement | undefined;
      }
    | undefined;
  onClick: (
    item: CloudConnection,
    done: () => void,
    onError?: (error: Error) => void,
  ) => void | Promise<void>;
}

interface CapturedColumn {
  title: string;
  getElement: (item: CloudConnection) => React.ReactElement;
}

const CONNECTION_ID: string = "20000000-0000-4000-8000-000000000001";
const RESOURCES_ROUTE: Route = new Route(
  `/dashboard/${PROJECT_ID}/cloud/resources`,
);

let postSpy: jest.Spied<typeof API.post>;
let updateSpy: jest.Spied<typeof ModelAPI.updateById>;
let getItemSpy: jest.Spied<typeof ModelAPI.getItem>;

const READ_AT: Date = new Date("2026-10-21T10:00:00.000Z");
const READ_AGAIN_AT: Date = new Date("2026-10-21T10:04:00.000Z");

function connection(fields: Partial<CloudConnection> = {}): CloudConnection {
  const item: CloudConnection = new CloudConnection();
  item._id = CONNECTION_ID;
  item.name = "Production AWS";
  item.provider = CloudProvider.AWS;
  item.isEnabled = true;
  item.config = { authMethod: "aws-role", readIntervalInMinutes: "10" };
  Object.assign(item, fields);
  return item;
}

function readResult(data: JSONObject): JSONObject {
  return {
    status: "success",
    accounts: ["123456789012"],
    resourceCount: 0,
    resourceTypes: [],
    regions: [],
    newResources: 0,
    archivedResources: 0,
    pointsWritten: 0,
    requestCount: 0,
    warnings: [],
    durationMs: 1,
    finishedAt: "2026-10-21T10:00:00.000Z",
    ...data,
  };
}

beforeEach(() => {
  mockCapturedTableProps.length = 0;
  // The read watch's looks come exactly on their interval.
  tickOnTheInterval();
  goTo(`/dashboard/${PROJECT_ID}/cloud/connect`);
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(PROJECT_ID),
  );
  postSpy = jest
    .spyOn(API, "post")
    .mockResolvedValue(new HTTPResponse<JSONObject>(200, { queued: true }, {}));
  updateSpy = jest
    .spyOn(ModelAPI, "updateById")
    .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));
  // The connection as the list asks after a read it started: not read again yet.
  getItemSpy = jest
    .spyOn(ModelAPI, "getItem")
    .mockImplementation(async (): Promise<CloudConnection> => {
      return connection({ lastPulledAt: READ_AT });
    });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

// The promises a tick of the read watch awaits.
async function settle(): Promise<void> {
  for (let index: number = 0; index < 5; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function tick(milliseconds: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(milliseconds);
  });
  await settle();
}

function renderTable(
  updateGate: PermissionGateResult = { isAllowed: true },
  onEdit: MockFunction = getJestMockFunction(),
  linkedConnection?: LinkedConnectionState | undefined,
): void {
  render(
    <MemoryRouter>
      <CloudConnectionsTable
        refreshToggle="0"
        updateGate={updateGate}
        linkedConnection={linkedConnection}
        resourcesRoute={RESOURCES_ROUTE}
        onEdit={onEdit}
        onConnectionsLoaded={getJestMockFunction()}
      />
    </MemoryRouter>,
  );
}

function tableProps(): Record<string, unknown> {
  expect(mockCapturedTableProps.length).toBeGreaterThan(0);
  return mockCapturedTableProps[mockCapturedTableProps.length - 1]!;
}

function action(title: string): CapturedAction {
  const found: CapturedAction | undefined = (
    tableProps()["actionButtons"] as Array<CapturedAction>
  ).find((item: CapturedAction): boolean => {
    return item.title === title;
  });
  expect(found).toBeDefined();
  return found!;
}

function column(title: string): CapturedColumn {
  const found: CapturedColumn | undefined = (
    tableProps()["columns"] as Array<CapturedColumn>
  ).find((item: CapturedColumn): boolean => {
    return item.title === title;
  });
  expect(found).toBeDefined();
  return found!;
}

function drawCell(title: string, item: CloudConnection): HTMLElement {
  const { container } = render(
    <MemoryRouter>{column(title).getElement(item)}</MemoryRouter>,
  );
  return container;
}

describe("what the list reads", () => {
  test("this project's connections, with what the list shows - never credentials, read state or stream key hashes", () => {
    renderTable();

    const props: Record<string, unknown> = tableProps();

    expect(props["modelType"]).toBe(CloudConnection);
    expect((props["query"] as JSONObject)["projectId"]?.toString()).toBe(
      PROJECT_ID,
    );
    expect(Object.keys(props["selectMoreFields"] as JSONObject).sort()).toEqual(
      [
        "config",
        "isEnabled",
        "lastError",
        "lastPullResult",
        "lastPulledAt",
        "lastSuccessfulPullAt",
        "provider",
        /*
         * When its stream key was made, what its streams delivered, and
         * for Azure whose event hubs are read.
         */
        "streamKeyCreatedAt",
        "streamState",
        "streamSummary",
      ],
    );
    expect(props["isDeleteable"]).toBe(true);
    expect(props["isEditable"]).toBe(false);
    expect(props["isCreateable"]).toBe(false);
    expect(props["noItemsMessage"]).toBe(
      "No cloud account connected yet. Pick one above.",
    );
    expect(
      (props["columns"] as Array<CapturedColumn>).map(
        (item: CapturedColumn): string => {
          return item.title;
        },
      ),
    ).toEqual(["Account", "Status", "Resources"]);
  });
});

/*
 * #11553: a security case's link names the AWS connection it means. For a
 * reader who may only see connections, the page opens the list on it: the
 * list reads that one connection, and says which it is, with the way back
 * to all of them.
 */
describe("a list opened on the connection a link names (#11553)", () => {
  const LINKED_ID: string = "5d0c2a7e-0000-4000-8000-00000000c0de";

  function linked(
    connection: LinkedConnectionState["connection"],
    showAll: MockFunction = getJestMockFunction(),
  ): LinkedConnectionState {
    return {
      filterId: LINKED_ID,
      connection,
      showAll: showAll as unknown as () => void,
    };
  }

  test("reads that one connection of this project, and names it above its row, with Show all connections", () => {
    const showAll: MockFunction = getJestMockFunction();

    renderTable(
      { isAllowed: false, disabledReason: "Read only." },
      getJestMockFunction(),
      linked({ id: LINKED_ID, name: "Production" }, showAll),
    );

    const query: JSONObject = tableProps()["query"] as JSONObject;

    expect(query["projectId"]?.toString()).toBe(PROJECT_ID);
    expect(query["_id"]).toBe(LINKED_ID);

    const { container } = render(
      <MemoryRouter>
        {tableProps()["topContent"] as React.ReactElement}
      </MemoryRouter>,
    );
    const notice: HTMLElement = within(container).getByTestId(
      "cloud-connections-linked-connection",
    );

    expect(notice).toHaveTextContent(
      "Showing Production, the connection a security case links to.",
    );
    expect(notice).toHaveTextContent("Show all connections");

    fireEvent.click(within(notice).getByRole("button"));

    expect(showAll).toHaveBeenCalledTimes(1);
  });

  test("while its name is read the list is on it already, and says nothing yet", () => {
    renderTable(
      { isAllowed: false, disabledReason: "Read only." },
      getJestMockFunction(),
      linked(null),
    );

    expect((tableProps()["query"] as JSONObject)["_id"]).toBe(LINKED_ID);
    expect(tableProps()["topContent"]).toBeUndefined();
  });

  test("with no link, every connection of the project, and no notice", () => {
    renderTable();

    expect(tableProps()["query"] as JSONObject).not.toHaveProperty("_id");
    expect(tableProps()["topContent"]).toBeUndefined();
  });
});

describe("a row", () => {
  test("the account: its name, its cloud and what it reads", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Account",
      connection({ lastPullResult: readResult({}) }),
    );

    expect(cell).toHaveTextContent("Production AWS");
    expect(cell).toHaveTextContent("Amazon Web Services · 123456789012");
    expect(
      within(cell).getByTestId("cloud-connection-accounts"),
    ).toHaveTextContent("123456789012");
  });

  test("a name that says its cloud is not followed by it again: the line under it says what it reads", () => {
    renderTable();

    const azure: HTMLElement = drawCell(
      "Account",
      connection({
        name: "Microsoft Azure",
        provider: CloudProvider.Azure,
        lastPullResult: readResult({
          accounts: ["7c4a1f2e-9d3b-4e5f-8a6b-1c2d3e4f5a6b"],
        }),
      }),
    );

    expect(azure.textContent?.split("Microsoft Azure")).toHaveLength(2);
    expect(
      within(azure).getByTestId("cloud-connection-subtitle"),
    ).toHaveTextContent(/^7c4a1f2e-9d3b-4e5f-8a6b-1c2d3e4f5a6b$/);
    // Cut, not widening the table: the whole line on hover.
    expect(
      within(azure).getByTestId("cloud-connection-subtitle"),
    ).toHaveAttribute("title", "7c4a1f2e-9d3b-4e5f-8a6b-1c2d3e4f5a6b");

    // The name says both: nothing under it.
    const gcp: HTMLElement = drawCell(
      "Account",
      connection({
        name: "Google Cloud acme-prod",
        provider: CloudProvider.GCP,
        lastPullResult: readResult({ accounts: ["acme-prod"] }),
      }),
    );

    expect(gcp).toHaveTextContent(/^Google Cloud acme-prod$/);
    expect(
      within(gcp).queryByTestId("cloud-connection-subtitle"),
    ).not.toBeInTheDocument();
  });

  test("the account says once what its name already says", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Account",
      connection({
        name: "AWS 123456789012",
        lastPullResult: readResult({}),
      }),
    );

    expect(cell).toHaveTextContent("AWS 123456789012");
    expect(cell).toHaveTextContent("Amazon Web Services");
    // The account is in the name: no second line repeats it.
    expect(
      within(cell).queryByTestId("cloud-connection-accounts"),
    ).not.toBeInTheDocument();
    expect(cell.textContent?.split("123456789012")).toHaveLength(2);
  });

  test("its resources: none yet before a read; after, how many as the way to them, and where", () => {
    renderTable();

    expect(drawCell("Resources", connection())).toHaveTextContent("None yet");

    const cell: HTMLElement = drawCell(
      "Resources",
      connection({
        lastPullResult: readResult({
          resourceCount: 14,
          resourceTypes: [
            { type: "AWS::EC2::Instance", count: 10 },
            { type: "AWS::RDS::DBInstance", count: 4 },
          ],
          regions: [{ region: "us-east-1", count: 14 }],
        }),
      }),
    );

    expect(
      within(cell).getByTestId("cloud-connection-resource-count"),
    ).toHaveTextContent("14 resources");
    expect(
      within(cell).getByTestId("cloud-connection-resource-count").closest("a"),
    ).toHaveAttribute("href", RESOURCES_ROUTE.toString());
    expect(
      within(cell).getByTestId("cloud-connection-regions"),
    ).toHaveTextContent("us-east-1");
    // By service is the test's to say: the row stays two short lines.
    expect(
      within(cell).queryByTestId("cloud-resource-groups-types"),
    ).not.toBeInTheDocument();
  });

  test("its regions: the first two, and how many more", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Resources",
      connection({
        lastPullResult: readResult({
          resourceCount: 1,
          regions: [
            { region: "us-east-1", count: 20 },
            { region: "eu-west-1", count: 10 },
            { region: "ap-south-1", count: 5 },
            { region: "sa-east-1", count: 1 },
          ],
        }),
      }),
    );

    expect(cell).toHaveTextContent("1 resource");
    expect(
      within(cell).getByTestId("cloud-connection-regions"),
    ).toHaveTextContent("us-east-1, eu-west-1 +2 more");
  });

  test("its status: how it is doing, when it was last read and how often it is", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Status",
      connection({
        lastPulledAt: READ_AT,
        lastSuccessfulPullAt: READ_AT,
      }),
    );

    expect(cell).toHaveTextContent("Working");
    expect(
      within(cell).getByTestId("cloud-connection-last-read"),
    ).toHaveTextContent(
      `Last read ${OneUptimeDate.getDateAsLocalShortDateTimeString(READ_AT)}`,
    );
    // The whole date and time zone on hover.
    expect(
      within(cell).getByTestId("cloud-connection-last-read"),
    ).toHaveAttribute(
      "title",
      OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(READ_AT),
    );
    expect(
      within(cell).getByTestId("cloud-connection-read-interval"),
    ).toHaveTextContent("Every 10 minutes");
  });

  /*
   * #12549: a connection that worked said "Working" and nothing of its
   * logs, which come only through a stream set up in the cloud - so an
   * account looked fully collected until someone looked for its logs.
   */
  test("what it collects: its metrics and how often, and its logs - not collected yet, with Set up logs beside them", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Status",
      connection({
        lastPulledAt: READ_AT,
        lastSuccessfulPullAt: READ_AT,
      }),
    );
    const collection: HTMLElement = within(cell).getByTestId(
      "cloud-connection-collection",
    );

    expect(collection).toHaveTextContent("Metrics");
    expect(
      within(collection).getByTestId("cloud-connection-read-interval"),
    ).toHaveTextContent("Every 10 minutes");
    expect(collection).toHaveTextContent("Logs");
    expect(
      within(collection).getByTestId("cloud-connection-logs"),
    ).toHaveTextContent("Not collected");
    expect(
      within(collection).getByTestId("cloud-connection-set-up-logs"),
    ).toBeEnabled();
    // Under how it is doing and when it was last read.
    expect(
      within(cell)
        .getByTestId("cloud-connection-last-read")
        .compareDocumentPosition(collection) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("a connection whose stream brings its logs says they come, and offers nothing to set up", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Status",
      connection({
        lastSuccessfulPullAt: READ_AT,
        streamKeyCreatedAt: new Date(Date.now() - 2 * 24 * 60 * 60 * 1000),
        streamSummary: {
          logSources: [
            {
              accountId: "123456789012",
              region: "us-east-1",
              logGroups: ["/aws/lambda/checkout"],
              lastAt: new Date(Date.now() - 10 * 60 * 1000).toISOString(),
            },
          ],
        },
      }),
    );

    expect(within(cell).getByTestId("cloud-connection-logs")).toHaveTextContent(
      "Receiving",
    );
    expect(
      within(cell).queryByTestId("cloud-connection-set-up-logs"),
    ).not.toBeInTheDocument();
  });

  test("never read: waiting says so alone; a first read that failed says it was never read", () => {
    renderTable();

    const waiting: HTMLElement = drawCell("Status", connection());

    expect(waiting).toHaveTextContent("Waiting for the first read");
    expect(
      within(waiting).queryByTestId("cloud-connection-last-read"),
    ).not.toBeInTheDocument();

    const failing: HTMLElement = drawCell(
      "Status",
      connection({
        lastError: "AccessDenied",
        lastPulledAt: READ_AT,
      }),
    );

    expect(failing).toHaveTextContent("Not working");
    expect(
      within(failing).getByTestId("cloud-connection-last-read"),
    ).toHaveTextContent("Not read yet");
  });

  test("a connection turned off is not read: no 'every 10 minutes' under it", () => {
    renderTable();

    const cell: HTMLElement = drawCell(
      "Status",
      connection({
        isEnabled: false,
        lastSuccessfulPullAt: new Date("2026-10-19T12:00:00.000Z"),
        lastPullResult: readResult({ resourceCount: 3 }),
      }),
    );

    expect(cell).toHaveTextContent("Off");
    expect(cell).toHaveTextContent("Last read");
    expect(
      within(cell).queryByTestId("cloud-connection-read-interval"),
    ).not.toBeInTheDocument();
    // Nothing is collected while it is off: no word of metrics or logs.
    expect(
      within(cell).queryByTestId("cloud-connection-collection"),
    ).not.toBeInTheDocument();
    expect(cell).not.toHaveTextContent("Every 10 minutes");
  });

  test("a connection read hourly says so", () => {
    renderTable();

    expect(
      drawCell(
        "Status",
        connection({
          config: { readIntervalInMinutes: "60" },
          lastSuccessfulPullAt: READ_AT,
        }),
      ),
    ).toHaveTextContent("Every hour");
  });

  test("a read that worked but left something out: how many warnings, under when it was read, opening what they say", async () => {
    renderTable();
    const warnings: Array<string> = [
      "Azure Monitor could not read ThrottledRequests of 2 resources: Metric is not available.",
      "sb-orders has 1,000 or more queues, topics or event hubs: a read takes the metrics of 1,000 of them. The collector's azure_monitor receiver can read the rest.",
    ];

    const cell: HTMLElement = drawCell(
      "Status",
      connection({
        name: "Contoso production",
        provider: CloudProvider.Azure,
        lastPulledAt: READ_AT,
        lastSuccessfulPullAt: READ_AT,
        lastPullResult: readResult({ status: "partial", warnings }),
      }),
    );

    // Still working: the read did not fail.
    expect(cell).toHaveTextContent("Working");
    const button: HTMLElement = within(cell).getByTestId(
      "cloud-connection-warnings",
    );
    expect(button.tagName).toBe("BUTTON");
    expect(button).toHaveAttribute("type", "button");
    expect(button).toHaveAttribute("aria-haspopup", "dialog");
    expect(button).toHaveTextContent("2 warnings");
    expect(
      within(cell)
        .getByTestId("cloud-connection-last-read")
        .compareDocumentPosition(button) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    await act(async () => {
      button.click();
    });

    expect(screen.getByTestId("modal-title")).toHaveTextContent("Warnings");
    expect(
      screen.getByText(
        "What the last read of Contoso production could not read, or left for the next one. It read the rest.",
      ),
    ).toBeInTheDocument();
    const items: Array<HTMLElement> = screen.getAllByTestId(
      "cloud-connection-warning",
    );
    expect(
      items.map((item: HTMLElement): string => {
        return item.textContent || "";
      }),
    ).toEqual(warnings);
    // English, from the read: each starts where an English sentence does.
    for (const item of items) {
      expect(item).toHaveAttribute("dir", "auto");
    }
  });

  test("one warning says so; none, or a read that failed, says nothing of warnings", () => {
    renderTable();

    expect(
      within(
        drawCell(
          "Status",
          connection({
            lastPulledAt: READ_AT,
            lastSuccessfulPullAt: READ_AT,
            lastPullResult: readResult({
              warnings: ["Could not read the metrics of 1 resource this time."],
            }),
          }),
        ),
      ).getByTestId("cloud-connection-warnings"),
    ).toHaveTextContent("1 warning");

    expect(
      within(
        drawCell(
          "Status",
          connection({
            lastPulledAt: READ_AT,
            lastSuccessfulPullAt: READ_AT,
            lastPullResult: readResult({}),
          }),
        ),
      ).queryByTestId("cloud-connection-warnings"),
    ).toBeNull();

    // Not working: View error says why its last read failed.
    expect(
      within(
        drawCell(
          "Status",
          connection({
            lastError: "AccessDenied",
            lastPulledAt: READ_AGAIN_AT,
            lastSuccessfulPullAt: READ_AT,
            lastPullResult: readResult({
              status: "failed",
              warnings: ["Could not read the metrics of 1 resource this time."],
            }),
          }),
        ),
      ).queryByTestId("cloud-connection-warnings"),
    ).toBeNull();
  });
});

describe("its actions", () => {
  test("the row's button: View error while it fails, else Read now - which keeps its place while it reads", () => {
    renderTable();

    const actions: Array<ActionButtonSchema<CloudConnection>> = tableProps()[
      "actionButtons"
    ] as Array<ActionButtonSchema<CloudConnection>>;
    const button: (item: CloudConnection) => string | undefined = (
      item: CloudConnection,
    ): string | undefined => {
      return splitActionButtons<CloudConnection>({
        actionButtons: actions,
        item,
      }).primary?.button.title;
    };

    expect(
      button(
        connection({
          lastError: "AccessDenied",
          lastPulledAt: READ_AT,
        }),
      ),
    ).toBe("View error");
    expect(
      button(
        connection({ lastPulledAt: READ_AT, lastSuccessfulPullAt: READ_AT }),
      ),
    ).toBe("Read now");
    expect(button(connection({ isEnabled: false }))).toBe("Turn on");
  });

  test("Read now stays the row's button, locked, while a read it started runs", async () => {
    renderTable();
    const item: CloudConnection = connection({
      lastPulledAt: READ_AT,
      lastSuccessfulPullAt: READ_AT,
    });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    const split: SplitActionButtonsResult<CloudConnection> =
      splitActionButtons<CloudConnection>({
        actionButtons: tableProps()["actionButtons"] as Array<
          ActionButtonSchema<CloudConnection>
        >,
        item,
      });

    expect(split.primary?.button.title).toBe("Read now");
    expect(getActionButtonLock(split.primary!.button, item)).toEqual({
      isDisabled: true,
      tooltip: "Reading now…",
    });
  });

  test("each shown when it makes sense", () => {
    renderTable();

    const on: CloudConnection = connection();
    const off: CloudConnection = connection({ isEnabled: false });
    const failing: CloudConnection = connection({
      lastError: "AccessDenied",
      lastPulledAt: new Date("2026-10-21T10:00:00Z"),
    });

    expect(action("View error").isVisible!(on)).toBe(false);
    expect(action("View error").isVisible!(failing)).toBe(true);
    expect(action("Read now").isVisible!(on)).toBe(true);
    expect(action("Read now").isVisible!(off)).toBe(false);
    expect(action("Turn on").isVisible!(off)).toBe(true);
    expect(action("Turn on").isVisible!(on)).toBe(false);
    expect(action("Turn off").isVisible!(on)).toBe(true);
    expect(action("Turn off").isVisible!(off)).toBe(false);
  });

  test("without the right to change connections, every change is greyed and says why", () => {
    renderTable({ isAllowed: false, disabledReason: "Read only." });

    for (const title of [
      "Read now",
      "Turn on",
      "Test",
      "Stream metrics and logs",
      "Stop streaming",
      "Turn off",
      "Edit",
    ]) {
      expect(action(title).disabled).toBe(true);
      expect(action(title).tooltip).toBe("Read only.");
    }
  });

  test("Read now queues a read, and the row says it is reading - nothing to refresh by hand", async () => {
    renderTable();
    const done: MockFunction = getJestMockFunction();
    const item: CloudConnection = connection({
      lastPulledAt: READ_AT,
      lastSuccessfulPullAt: READ_AT,
    });

    await act(async () => {
      await action("Read now").onClick(item, done);
    });

    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(postSpy.mock.calls[0]![0].url.toString()).toMatch(
      new RegExp(`/cloud-connection/${CONNECTION_ID}/read-now$`),
    );
    expect(done).toHaveBeenCalledTimes(1);
    // No notice to read: the row says it.
    expect(
      screen.queryByTestId("cloud-connections-notice"),
    ).not.toBeInTheDocument();

    const cell: HTMLElement = drawCell("Status", item);

    expect(
      within(cell).getByTestId("cloud-connection-reading"),
    ).toHaveTextContent("Reading now…");
    expect(
      within(cell).queryByTestId("cloud-connection-last-read"),
    ).not.toBeInTheDocument();
    // Not twice: Read now stays where it is, locked, on that row only.
    expect(action("Read now").isVisible!(item)).toBe(true);
    expect(action("Read now").getDisabledReason!(item)).toBe("Reading now…");
    expect(
      action("Read now").getDisabledReason!(
        connection({ _id: "20000000-0000-4000-8000-000000000009" }),
      ),
    ).toBeUndefined();
  });

  test("the list loads again by itself once the read ends, asked of the one connection", async () => {
    jest.useFakeTimers();
    renderTable();
    const item: CloudConnection = connection({
      lastPulledAt: READ_AT,
      lastSuccessfulPullAt: READ_AT,
    });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    const toggleBefore: unknown = tableProps()["refreshToggle"];

    // Not read again yet: still reading, the list left as it is.
    await tick(READ_NOW_POLL_MS);

    expect(getItemSpy).toHaveBeenCalledTimes(1);
    expect(getItemSpy.mock.calls[0]![0]).toMatchObject({
      modelType: CloudConnection,
      select: { lastPulledAt: true },
    });
    expect(getItemSpy.mock.calls[0]![0].id.toString()).toBe(CONNECTION_ID);
    expect(tableProps()["refreshToggle"]).toBe(toggleBefore);
    expect(action("Read now").getDisabledReason!(item)).toBe("Reading now…");

    // The read ends: its last read time moves.
    getItemSpy.mockImplementation(async (): Promise<CloudConnection> => {
      return connection({ lastPulledAt: READ_AGAIN_AT });
    });

    await tick(READ_NOW_POLL_MS);

    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);
    expect(action("Read now").getDisabledReason!(item)).toBeUndefined();
    expect(
      within(drawCell("Status", item)).queryByTestId(
        "cloud-connection-reading",
      ),
    ).not.toBeInTheDocument();

    // Nothing more to ask.
    const asked: number = getItemSpy.mock.calls.length;
    await tick(READ_NOW_POLL_MS * 3);
    expect(getItemSpy.mock.calls.length).toBe(asked);
  });

  test("a read that never ends is given up on after a read's longest time", async () => {
    jest.useFakeTimers();
    renderTable();
    const item: CloudConnection = connection({ lastPulledAt: READ_AT });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    const toggleBefore: unknown = tableProps()["refreshToggle"];

    await tick(READ_NOW_GIVE_UP_MS - READ_NOW_POLL_MS);
    expect(action("Read now").getDisabledReason!(item)).toBe("Reading now…");

    // A look at a time, each answered before the next is due (#12692).
    await tick(READ_NOW_POLL_MS);
    await tick(READ_NOW_POLL_MS);

    expect(action("Read now").getDisabledReason!(item)).toBeUndefined();
    // The list loads again: whatever it now holds is what is shown.
    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);
  });

  /*
   * #12692: the watch looks every five seconds only while the tab is
   * shown - none while it is hidden, one on coming back - and never starts
   * a look on top of one still running. A read is given up on by the
   * clock, so one that ran out while the tab was hidden is let go on the
   * look on coming back.
   */
  test("hidden for five minutes the watch asks nothing; shown again, once at once, and again five seconds later", async () => {
    jest.useFakeTimers();
    renderTable();
    const item: CloudConnection = connection({
      lastPulledAt: READ_AT,
      lastSuccessfulPullAt: READ_AT,
    });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    await setTabVisibility("hidden");
    await advance(5 * 60 * 1000);

    expect(getItemSpy).not.toHaveBeenCalled();
    expect(action("Read now").getDisabledReason!(item)).toBe("Reading now…");

    await setTabVisibility("visible");
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    await advance(READ_NOW_POLL_MS - 1);
    expect(getItemSpy).toHaveBeenCalledTimes(1);
    await advance(1);
    expect(getItemSpy).toHaveBeenCalledTimes(2);
  });

  test("a read that ran out while the tab was hidden is let go on coming back, without asking: the list loads again", async () => {
    jest.useFakeTimers();
    renderTable();
    const item: CloudConnection = connection({ lastPulledAt: READ_AT });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    const toggleBefore: unknown = tableProps()["refreshToggle"];

    await setTabVisibility("hidden");
    await advance(READ_NOW_GIVE_UP_MS + 3 * 60 * 1000);

    expect(getItemSpy).not.toHaveBeenCalled();
    expect(tableProps()["refreshToggle"]).toBe(toggleBefore);

    await setTabVisibility("visible");

    expect(getItemSpy).not.toHaveBeenCalled();
    expect(action("Read now").getDisabledReason!(item)).toBeUndefined();
    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);

    // Nothing more to watch.
    await advance(READ_NOW_POLL_MS * 3);
    expect(getItemSpy).not.toHaveBeenCalled();
  });

  test("a look that outlasts five seconds is left to land: no look starts on top of it", async () => {
    jest.useFakeTimers();
    const answers: Array<() => void> = [];
    getItemSpy.mockImplementation((): Promise<CloudConnection> => {
      return new Promise<CloudConnection>(
        (resolve: (value: CloudConnection) => void) => {
          answers.push(() => {
            resolve(connection({ lastPulledAt: READ_AT }));
          });
        },
      );
    });
    renderTable();
    const item: CloudConnection = connection({ lastPulledAt: READ_AT });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    await advance(READ_NOW_POLL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    // Half a minute goes by while it runs: not a look among them.
    await advance(6 * READ_NOW_POLL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      for (const answer of answers.splice(0)) {
        answer();
      }
    });
    await settle();

    // Not ended yet: the next look comes on the next tick, not the six it skipped.
    await advance(READ_NOW_POLL_MS);
    expect(getItemSpy).toHaveBeenCalledTimes(2);
    expect(action("Read now").getDisabledReason!(item)).toBe("Reading now…");
  });

  test("a connection waiting for its first read is watched quietly, once: its row shows the read when it ends", async () => {
    jest.useFakeTimers();
    // Not read yet.
    getItemSpy.mockImplementation(async (): Promise<CloudConnection> => {
      return connection();
    });
    renderTable();
    const waiting: CloudConnection = connection();
    const loaded: (data: Array<CloudConnection>, count: number) => void =
      tableProps()["onFetchSuccess"] as (
        data: Array<CloudConnection>,
        count: number,
      ) => void;

    await act(async () => {
      loaded([waiting], 1);
    });

    const toggleBefore: unknown = tableProps()["refreshToggle"];

    // Quiet: the row says no more than it is waiting, and Read now is free.
    expect(
      within(drawCell("Status", waiting)).queryByTestId(
        "cloud-connection-reading",
      ),
    ).not.toBeInTheDocument();
    expect(action("Read now").getDisabledReason!(waiting)).toBeUndefined();

    await tick(READ_NOW_POLL_MS);

    expect(getItemSpy).toHaveBeenCalledTimes(1);
    expect(tableProps()["refreshToggle"]).toBe(toggleBefore);

    // The first read ends: the list loads again by itself.
    getItemSpy.mockImplementation(async (): Promise<CloudConnection> => {
      return connection({ lastPulledAt: READ_AT });
    });

    await tick(READ_NOW_POLL_MS);

    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);

    // Once is enough: a later load does not watch it again.
    const asked: number = getItemSpy.mock.calls.length;

    await act(async () => {
      (
        tableProps()["onFetchSuccess"] as (
          data: Array<CloudConnection>,
          count: number,
        ) => void
      )([waiting], 1);
    });
    await tick(READ_NOW_POLL_MS * 2);

    expect(getItemSpy.mock.calls.length).toBe(asked);
  });

  test("a connection that works, failed or is turned off is not watched", async () => {
    jest.useFakeTimers();
    renderTable();

    await act(async () => {
      (
        tableProps()["onFetchSuccess"] as (
          data: Array<CloudConnection>,
          count: number,
        ) => void
      )(
        [
          connection({
            _id: "20000000-0000-4000-8000-000000000011",
            lastPulledAt: READ_AT,
            lastSuccessfulPullAt: READ_AT,
          }),
          connection({
            _id: "20000000-0000-4000-8000-000000000012",
            lastPulledAt: READ_AT,
            lastError: "AccessDenied",
          }),
          connection({
            _id: "20000000-0000-4000-8000-000000000013",
            isEnabled: false,
          }),
        ],
        3,
      );
    });
    await tick(READ_NOW_POLL_MS * 2);

    expect(getItemSpy).not.toHaveBeenCalled();
  });

  test("a connection deleted while it reads ends the watch", async () => {
    jest.useFakeTimers();
    getItemSpy.mockResolvedValue(null);
    renderTable();
    const item: CloudConnection = connection({ lastPulledAt: READ_AT });

    await act(async () => {
      await action("Read now").onClick(item, getJestMockFunction());
    });

    await tick(READ_NOW_POLL_MS);

    expect(action("Read now").getDisabledReason!(item)).toBeUndefined();
  });

  test("Read now that is refused says why", async () => {
    postSpy.mockRejectedValue(new Error("This connection is turned off."));
    renderTable();

    await act(async () => {
      await action("Read now").onClick(connection(), getJestMockFunction());
    });

    expect(screen.getByTestId("cloud-connections-notice")).toHaveTextContent(
      "This connection is turned off.",
    );
  });

  test("Turn off and Turn on write only whether it is on", async () => {
    renderTable();

    await act(async () => {
      await action("Turn off").onClick(connection(), getJestMockFunction());
    });

    expect(updateSpy.mock.calls[0]![0]).toMatchObject({
      modelType: CloudConnection,
      data: { isEnabled: false },
    });
    expect(updateSpy.mock.calls[0]![0].id.toString()).toBe(CONNECTION_ID);

    await act(async () => {
      await action("Turn on").onClick(
        connection({ isEnabled: false }),
        getJestMockFunction(),
      );
    });

    expect(updateSpy.mock.calls[1]![0].data).toEqual({ isEnabled: true });
  });

  test("Test opens a test of the saved connection, run at once", async () => {
    postSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          provider: "aws",
          status: "pass",
          message: "Signed in.",
          resourceCount: 1,
          resourceTypes: [{ type: "AWS::EC2::Instance", count: 1 }],
          durationMs: 5,
        },
        {},
      ),
    );
    renderTable();

    await act(async () => {
      await action("Test").onClick(connection(), getJestMockFunction());
    });

    expect(screen.getByText("Test Production AWS")).toBeInTheDocument();

    await waitFor(() => {
      expect(
        screen.getByTestId("cloud-connection-test-pass"),
      ).toBeInTheDocument();
    });
    expect(postSpy.mock.calls[0]![0].data).toEqual({
      connectionId: CONNECTION_ID,
    });
    // Test again beside Close, in the dialog's footer.
    expect(
      within(screen.getByTestId("modal-footer")).getByTestId(
        "cloud-connection-test-button",
      ),
    ).toHaveTextContent("Test again");
  });

  test("View error says what went wrong in a test's words, the stored error under them", async () => {
    renderTable();

    await act(async () => {
      await action("View error").onClick(
        connection({
          lastError:
            "AccessDenied: User is not authorized to perform sts:AssumeRole",
          lastPulledAt: new Date("2026-10-21T10:00:00Z"),
          lastPullResult: readResult({
            status: "failed",
            failureKind: CloudConnectionFailureKind.Permission,
          }),
        }),
        getJestMockFunction(),
      );
    });

    expect(
      screen.getByTestId("cloud-connection-error-words"),
    ).toHaveTextContent(
      "Signed in, but this access cannot read what OneUptime needs.",
    );
    /*
     * The cloud's own answer is folded under Details (#7268): the test's
     * words say what it means, and the answer is a press away, as written.
     */
    expect(
      screen.getByTestId("cloud-connection-error-details-toggle"),
    ).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByTestId("cloud-connection-error-details-words"),
    ).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByTestId("cloud-connection-error-details-toggle"),
    );

    expect(
      screen.getByTestId("cloud-connection-error-details-words"),
    ).toHaveTextContent(
      "AccessDenied: User is not authorized to perform sts:AssumeRole",
    );
  });

  test("View error of a failure of no known kind shows the cloud's own answer open, as it is all there is to read", async () => {
    renderTable();

    await act(async () => {
      await action("View error").onClick(
        connection({
          // No read summary: a failure of no kind OneUptime words.
          lastError: "Something the cloud said that OneUptime has no words for",
          lastPulledAt: new Date("2026-10-21T10:00:00Z"),
        }),
        getJestMockFunction(),
      );
    });

    expect(
      screen.queryByTestId("cloud-connection-error-words"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("cloud-connection-error-details-toggle"),
    ).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByTestId("cloud-connection-error-details-words").textContent,
    ).toBe("Something the cloud said that OneUptime has no words for");
  });

  /*
   * An AWS role that lets OneUptime in without the project's external id
   * (#10405) is said with words of its own (#10425), not as a setting the
   * form names, and the stored refusal under them names the condition to
   * add.
   */
  test("View error says an AWS role without the project's external ID in words of its own, the condition under them", async () => {
    const condition: string = getAwsExternalIdConditionText(
      getAwsExternalIdForProject(PROJECT_ID),
    );
    const refusal: string = getRefusalText(
      AWS_ROLE_WITHOUT_EXTERNAL_ID_REFUSAL,
      { condition },
    );

    renderTable();

    await act(async () => {
      await action("View error").onClick(
        connection({
          lastError: refusal,
          lastPulledAt: new Date("2026-10-21T10:00:00Z"),
          lastPullResult: readResult({
            status: "failed",
            failureKind: CloudConnectionFailureKind.Settings,
          }),
        }),
        getJestMockFunction(),
      );
    });

    const words: HTMLElement = screen.getByTestId(
      "cloud-connection-error-words",
    );

    expect(words).toHaveTextContent(
      AWS_ROLE_WITHOUT_EXTERNAL_ID_WORDS.headline,
    );
    expect(words).toHaveTextContent(AWS_ROLE_WITHOUT_EXTERNAL_ID_WORDS.advice);
    expect(words).not.toHaveTextContent("A setting is not right.");

    fireEvent.click(
      screen.getByTestId("cloud-connection-error-details-toggle"),
    );

    expect(
      screen.getByTestId("cloud-connection-error-details-words"),
    ).toHaveTextContent(condition);
    expect(
      screen.getByTestId("cloud-connection-error-details-words").textContent,
    ).toBe(refusal);
  });

  test("Edit hands the connection to the page's form", async () => {
    const onEdit: MockFunction = getJestMockFunction();
    renderTable({ isAllowed: true }, onEdit);
    const item: CloudConnection = connection();

    await act(async () => {
      await action("Edit").onClick(item, getJestMockFunction());
    });

    expect(onEdit).toHaveBeenCalledWith(item);
  });
});

describe("streaming an AWS connection's metrics and logs", () => {
  const STREAM_KEY_MADE_AT: Date = new Date("2026-11-01T09:00:00.000Z");

  function minutesAgo(minutes: number): string {
    return new Date(Date.now() - minutes * 60 * 1000).toISOString();
  }

  test("AWS and Azure stream metrics and logs, Google Cloud its logs; Stop streaming only once it streams", () => {
    renderTable();

    const aws: CloudConnection = connection();
    const streaming: CloudConnection = connection({
      streamKeyCreatedAt: STREAM_KEY_MADE_AT,
    });
    const azure: CloudConnection = connection({
      provider: CloudProvider.Azure,
    });
    const gcp: CloudConnection = connection({ provider: CloudProvider.GCP });

    expect(action("Stream metrics and logs").isVisible!(aws)).toBe(true);
    expect(action("Stream metrics and logs").isVisible!(streaming)).toBe(true);
    expect(action("Stream metrics and logs").isVisible!(azure)).toBe(true);
    // Cloud Monitoring has no export that pushes metrics.
    expect(action("Stream metrics and logs").isVisible!(gcp)).toBe(false);
    expect(action("Stream logs").isVisible!(gcp)).toBe(true);
    expect(action("Stream logs").isVisible!(aws)).toBe(false);
    expect(action("Stream logs").isVisible!(azure)).toBe(false);
    expect(action("Stop streaming").isVisible!(aws)).toBe(false);
    expect(action("Stop streaming").isVisible!(azure)).toBe(false);
    expect(action("Stop streaming").isVisible!(gcp)).toBe(false);
    expect(action("Stop streaming").isVisible!(streaming)).toBe(true);

    for (const provider of [CloudProvider.Azure, CloudProvider.GCP]) {
      expect(
        action("Stop streaming").isVisible!(
          connection({ provider, streamKeyCreatedAt: STREAM_KEY_MADE_AT }),
        ),
      ).toBe(true);
    }
    // Neither is the row's button: Read now stays it.
    expect(
      splitActionButtons<CloudConnection>({
        actionButtons: tableProps()["actionButtons"] as Array<
          ActionButtonSchema<CloudConnection>
        >,
        item: streaming,
      }).primary?.button.title,
    ).toBe("Read now");
  });

  /*
   * A stack made before OneUptime streamed every key metric streams only
   * the first ones, and the connection reads the rest from CloudWatch
   * until the command is run again: while it streams, its row says Update
   * the stream, which opens the streaming dialog.
   */
  test("a stream of an older template's stacks says Update the stream, which opens the dialog", async () => {
    renderTable();

    const older: CloudConnection = connection({
      streamKeyCreatedAt: STREAM_KEY_MADE_AT,
      streamSummary: {
        lastDeliveryAt: minutesAgo(1),
        metricSources: [
          {
            accountId: "123456789012",
            region: "us-east-1",
            namespaces: ["AWS/EC2"],
            lastAt: minutesAgo(1),
          },
        ],
        logSources: [],
      },
    });
    const cell: HTMLElement = drawCell("Status", older);
    const update: HTMLElement = within(cell).getByTestId(
      "cloud-connection-stream-update",
    );

    expect(update).toHaveTextContent("Update the stream");
    expect(update).toHaveAttribute(
      "title",
      "The stacks in us-east-1 were made before OneUptime streamed every key metric, so it reads the newer ones from CloudWatch, which bills each read. Update them to stream those every minute too.",
    );

    await act(async () => {
      update.click();
    });

    expect(screen.getByTestId("cloud-stream")).toBeInTheDocument();
  });

  test("a stream of the current template's stacks, or one gone quiet, says nothing of updating", () => {
    renderTable();

    const source: (fields: JSONObject) => CloudConnection = (
      fields: JSONObject,
    ): CloudConnection => {
      return connection({
        streamKeyCreatedAt: STREAM_KEY_MADE_AT,
        streamSummary: {
          lastDeliveryAt: (fields["lastAt"] as string) || minutesAgo(1),
          metricSources: [
            {
              accountId: "123456789012",
              region: "us-east-1",
              namespaces: ["AWS/EC2"],
              lastAt: minutesAgo(1),
              ...fields,
            },
          ],
          logSources: [],
        },
      });
    };

    for (const item of [
      source({
        templateVersion: AWS_STREAM_TEMPLATE_VERSION,
        everyMetric: false,
      }),
      source({ templateVersion: 1, everyMetric: true }),
      source({ lastAt: minutesAgo(30) }),
    ]) {
      cleanup();
      renderTable();

      expect(
        within(drawCell("Status", item)).queryByTestId(
          "cloud-connection-stream-update",
        ),
      ).not.toBeInTheDocument();
    }
  });

  test("Stream metrics and logs opens the dialog on the connection, and closing it reads the list again", async () => {
    renderTable();

    const toggleBefore: unknown = tableProps()["refreshToggle"];
    const done: MockFunction = getJestMockFunction();

    await act(async () => {
      await action("Stream metrics and logs").onClick(connection(), done);
    });

    expect(done).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("cloud-stream")).toBeInTheDocument();
    expect(screen.getByRole("dialog")).toHaveTextContent(
      "Stream metrics and logs",
    );

    await act(async () => {
      within(screen.getByTestId("modal-footer"))
        .getByRole("button", { name: "Close" })
        .click();
    });

    expect(screen.queryByTestId("cloud-stream")).not.toBeInTheDocument();
    // What the dialog saw arrive is in the row too.
    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);
  });

  test("Set up logs, beside logs not collected, opens the dialog on logs; closing it reads the list again (#12549)", async () => {
    renderTable();

    const toggleBefore: unknown = tableProps()["refreshToggle"];
    const cell: HTMLElement = drawCell("Status", connection());

    await act(async () => {
      fireEvent.click(within(cell).getByTestId("cloud-connection-set-up-logs"));
    });

    expect(screen.getByTestId("cloud-stream")).toBeInTheDocument();
    expect(screen.getByTestId("setup-guide-option-logs")).toHaveAttribute(
      "aria-checked",
      "true",
    );

    await act(async () => {
      within(screen.getByTestId("modal-footer"))
        .getByRole("button", { name: "Close" })
        .click();
    });

    expect(screen.queryByTestId("cloud-stream")).not.toBeInTheDocument();
    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);
  });

  test("the row's Stream metrics and logs opens it where a stream that streams nothing starts: on metrics", async () => {
    renderTable();

    await act(async () => {
      await action("Stream metrics and logs").onClick(
        connection(),
        getJestMockFunction(),
      );
    });

    expect(screen.getByTestId("setup-guide-option-metrics")).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  test("without the right to change connections, Set up logs is locked and says why", async () => {
    renderTable({ isAllowed: false, disabledReason: "Read only." });

    const cell: HTMLElement = drawCell("Status", connection());
    const setUp: HTMLElement = within(cell).getByTestId(
      "cloud-connection-set-up-logs",
    );

    expect(setUp).toBeDisabled();
    expect(
      within(cell).getByTestId("cloud-connection-set-up-logs-disabled-wrapper"),
    ).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(setUp);
    });

    expect(screen.queryByTestId("cloud-stream")).not.toBeInTheDocument();
  });

  test("Stop streaming asks first, says what stays, and hands over the command that deletes the stacks", () => {
    renderTable();

    const confirmation: ReturnType<
      NonNullable<CapturedAction["getConfirmation"]>
    > = action("Stop streaming").getConfirmation!(
      connection({
        streamKeyCreatedAt: STREAM_KEY_MADE_AT,
        lastPullResult: readResult({
          resourceCount: 3,
          regions: [
            { region: "us-east-1", count: 2 },
            { region: "eu-west-1", count: 1 },
          ],
        }),
      }),
    )!;

    expect(confirmation.title).toBe("Stop streaming");
    expect(confirmation.submitButtonText).toBe("Stop streaming");
    expect(confirmation.submitButtonType).toBe(ButtonStyleType.DANGER);
    expect(confirmation.description).toBe(
      "Every stream key of Production AWS stops working at once, and the connection reads all its metrics on its schedule again. What was delivered stays.",
    );

    const { container } = render(confirmation.details!);

    expect(container).toHaveTextContent(
      "The streams stay in AWS, and AWS bills them, until their stacks are deleted. To delete them, run this in AWS CloudShell:",
    );

    const code: string = container.querySelector("pre code")?.textContent || "";

    expect(code).toContain("aws cloudformation delete-stack");
    expect(code).toContain("OneUptimeStream-20000000");
    expect(code).toContain("us-east-1");
    expect(code).toContain("eu-west-1");
  });

  test("Stop streaming's command deletes the stack of every Region a stream delivered from, one the read found nothing in too", () => {
    renderTable();

    const at: string = new Date().toISOString();
    const confirmation: ReturnType<
      NonNullable<CapturedAction["getConfirmation"]>
    > = action("Stop streaming").getConfirmation!(
      connection({
        streamKeyCreatedAt: STREAM_KEY_MADE_AT,
        streamSummary: {
          lastDeliveryAt: at,
          metricSources: [
            {
              accountId: "123456789012",
              region: "ap-southeast-2",
              namespaces: ["AWS/EC2"],
              lastAt: at,
            },
          ],
          logSources: [],
        },
        lastPullResult: readResult({
          resourceCount: 2,
          regions: [{ region: "us-east-1", count: 2 }],
        }),
      }),
    )!;

    const { container } = render(confirmation.details!);
    const code: string = container.querySelector("pre code")?.textContent || "";

    expect(code).toContain("for REGION in ap-southeast-2 us-east-1; do");
  });

  test("an organization's connection: Stop streaming's command is for its management account, and deletes the StackSet's stacks too", () => {
    renderTable();

    const confirmation: ReturnType<
      NonNullable<CapturedAction["getConfirmation"]>
    > = action("Stop streaming").getConfirmation!(
      connection({
        streamKeyCreatedAt: STREAM_KEY_MADE_AT,
        config: {
          authMethod: "aws-role",
          roleArn: "arn:aws:iam::111111111111:role/OneUptimeRead",
          readScope: "organization",
        },
        lastPullResult: readResult({
          resourceCount: 2,
          regions: [{ region: "us-east-1", count: 2 }],
        }),
      }),
    )!;

    const { container } = render(confirmation.details!);
    const code: string = container.querySelector("pre code")?.textContent || "";

    /*
     * One paragraph that ends at the command: where to run it, and that
     * the member accounts' stacks go too - not one account's sentence
     * ending in a colon, then another before the command.
     */
    const paragraphs: Array<HTMLParagraphElement> = Array.from(
      container.querySelectorAll("p"),
    );

    expect(paragraphs).toHaveLength(1);
    expect(paragraphs[0]).toHaveAttribute(
      "data-testid",
      "cloud-connection-stop-streaming-organization",
    );
    expect(paragraphs[0]).toHaveTextContent(
      "The streams stay in AWS, and AWS bills them, until their stacks are deleted. To delete them, the member accounts' too, run this in AWS CloudShell in the management account 111111111111:",
    );
    // The management account's own stacks, then the StackSet's when there is one.
    expect(code).toContain("for REGION in us-east-1; do");
    expect(code).toContain(
      "aws cloudformation describe-stack-set --stack-set-name OneUptimeStream-20000000",
    );
    expect(code).toContain("aws cloudformation delete-stack-set");
  });

  test("a connection that reads one account: no word of an organization", () => {
    renderTable();

    const confirmation: ReturnType<
      NonNullable<CapturedAction["getConfirmation"]>
    > = action("Stop streaming").getConfirmation!(
      connection({
        streamKeyCreatedAt: STREAM_KEY_MADE_AT,
        config: {
          authMethod: "aws-role",
          roleArn: "arn:aws:iam::111111111111:role/OneUptimeRead",
          readScope: "account",
        },
      }),
    )!;

    const { container } = render(confirmation.details!);

    expect(
      container.querySelector(
        "[data-testid='cloud-connection-stop-streaming-organization']",
      ),
    ).toBeNull();
    expect(container.querySelectorAll("p")).toHaveLength(1);
    expect(container.querySelector("p")).toHaveTextContent(
      "The streams stay in AWS, and AWS bills them, until their stacks are deleted. To delete them, run this in AWS CloudShell:",
    );
    expect(
      container.querySelector("pre code")?.textContent || "",
    ).not.toContain("stack-set");
  });

  test("Stop streaming stops every key of the connection, and the list reads again", async () => {
    renderTable();

    const toggleBefore: unknown = tableProps()["refreshToggle"];
    const done: MockFunction = getJestMockFunction();
    const onError: MockFunction = getJestMockFunction();

    await act(async () => {
      await action("Stop streaming").onClick(
        connection({ streamKeyCreatedAt: STREAM_KEY_MADE_AT }),
        done,
        onError,
      );
    });

    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(postSpy.mock.calls[0]![0].url.toString()).toMatch(
      new RegExp(`/cloud-connection/${CONNECTION_ID}/stop-streaming$`),
    );
    expect(done).toHaveBeenCalledTimes(1);
    expect(onError).not.toHaveBeenCalled();
    expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);
  });

  test("Stop streaming that is refused says why in its own dialog", async () => {
    postSpy.mockRejectedValue(
      new Error(
        "Project Owners, Project Admins and Cloud Admins can connect, test and read cloud accounts.",
      ),
    );
    renderTable();

    const done: MockFunction = getJestMockFunction();
    const onError: MockFunction = getJestMockFunction();

    await act(async () => {
      await action("Stop streaming").onClick(
        connection({ streamKeyCreatedAt: STREAM_KEY_MADE_AT }),
        done,
        onError,
      );
    });

    expect(done).toHaveBeenCalledTimes(1);
    expect(onError).toHaveBeenCalledTimes(1);
    expect((onError.mock.calls[0]![0] as Error).message).toBe(
      "Project Owners, Project Admins and Cloud Admins can connect, test and read cloud accounts.",
    );
  });

  test("an Azure connection says when its stream is behind and that events were lost", () => {
    renderTable();

    const azure: (streamSummary: JSONObject) => CloudConnection = (
      streamSummary: JSONObject,
    ): CloudConnection => {
      return connection({
        lastPulledAt: READ_AT,
        lastSuccessfulPullAt: READ_AT,
        provider: CloudProvider.Azure,
        streamKeyCreatedAt: STREAM_KEY_MADE_AT,
        streamSummary: { lastDeliveryAt: minutesAgo(1), ...streamSummary },
      });
    };

    const behind: HTMLElement = drawCell(
      "Status",
      azure({
        behind: [{ region: "eastus", since: minutesAgo(90) }],
        lost: [{ region: "westus", events: 3, lastAt: minutesAgo(90) }],
      }),
    );
    const line: HTMLElement = within(behind).getByTestId(
      "cloud-connection-stream",
    );

    expect(line).toHaveAttribute("data-state", "behind");
    expect(line).toHaveTextContent("Stream behind");
    expect(line).toHaveAttribute(
      "title",
      expect.stringContaining("Behind in eastus"),
    );
    expect(
      within(behind).getByTestId("cloud-connection-stream-lost"),
    ).toHaveTextContent("Events lost");

    cleanup();
    renderTable();

    const fine: HTMLElement = drawCell("Status", azure({}));

    expect(
      within(fine).getByTestId("cloud-connection-stream"),
    ).toHaveTextContent("Streaming");
    expect(
      within(fine).queryByTestId("cloud-connection-stream-lost"),
    ).not.toBeInTheDocument();
  });

  test("its status says how streaming is doing - and nothing of it before a key", () => {
    renderTable();

    const read: Partial<CloudConnection> = {
      lastPulledAt: READ_AT,
      lastSuccessfulPullAt: READ_AT,
    };

    expect(
      within(drawCell("Status", connection(read))).queryByTestId(
        "cloud-connection-stream",
      ),
    ).not.toBeInTheDocument();
    // A cloud no stream is written for: never a stream line, whatever is stored.
    expect(
      within(
        drawCell(
          "Status",
          connection({
            ...read,
            // Not a cloud OneUptime knows, as a row could still hold it.
            provider: "oracle" as unknown as CloudProvider,
            streamKeyCreatedAt: STREAM_KEY_MADE_AT,
          }),
        ),
      ).queryByTestId("cloud-connection-stream"),
    ).not.toBeInTheDocument();

    const cases: Array<[string, JSONObject | undefined, string, string]> = [
      ["waiting", undefined, "waiting", "Stream waiting"],
      [
        "receiving",
        { lastDeliveryAt: minutesAgo(1) },
        "receiving",
        "Streaming",
      ],
      ["quiet", { lastDeliveryAt: minutesAgo(30) }, "quiet", "Stream quiet"],
      [
        "refused",
        {
          lastDeliveryAt: minutesAgo(30),
          lastRefusal: {
            reason: CloudStreamRefusalReason.WrongKey,
            at: minutesAgo(1),
          },
        },
        "refused",
        "Stream refused",
      ],
    ];

    for (const [name, summary, state, label] of cases) {
      const line: HTMLElement = within(
        drawCell(
          "Status",
          connection({
            ...read,
            streamKeyCreatedAt: STREAM_KEY_MADE_AT,
            ...(summary ? { streamSummary: summary } : {}),
          }),
        ),
      ).getByTestId("cloud-connection-stream");

      expect({ name, state: line.getAttribute("data-state") }).toEqual({
        name,
        state,
      });
      expect(line).toHaveTextContent(label);
    }

    // Why, on hover.
    const refused: HTMLElement = within(
      drawCell(
        "Status",
        connection({
          ...read,
          streamKeyCreatedAt: STREAM_KEY_MADE_AT,
          streamSummary: {
            lastRefusal: {
              reason: CloudStreamRefusalReason.TurnedOff,
              at: minutesAgo(1),
            },
          },
        }),
      ),
    ).getByTestId("cloud-connection-stream");

    expect(refused.getAttribute("title")).toContain(
      "This connection is turned off.",
    );
  });
});

describe("streaming an Azure subscription and a Google Cloud project", () => {
  const STARTED_AT: Date = new Date("2026-11-01T09:00:00.000Z");
  const SUB_A: string = "11111111-aaaa-4aaa-8aaa-111111111111";
  const SUB_B: string = "22222222-bbbb-4bbb-8bbb-222222222222";

  function azure(fields: Partial<CloudConnection> = {}): CloudConnection {
    return connection({
      name: "Contoso production",
      provider: CloudProvider.Azure,
      config: {
        authMethod: "azure-client-secret",
        clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
        readIntervalInMinutes: "5",
      },
      lastPullResult: readResult({ accounts: [SUB_A] }),
      ...fields,
    });
  }

  function gcp(fields: Partial<CloudConnection> = {}): CloudConnection {
    return connection({
      name: "Google Cloud acme-prod",
      provider: CloudProvider.GCP,
      config: {
        authMethod: "gcp-service-account-key",
        keyProjectId: "acme-prod",
        readIntervalInMinutes: "5",
      },
      lastPullResult: readResult({ accounts: ["acme-prod", "acme-data"] }),
      ...fields,
    });
  }

  function minutesAgo(minutes: number): string {
    return new Date(Date.now() - minutes * 60 * 1000).toISOString();
  }

  function stopDetails(item: CloudConnection): {
    description: string;
    text: string;
    code: string;
  } {
    const confirmation: ReturnType<
      NonNullable<CapturedAction["getConfirmation"]>
    > = action("Stop streaming").getConfirmation!(item)!;

    expect(confirmation.title).toBe("Stop streaming");
    expect(confirmation.submitButtonType).toBe(ButtonStyleType.DANGER);

    const { container } = render(confirmation.details!);

    return {
      description: confirmation.description as string,
      text: container.textContent || "",
      code: container.querySelector("pre code")?.textContent || "",
    };
  }

  test("Stream metrics and logs opens Azure's dialog, Stream logs Google Cloud's", async () => {
    renderTable();

    await act(async () => {
      await action("Stream metrics and logs").onClick(
        azure(),
        getJestMockFunction(),
      );
    });

    expect(screen.getByTestId("cloud-stream")).toHaveAttribute(
      "data-provider",
      "azure",
    );
    expect(screen.getByRole("dialog")).toHaveTextContent("Turn on reading");

    cleanup();
    mockCapturedTableProps.length = 0;
    renderTable();

    await act(async () => {
      await action("Stream logs").onClick(gcp(), getJestMockFunction());
    });

    expect(screen.getByTestId("cloud-stream")).toHaveAttribute(
      "data-provider",
      "gcp",
    );
    expect(screen.getByRole("dialog")).toHaveTextContent("Stream logs");
  });

  test("Set up logs opens Azure's dialog on logs, and Google Cloud's (#12549)", async () => {
    renderTable();

    const azureCell: HTMLElement = drawCell("Status", azure());

    await act(async () => {
      fireEvent.click(
        within(azureCell).getByTestId("cloud-connection-set-up-logs"),
      );
    });

    expect(screen.getByTestId("cloud-stream")).toHaveAttribute(
      "data-provider",
      "azure",
    );
    expect(screen.getByTestId("setup-guide-option-logs")).toHaveAttribute(
      "aria-checked",
      "true",
    );

    cleanup();
    mockCapturedTableProps.length = 0;
    renderTable();

    const gcpCell: HTMLElement = drawCell("Status", gcp());

    await act(async () => {
      fireEvent.click(
        within(gcpCell).getByTestId("cloud-connection-set-up-logs"),
      );
    });

    expect(screen.getByTestId("cloud-stream")).toHaveAttribute(
      "data-provider",
      "gcp",
    );
    expect(screen.getByRole("dialog")).toHaveTextContent("Stream logs");
  });

  test("Stop streaming on Azure says reading stops, and deletes the event hubs where they are read", () => {
    renderTable();

    const stop: { description: string; text: string; code: string } =
      stopDetails(
        azure({
          streamKeyCreatedAt: STARTED_AT,
          streamState: { hostSubscriptionId: SUB_B, offsets: {} },
        }),
      );

    expect(stop.description).toBe(
      "OneUptime stops reading the event hubs of Contoso production at once, and the connection reads all its metrics on its schedule again. What was read stays.",
    );
    expect(stop.text).toContain(
      "The event hubs and the diagnostic settings stay in Azure, and Azure bills them, until they are deleted. To delete them, run this in Azure Cloud Shell:",
    );
    // The subscription the event hubs are read in, first, then the one the connection reads.
    expect(stop.code).toContain(`for SUB in '${SUB_B}' '${SUB_A}'; do`);
    expect(stop.code).toContain("az group delete");
    expect(stop.code).not.toContain("cloudformation");
  });

  test("Stop streaming on Google Cloud says pushes are refused, and deletes the sinks and the topic", () => {
    renderTable();

    const stop: { description: string; text: string; code: string } =
      stopDetails(gcp({ streamKeyCreatedAt: STARTED_AT }));

    expect(stop.description).toBe(
      "Every stream key of Google Cloud acme-prod stops working at once, and what Pub/Sub pushes is refused from now on. What was delivered stays.",
    );
    expect(stop.text).toContain("run this in Google Cloud Shell:");
    expect(stop.code).toContain("for SOURCE in 'acme-prod' 'acme-data'; do");
    expect(stop.code).toContain(
      "gcloud logging sinks delete oneuptime-stream-20000000",
    );
    expect(stop.code).toContain(
      "gcloud pubsub topics delete oneuptime-stream-20000000 --project 'acme-prod' --quiet",
    );
  });

  test("Stop streaming's command is drawn as tall as the streaming dialogs' at most, whichever cloud it deletes in", () => {
    renderTable();

    for (const item of [
      connection({ streamKeyCreatedAt: STARTED_AT }),
      azure({
        streamKeyCreatedAt: STARTED_AT,
        streamState: { hostSubscriptionId: SUB_A, offsets: {} },
      }),
      gcp({ streamKeyCreatedAt: STARTED_AT }),
    ]) {
      const { container } = render(
        action("Stop streaming").getConfirmation!(item)!.details!,
      );
      // The box that scrolls: Azure's runs to twenty lines, and the question stays in view.
      const box: HTMLElement | null | undefined =
        container.querySelector("pre")?.parentElement;

      expect(box?.style.maxHeight).toBe(CLOUD_STREAM_COMMAND_MAX_HEIGHT);
      cleanup();
    }
  });

  test("Stop streaming stops either the same way, and the list reads again", async () => {
    renderTable();

    for (const item of [
      azure({ streamKeyCreatedAt: STARTED_AT }),
      gcp({ streamKeyCreatedAt: STARTED_AT }),
    ]) {
      postSpy.mockClear();
      const toggleBefore: unknown = tableProps()["refreshToggle"];

      await act(async () => {
        await action("Stop streaming").onClick(
          item,
          getJestMockFunction(),
          getJestMockFunction(),
        );
      });

      expect(postSpy.mock.calls[0]![0].url.toString()).toMatch(
        new RegExp(`/cloud-connection/${CONNECTION_ID}/stop-streaming$`),
      );
      expect(tableProps()["refreshToggle"]).not.toBe(toggleBefore);
    }
  });

  test("its status says how streaming is doing in its cloud's words: Azure's failing read, Google Cloud's refused push", () => {
    renderTable();

    const read: Partial<CloudConnection> = {
      lastPulledAt: READ_AT,
      lastSuccessfulPullAt: READ_AT,
    };
    const failing: HTMLElement = within(
      drawCell(
        "Status",
        azure({
          ...read,
          streamKeyCreatedAt: STARTED_AT,
          streamSummary: {
            lastRefusal: {
              reason: CloudStreamRefusalReason.NoAccess,
              at: minutesAgo(1),
            },
          },
        }),
      ),
    ).getByTestId("cloud-connection-stream");

    expect(failing).toHaveAttribute("data-state", "refused");
    expect(failing).toHaveTextContent("Stream failing");
    expect(failing.getAttribute("title")).toContain(
      "The connection's app may not read the event hubs.",
    );

    const refused: HTMLElement = within(
      drawCell(
        "Status",
        gcp({
          ...read,
          streamKeyCreatedAt: STARTED_AT,
          streamSummary: {
            lastRefusal: {
              reason: CloudStreamRefusalReason.WrongToken,
              at: minutesAgo(1),
            },
          },
        }),
      ),
    ).getByTestId("cloud-connection-stream");

    expect(refused).toHaveTextContent("Stream refused");
    expect(refused.getAttribute("title")).toContain(
      "A push was not signed by Google for this connection's push service account.",
    );

    // Waiting for the first events, before reading was ever turned on: nothing.
    expect(
      within(drawCell("Status", azure(read))).queryByTestId(
        "cloud-connection-stream",
      ),
    ).not.toBeInTheDocument();
    expect(
      within(
        drawCell("Status", azure({ ...read, streamKeyCreatedAt: STARTED_AT })),
      ).getByTestId("cloud-connection-stream"),
    ).toHaveTextContent("Stream waiting");
  });
});
