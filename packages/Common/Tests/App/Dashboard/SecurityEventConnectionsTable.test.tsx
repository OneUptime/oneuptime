import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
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
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import {
  ConnectorProviderHelp,
  connectorProviderHelpEntries,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/ConnectorProviderHelp";
import SecurityEventConnectionRunDetails from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionRunDetails";
import SecurityEventConnectionsTable, {
  CONNECTION_ROW_MARK_SIZE,
  SECURITY_EVENT_CONNECTION_FORM_SELECT,
  getConnectionProviderDetailParts,
  getConnectorProviderHelpTopics,
  hasConnectionCredentials,
  securityEventConnectionsHelpMarkdown,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionsTable";
import readHelpDocument, {
  HelpDocument,
  HelpSection,
} from "../../../UI/Components/Help/HelpDocument";
import {
  createTranslator,
  Translator,
} from "../../../UI/Utils/TranslateTemplate";
import {
  CONNECTOR_HEALTH_CASES_PAUSED,
  CONNECTOR_HEALTH_NO_EVENTS_YET,
  CONNECTOR_HEALTH_RECEIVING_ALERTS,
  CONNECTOR_HEALTH_SUCCEEDED,
  CONNECTOR_HEALTH_WAITING_FOR_ALERTS,
  connectorHealth,
  connectorHealthTone,
  connectorHealthTooltip,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionDiagnosticsUtil";
import { THREATS_WAITING_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/ThreatsWaiting/ThreatsWaitingLine";
import SecurityEventsConnectionsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/Connections";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../Models/DatabaseModels/Project";
import Reseller from "../../../Models/DatabaseModels/Reseller";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import SecurityEventConnectionRun from "../../../Models/DatabaseModels/SecurityEventConnectionRun";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SecurityConnectorTestReport } from "../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import { SecurityEventConnectionRunResult } from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import {
  SecurityEventConnectorCatalog,
  SecurityEventConnectorCategories,
  SecurityEventConnectorDefinition,
} from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import { CardButtonSchema } from "../../../UI/Components/Card/Card";
import ModelColumn from "../../../UI/Components/ModelTable/Column";
import { ComponentProps as ModelTableProps } from "../../../UI/Components/ModelTable/ModelTable";
import Pill, {
  WHOLE_WORDS_PILL_TEXT_CLASS_NAME,
} from "../../../UI/Components/Pill/Pill";
import TableRow from "../../../UI/Components/Table/TableRow";
import {
  DrawnTableColumns,
  getColumnsFoldedInto,
  getDrawnTableColumns,
} from "../../../UI/Components/Table/FoldedColumns";
import { TableFitStep } from "../../../UI/Components/Table/TableFit";
import {
  TABLE_SHRINKABLE_ATTRIBUTE,
  TABLE_VALUE_ATTRIBUTE,
} from "../../../UI/Components/Table/TableLayout";
import { getValueGiveKind } from "../../../UI/Components/Table/useTableScrollState";
import { Green } from "../../../Types/BrandColors";
import TableColumn from "../../../UI/Components/Table/Types/Column";
import FieldType from "../../../UI/Components/Types/FieldType";
import { RELATIVE_TIME_CELL_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/RelativeTimeCell";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import Navigation from "../../../UI/Utils/Navigation";
import {
  PROVIDER_LOGO_COLOR_CLASS_NAME,
  PROVIDER_LOGO_TILE_CLASS_NAME,
  getProviderLogoTileSizeClassName,
} from "../../../UI/Components/ProviderLogo/ProviderLogoImage";
import {
  getDrawnMark,
  preloadProviderLogoMarks,
} from "../../Helpers/ProviderLogoMarks";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * Reads the page makes that these tests leave unanswered: refused at
 * once, as the network refused them, and taken as reads it could not
 * make (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo(["/cloud-connection/count"]);

/*
 * Replace only ModelTable's data-loading boundary: the real TableRow decides
 * action visibility and dispatches the selected row, and every modal the
 * table opens stays real. Rows are keyed by model, and mockIsMobile renders
 * them the way the phone layout does, so both row layouts are exercised.
 */
const mockRows: Map<string, Array<BaseModel>> = new Map();
const mockTableProps: Map<string, ModelTableProps<BaseModel>> = new Map();
let mockIsMobile: boolean = false;

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: ModelTableProps<BaseModel>): ReactElement => {
      const tableName: string = new props.modelType().tableName || "";
      mockTableProps.set(tableName, props);
      const columns: Array<TableColumn<BaseModel>> = [
        ...props.columns.map(
          (column: ModelColumn<BaseModel>): TableColumn<BaseModel> => {
            return {
              title: column.title,
              type: column.type,
              key: Object.keys(column.field)[0] as keyof BaseModel,
              getElement: column.getElement,
              noValueMessage: column.noValueMessage,
            };
          },
        ),
        { title: "Actions", type: FieldType.Actions },
      ];

      if (mockIsMobile) {
        return (
          <div aria-label={props.cardProps?.title as string} role="list">
            {(mockRows.get(tableName) || []).map(
              (row: BaseModel): ReactElement => {
                return (
                  <section
                    key={row._id}
                    data-testid={(row as unknown as { name: string }).name}
                  >
                    <TableRow
                      item={row}
                      columns={columns}
                      actionButtons={props.actionButtons}
                      isMobile={true}
                    />
                  </section>
                );
              },
            )}
          </div>
        );
      }

      return (
        <>
          {props.topContent || null}
          <table aria-label={props.cardProps?.title as string}>
            <thead>
              <tr>
                {columns.map((column: TableColumn<BaseModel>): ReactElement => {
                  return <th key={column.title}>{column.title}</th>;
                })}
              </tr>
            </thead>
            {(mockRows.get(tableName) || []).map(
              (row: BaseModel): ReactElement => {
                return (
                  <tbody
                    key={row._id}
                    data-testid={(row as unknown as { name: string }).name}
                  >
                    <TableRow
                      item={row}
                      columns={columns}
                      actionButtons={props.actionButtons}
                      isMobile={false}
                    />
                  </tbody>
                );
              },
            )}
          </table>
        </>
      );
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: string = "22222222-2222-4222-8222-222222222222";
const GOOGLE_ID: string = "33333333-3333-4333-8333-333333333333";
const NOW: number = new Date("2026-09-10T12:00:00Z").getTime();
const RESELLER_MESSAGE: string = "Your plan does not include security events";
const EMPTY_STATE_ID: string = "security-event-connections-empty-state";
const NO_CREATE_REASON: string =
  "You do not have permission to create connections.";
const NO_UPDATE_REASON: string =
  "You do not have permission to update connections.";
// The row actions a member without update permission finds locked.
const WRITE_ACTIONS: Array<string> = [
  "Test connection",
  "Run now",
  "Edit",
  "Update credentials",
];

/*
 * The empty state's provider tiles in catalog order, written out so a
 * reordered or renamed catalog entry is a visible change here too.
 */
interface ExpectedTile {
  provider: SecurityEventConnectorProvider;
  title: string;
  docsSlug: string;
}

const EXPECTED_TILES: Array<ExpectedTile> = [
  {
    provider: SecurityEventConnectorProvider.MicrosoftSentinel,
    title: "Microsoft Sentinel",
    docsSlug: "microsoft-sentinel",
  },
  {
    provider: SecurityEventConnectorProvider.MicrosoftDefenderXdr,
    title: "Microsoft Defender XDR",
    docsSlug: "microsoft-defender-xdr",
  },
  {
    provider: SecurityEventConnectorProvider.CrowdStrikeFalcon,
    title: "CrowdStrike Falcon",
    docsSlug: "crowdstrike-falcon",
  },
  {
    provider: SecurityEventConnectorProvider.SplunkEnterpriseSecurity,
    title: "Splunk Enterprise Security",
    docsSlug: "splunk",
  },
  {
    provider: SecurityEventConnectorProvider.ElasticSecurity,
    title: "Elastic Security",
    docsSlug: "elastic-security",
  },
  {
    provider: SecurityEventConnectorProvider.AwsSecurityHub,
    title: "AWS Security Hub",
    docsSlug: "aws-security-hub",
  },
  {
    provider: SecurityEventConnectorProvider.OktaSystemLog,
    title: "Okta System Log",
    docsSlug: "okta",
  },
  {
    provider: SecurityEventConnectorProvider.MicrosoftEntraId,
    title: "Microsoft Entra ID",
    docsSlug: "microsoft-entra-id",
  },
  {
    provider: SecurityEventConnectorProvider.GoogleWorkspace,
    title: "Google Workspace",
    docsSlug: "google-workspace",
  },
  {
    provider: SecurityEventConnectorProvider.Cloudflare,
    title: "Cloudflare",
    docsSlug: "cloudflare",
  },
  {
    provider: SecurityEventConnectorProvider.CrowdSec,
    title: "CrowdSec",
    docsSlug: "crowdsec",
  },
  {
    provider: SecurityEventConnectorProvider.NeuVector,
    title: "NeuVector",
    docsSlug: "neuvector",
  },
  {
    provider: SecurityEventConnectorProvider.GoogleSecOps,
    title: "Google SecOps",
    docsSlug: "google-secops",
  },
];

function expectedTileProvider(tile: ExpectedTile): string {
  return tile.provider;
}

function pollResult(
  overrides: Partial<SecurityEventConnectionRunResult> = {},
): SecurityEventConnectionRunResult {
  return {
    type: "poll",
    provider: "okta",
    status: "success",
    startedAt: "2026-09-10T11:59:00Z",
    completedAt: "2026-09-10T11:59:02Z",
    durationMs: 2000,
    windowStart: "2026-09-10T11:53:00Z",
    windowEnd: "2026-09-10T11:59:00Z",
    fetchedCount: 0,
    ingestedCount: 0,
    duplicateCount: 0,
    rejectedCount: 0,
    failedCount: 0,
    complete: true,
    requestCount: 1,
    warnings: [],
    samples: [],
    checks: [],
    ...overrides,
  };
}

/*
 * Unlike Partial<>, an override may set a field to undefined, which is how a
 * test describes a connection that was never polled.
 */
type SecurityEventConnectionOverrides = {
  [Key in keyof SecurityEventConnection]?:
    | SecurityEventConnection[Key]
    | undefined;
};

function connection(
  overrides: SecurityEventConnectionOverrides = {},
): SecurityEventConnection {
  const value: SecurityEventConnection = new SecurityEventConnection();
  value._id = CONNECTION_ID;
  value.projectId = PROJECT_ID;
  value.name = "Acme Okta";
  value.provider = SecurityEventConnectorProvider.OktaSystemLog;
  value.config = { orgUrl: "https://acme.okta.com" };
  value.isEnabled = true;
  value.pollIntervalInMinutes = 5;
  value.alertingOnly = true;
  value.createdAt = new Date(NOW - 60 * 60_000);
  value.lastPolledAt = new Date(NOW - 60_000);
  value.lastSuccessfulPollAt = new Date(NOW - 60_000);
  value.lastPollResult = pollResult() as unknown as JSONObject;
  Object.assign(value, overrides);
  return value;
}

function googleConnection(
  overrides: SecurityEventConnectionOverrides = {},
): SecurityEventConnection {
  return connection({
    _id: GOOGLE_ID,
    name: "Customer SecOps",
    provider: SecurityEventConnectorProvider.GoogleSecOps,
    config: {
      region: "europe",
      instanceResourceName: "projects/acme/locations/europe/instances/i",
    },
    lastPollResult: pollResult({
      provider: SecurityEventConnectorProvider.GoogleSecOps,
    }) as unknown as JSONObject,
    ...overrides,
  });
}

function report(provider: string): SecurityConnectorTestReport {
  return {
    provider,
    status: "warn",
    startedAt: "2026-09-10T12:00:00.000Z",
    completedAt: "2026-09-10T12:00:01.000Z",
    durationMs: 1000,
    summary: "Access works; nothing was created in the last 7 days.",
    checks: [
      {
        key: "authentication",
        name: "Authenticate",
        status: "pass",
        durationMs: 200,
        message: "Accepted.",
      },
      {
        key: "detections-available",
        name: "Records available to import",
        status: "warn",
        durationMs: 300,
        message: "No records were created in the last 7 days.",
        remediation: "Polling will import new records as they are created.",
      },
    ],
  };
}

function renderEmptyState(): RenderResult {
  return render(
    <MemoryRouter>{tableProps().noItemsMessage as ReactElement}</MemoryRouter>,
  );
}

function checkedProviders(dialog: HTMLElement): Array<HTMLElement> {
  return within(dialog)
    .getAllByRole("radio")
    .filter((radio: HTMLElement): boolean => {
      return radio.getAttribute("aria-checked") === "true";
    });
}

async function closeDialog(dialog: HTMLElement): Promise<void> {
  await act(async (): Promise<void> => {
    fireEvent.click(
      within(dialog).getAllByRole("button", { name: "Close" })[0]!,
    );
  });
  await waitFor((): void => {
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
}

function tableElement(): ReactElement {
  return (
    <MemoryRouter>
      <SecurityEventConnectionsTable />
    </MemoryRouter>
  );
}

function renderTable(rows: Array<SecurityEventConnection>): RenderResult {
  mockRows.set("SecurityEventConnection", rows);
  return render(tableElement());
}

function tableProps(): ModelTableProps<BaseModel> {
  return mockTableProps.get(
    "SecurityEventConnection",
  ) as ModelTableProps<BaseModel>;
}

function row(name: string = "Acme Okta"): HTMLElement {
  return screen.getByTestId(name);
}

function classesOf(element: Element): Array<string> {
  return (element.getAttribute("class") || "").split(" ").filter(Boolean);
}

/*
 * A row shows one action as its button and folds every other action into a
 * ⋯ menu beside it. The button is View Error when the row has an error to
 * read and Test connection when it does not, so Run now, Diagnostics, Edit
 * and Update credentials are reached the way a person reaches them: open
 * that row's menu, then pick the item. The menu is portalled to the body,
 * so it is found on the screen rather than inside the row.
 *
 * It is opened as a mouse or a finger opens it - the press, then the click -
 * so its first item takes the focus without bringing up that item's tooltip,
 * which waits for the keys (MoreMenuItem). Opened from the keyboard, the
 * tooltip comes up with the focus, and the first Escape puts it away before
 * the next one closes the menu (TooltipEscape).
 */
function openRowMenu(current: HTMLElement): HTMLElement {
  const button: HTMLElement = within(current).getByTestId(
    "row-actions-more-button",
  );
  fireEvent.pointerDown(button);
  fireEvent.mouseDown(button);
  fireEvent.mouseUp(button);
  fireEvent.click(button);
  return screen.getByRole("menu");
}

function clickRowMenuItem(current: HTMLElement, title: string): void {
  fireEvent.click(
    within(openRowMenu(current)).getByRole("menuitem", { name: title }),
  );
}

function menuItemTitles(menu: HTMLElement): Array<string> {
  return within(menu)
    .getAllByRole("menuitem")
    .map((item: HTMLElement): string => {
      return item.textContent || "";
    });
}

/*
 * A locked menu item is aria-disabled rather than natively disabled, so it
 * stays reachable from the keyboard, and the reason it is locked is its own
 * accessible description whether or not the tooltip is showing. Every locked
 * item gives the same reason, and jsdom never finishes a tooltip's exit
 * transition, so the reason is read from the item rather than from whichever
 * tooltip happens to be on the page.
 */
function expectLockedMenuItem(item: HTMLElement, reason: string): void {
  expect(item).toHaveAttribute("aria-disabled", "true");
  expect(item).toHaveAccessibleDescription(reason);
}

function postCall(index: number = 0): JSONObject {
  return jest.mocked(API.post).mock.calls[index]?.[0] as unknown as JSONObject;
}

function mockTransport(): void {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: true });
  jest
    .spyOn(ModelAPI, "getCommonHeaders")
    .mockReturnValue({ "project-id": PROJECT_ID.toString() });
  jest
    .spyOn(ModelAPI, "getList")
    .mockResolvedValue({ data: [], count: 0, skip: 0, limit: 20 });
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(connection());
  // What a form about AWS reads of the project's role (#14913).
  jest.spyOn(API, "get").mockResolvedValue(
    new HTTPResponse(
      200,
      {
        isServerIdentityAllowed: false,
        externalId: "oneuptime-4f1c8e2ab7d94c06",
      },
      {},
    ),
  );
  jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPResponse(200, report("okta") as unknown as JSONObject, {}),
    );
}

describe("SecurityEventConnectionsTable", () => {
  beforeAll(async (): Promise<void> => {
    await preloadProviderLogoMarks();
  });

  beforeEach((): void => {
    /*
     * Health is judged against the clock, so pin it next to the fixtures'
     * timestamps.
     */
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    mockRows.clear();
    mockTableProps.clear();
    mockIsMobile = false;
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("declares the generic table without ModelTable's own create form and with an Add connection header button", (): void => {
    renderTable([]);

    const props: ModelTableProps<BaseModel> = tableProps();
    expect(props.isCreateable).toBe(false);
    expect(props.isEditable).toBe(false);
    expect(props.formFields).toBeUndefined();
    expect(props.selectMoreFields).toEqual(
      expect.objectContaining({
        lastError: true,
        provider: true,
        config: true,
        alertingOnly: true,
        lastEventIngestedAt: true,
      }),
    );
    expect(props.selectMoreFields).not.toHaveProperty("secrets");
    expect(props.query).toEqual({ projectId: PROJECT_ID });

    const button: CardButtonSchema = props.cardProps
      ?.buttons?.[0] as CardButtonSchema;
    expect(button.title).toBe("Add connection");
    expect(button.disabled).toBe(false);
    expect(
      props.columns.map((column: ModelColumn<BaseModel>): string => {
        return column.title;
      }),
    ).toEqual([
      "Name",
      "Status",
      "Health",
      "Interval (Minutes)",
      "Last Polled",
      "Last Successful Poll",
      "Last Event Imported",
    ]);
  });

  /*
   * With all eight columns shown the table was twice its card's width at
   * 1280 (#5246). The provider sits under the name; Status (Health says
   * Paused), the interval (a setting) and the last successful poll (View
   * Error and Health speak while polls fail) wait in Customize Columns.
   */
  test("shows the name with its provider, the health and when it last polled and imported; the rest wait in Customize Columns", (): void => {
    renderTable([]);

    const columns: Array<ModelColumn<BaseModel>> = tableProps().columns;
    const shown: Array<string> = columns
      .filter((column: ModelColumn<BaseModel>): boolean => {
        return !column.isHiddenByDefault;
      })
      .map((column: ModelColumn<BaseModel>): string => {
        return column.title;
      });
    const hidden: Array<string> = columns
      .filter((column: ModelColumn<BaseModel>): boolean => {
        return Boolean(column.isHiddenByDefault);
      })
      .map((column: ModelColumn<BaseModel>): string => {
        return column.title;
      });

    expect(shown).toEqual([
      "Name",
      "Health",
      "Last Polled",
      "Last Event Imported",
    ]);
    expect(hidden).toEqual([
      "Status",
      "Interval (Minutes)",
      "Last Successful Poll",
    ]);

    // A long name takes a second line rather than an ellipsis.
    expect(columns[0]?.wrapContent).toBe(true);

    // The three times are dates to the table: kept whole, sorted by the date.
    for (const title of [
      "Last Polled",
      "Last Successful Poll",
      "Last Event Imported",
    ]) {
      const column: ModelColumn<BaseModel> | undefined = columns.find(
        (candidate: ModelColumn<BaseModel>): boolean => {
          return candidate.title === title;
        },
      );

      expect([title, column?.type]).toEqual([title, FieldType.DateTime]);
    }
  });

  test("each time says how long ago, with the date under the pointer, or Never in grey", (): void => {
    renderTable([
      connection({
        lastPolledAt: new Date(NOW - 2 * 60_000),
        lastSuccessfulPollAt: new Date(NOW - 2 * 60_000),
        lastEventIngestedAt: new Date(NOW - 3 * 60_000),
      }),
    ]);

    const cells: Array<HTMLElement> = within(row("Acme Okta")).getAllByTestId(
      "relative-time-cell",
    );

    expect(
      cells.map((cell: HTMLElement): string => {
        return cell.textContent || "";
      }),
    ).toEqual([
      "2\u00A0minutes ago",
      "2\u00A0minutes ago",
      "3\u00A0minutes ago",
    ]);

    for (const cell of cells) {
      expect(cell.getAttribute("title")).toBeTruthy();
      // One time is one unit: never "2" on one line and "minutes ago" on the next.
      expect(classesOf(cell)).toContain(RELATIVE_TIME_CELL_CLASS_NAME);
    }
    expect(RELATIVE_TIME_CELL_CLASS_NAME).toBe("whitespace-nowrap");
  });

  /*
   * In Russian at 1280px, beside the side menu, the row's
   * "Проверить подключение" left the table 83px wider than its card, and
   * its last column ran under the sticky buttons ("3 мин", "Никог"). Where
   * the rows do not fit (TableFit), Last Polled gives way: it is drawn
   * under Last Event Imported, with its name before it ("Last Polled
   * 2 minutes ago"), and comes back as a column where there is room. Health
   * already says how the polls go; when the last event came in is what a
   * security tool is read for.
   */
  test("where its rows do not fit, Last Polled is drawn under Last Event Imported with its name, and comes back where there is room", (): void => {
    renderTable([]);

    const columns: Array<TableColumn<BaseModel>> = tableProps()
      .columns.filter((column: ModelColumn<BaseModel>): boolean => {
        return !column.isHiddenByDefault;
      })
      .map((column: ModelColumn<BaseModel>): TableColumn<BaseModel> => {
        return {
          title: column.title,
          type: column.type,
          key: Object.keys(column.field)[0] as keyof BaseModel,
          hideBelowLargeScreen: column.hideBelowLargeScreen,
          foldInto: column.foldInto,
          showTitleWhenFolded: column.showTitleWhenFolded,
        };
      });
    const titles: (list: Array<TableColumn<BaseModel>>) => Array<string> = (
      list: Array<TableColumn<BaseModel>>,
    ): Array<string> => {
      return list.map((column: TableColumn<BaseModel>): string => {
        return column.title;
      });
    };

    // Only Last Polled gives way, named before its time.
    expect(
      titles(
        columns.filter((column: TableColumn<BaseModel>): boolean => {
          return Boolean(column.hideBelowLargeScreen);
        }),
      ),
    ).toEqual(["Last Polled"]);
    const lastPolled: TableColumn<BaseModel> = columns.find(
      (column: TableColumn<BaseModel>): boolean => {
        return column.title === "Last Polled";
      },
    ) as TableColumn<BaseModel>;
    expect(lastPolled.foldInto).toBe("lastEventIngestedAt");
    expect(lastPolled.showTitleWhenFolded).toBe(true);

    // Where the rows fit, every column is drawn as it is.
    expect(
      titles(getDrawnTableColumns(columns, TableFitStep.Rows).columns),
    ).toEqual(["Name", "Health", "Last Polled", "Last Event Imported"]);

    // Where they do not, Last Polled is under Last Event Imported.
    const folded: DrawnTableColumns<BaseModel> = getDrawnTableColumns(
      columns,
      TableFitStep.Folded,
    );
    expect(folded.areColumnsFolded).toBe(true);
    expect(titles(folded.columns)).toEqual([
      "Name",
      "Health",
      "Last Event Imported",
    ]);
    expect(
      folded.columns.map((column: TableColumn<BaseModel>): Array<string> => {
        return titles(
          getColumnsFoldedInto({
            column,
            drawnColumns: folded.columns,
            foldedColumns: folded.foldedColumns,
          }),
        );
      }),
    ).toEqual([[], [], ["Last Polled"]]);

    // A phone's card has the room: Last Polled is a field of it again.
    expect(
      titles(getDrawnTableColumns(columns, TableFitStep.Cards).columns),
    ).toEqual(["Name", "Health", "Last Polled", "Last Event Imported"]);
  });

  /*
   * The one word each row is read for is never cut short (#6891). In
   * Russian at 1280 the table's give-way cut every Health pill to 8rem -
   * "Последний о...", "Расписание п..." - because a pill says its words
   * end in "..." where its box ends. Health's pill wraps instead, between
   * its words, so the table finds nothing in it to cut, and a column held
   * at 8rem never breaks a word ("приостановле / но").
   */
  test("Health is never cut short: its pill wraps between its words instead", (): void => {
    renderTable([
      connection({ lastEventIngestedAt: new Date(NOW - 3 * 60_000) }),
    ]);

    const words: HTMLElement = within(row("Acme Okta")).getByText(
      "Last poll succeeded",
    );
    const pill: HTMLElement = words.closest(
      "[data-testid=pill]",
    ) as HTMLElement;

    expect(words).toHaveAttribute("data-testid", "pill-text");
    expect(pill).not.toHaveAttribute(TABLE_SHRINKABLE_ATTRIBUTE);
    expect(words.className).toBe(WHOLE_WORDS_PILL_TEXT_CLASS_NAME);
    expect(classesOf(words)).toEqual(
      expect.arrayContaining([
        "whitespace-normal",
        "[overflow-wrap:break-word]",
      ]),
    );
    expect(classesOf(words)).not.toContain("truncate");
    expect(classesOf(words)).not.toContain("[overflow-wrap:anywhere]");

    /*
     * However wide it is, the table's give-way has nothing of it to cut.
     * The pill drawn as its classes draw it (jsdom has no stylesheet): a
     * box of its own, inline-flex.
     */
    const asDrawn: (value: HTMLElement) => HTMLElement = (
      value: HTMLElement,
    ): HTMLElement => {
      const drawn: HTMLElement = value.querySelector(
        "[data-testid=pill]",
      ) as HTMLElement;

      expect(classesOf(drawn)).toContain("inline-flex");
      drawn.style.display = "inline-flex";
      Object.defineProperty(value, "scrollWidth", {
        configurable: true,
        value: 240,
      });

      return value;
    };

    const value: HTMLElement = pill.closest(
      `[${TABLE_VALUE_ATTRIBUTE}]`,
    ) as HTMLElement;

    expect(value).toContainElement(pill);
    expect(getValueGiveKind(asDrawn(value))).toBeNull();

    // A pill that may be cut short, in the same place, would be cut.
    cleanup();
    render(
      <div {...{ [TABLE_VALUE_ATTRIBUTE]: "" }} data-testid="cut-value">
        <Pill color={Green} text="Last poll succeeded" />
      </div>,
    );

    expect(getValueGiveKind(asDrawn(screen.getByTestId("cut-value")))).toBe(
      "box",
    );
  });

  /*
   * Once a project has a connection the tiles are gone, and the card's
   * description says what OneUptime connects to: every kind of product in
   * the catalog, with a well-known one of each. Naming every product ran
   * past the two lines a card's description may take (App's
   * ShortDescriptionsGuard) once Microsoft Entra ID and Google Workspace
   * joined, and the next product would again; the kinds change far less
   * often, and Add connection lists every product. A kind the catalog
   * gains fails here until the sentence names it.
   */
  test("the card names every kind of product in the catalog, with one of each", (): void => {
    renderTable([]);

    const props: ModelTableProps<BaseModel> = tableProps();
    // A sentence, never an element: the extractor and the guards read it.
    expect(typeof props.cardProps?.description).toBe("string");
    const description: string = props.cardProps?.description as string;
    expect(props.cardProps?.title).toBe("Your security tools");
    expect(description).toBe(
      "Bring in alerts and events from your SIEM, EDR / XDR, cloud security, identity and network security tools, such as Microsoft Sentinel, CrowdStrike Falcon, AWS Security Hub, Microsoft Entra ID and CrowdSec.",
    );

    for (const category of SecurityEventConnectorCategories) {
      expect([category, description.toLowerCase()]).toEqual([
        category,
        expect.stringContaining(category.toLowerCase()),
      ]);

      // A product of that kind, by its title in the catalog.
      const titles: Array<string> = SecurityEventConnectorCatalog.filter(
        (definition: SecurityEventConnectorDefinition): boolean => {
          return definition.category === category;
        },
      ).map((definition: SecurityEventConnectorDefinition): string => {
        return definition.title;
      });
      expect([
        category,
        titles.some((title: string): boolean => {
          return description.includes(title);
        }),
      ]).toEqual([category, true]);
    }
  });

  /*
   * The table's own empty state is the provider gallery: every product in
   * the catalog is a tile that starts a connection and links its setup
   * guide, and what a connection needs follows the tiles. It replaced a
   * grey requirements box above a separate "Setup guides" list of docs
   * cards.
   */
  test("the empty state lists every provider as a tile with its setup guide, then what a connection needs", (): void => {
    renderTable([]);

    render(
      <MemoryRouter>
        {tableProps().noItemsMessage as ReactElement}
      </MemoryRouter>,
    );

    const tiles: HTMLElement = screen.getByRole("list", {
      name: "Pick a product to connect",
    });
    expect(
      within(tiles)
        .getAllByRole("listitem")
        .map((tile: HTMLElement): string => {
          return (tile.getAttribute("data-testid") || "").replace(
            `${EMPTY_STATE_ID}-provider-`,
            "",
          );
        }),
    ).toEqual(EXPECTED_TILES.map(expectedTileProvider));

    for (const tile of EXPECTED_TILES) {
      const item: HTMLElement = screen.getByTestId(
        `${EMPTY_STATE_ID}-provider-${tile.provider}`,
      );
      expect(
        within(item).getByRole("button", { name: `Connect ${tile.title}` }),
      ).toBeEnabled();
      const guide: HTMLElement = within(item).getByRole("link", {
        name: `${tile.title} Setup guide (opens in a new tab)`,
      });
      expect(guide).toHaveAttribute("target", "_blank");
      expect(guide.getAttribute("href")).toMatch(
        new RegExp(`/docs/integrations/${tile.docsSlug}$`),
      );
      // A sibling of the tile's button, never a control inside it.
      expect(guide.closest("button")).toBeNull();
    }

    // The guides are the only links, one per tile.
    expect(screen.getAllByRole("link")).toHaveLength(EXPECTED_TILES.length);
    expect(
      within(tiles).getAllByRole("button", { name: /^Connect / }),
    ).toHaveLength(EXPECTED_TILES.length);

    const requirements: HTMLElement = screen.getByRole("list", {
      name: "What you'll need",
    });
    expect(within(requirements).getAllByRole("listitem")).toHaveLength(2);
    expect(
      within(requirements).getByText("A read-only credential"),
    ).toBeVisible();
    expect(
      within(requirements).getByText("A running OneUptime worker"),
    ).toBeVisible();

    // The products come first; the requirements no longer sit above them.
    expect(
      tiles.compareDocumentPosition(requirements) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen.queryByRole("list", { name: "Setup guides" }),
    ).not.toBeInTheDocument();
    expect(
      document.querySelectorAll(`[id^="${EMPTY_STATE_ID}-guides-"]`),
    ).toHaveLength(0);
  });

  /*
   * The old empty state opened with a grey box of requirements, then a
   * second grid of docs cards. The requirements are now a plain section
   * under the tiles, and nothing grey is boxed in above them.
   */
  test("the empty state's requirements are a plain section after the tiles, not a grey box before them", (): void => {
    renderTable([]);
    renderEmptyState();

    const root: HTMLElement = document.getElementById(
      EMPTY_STATE_ID,
    ) as HTMLElement;
    const providers: HTMLElement = document.getElementById(
      `${EMPTY_STATE_ID}-providers`,
    ) as HTMLElement;
    const requirements: HTMLElement = document.getElementById(
      `${EMPTY_STATE_ID}-requirements`,
    ) as HTMLElement;

    expect(providers.tagName).toBe("SECTION");
    expect(requirements.tagName).toBe("SECTION");
    expect(providers.nextElementSibling).toBe(requirements);
    expect(requirements).toBe(root.lastElementChild);
    expect(requirements).not.toHaveClass("bg-gray-50");
    expect(requirements).not.toHaveClass("rounded-lg");
    expect(
      screen.getByRole("list", { name: "What you'll need" }),
    ).not.toHaveClass("bg-gray-50");

    // Nothing before the tiles is a grey panel.
    const beforeTiles: Array<Element> = Array.from(
      root.querySelectorAll("*"),
    ).filter((element: Element): boolean => {
      return (
        (providers.compareDocumentPosition(element) &
          Node.DOCUMENT_POSITION_PRECEDING) !==
          0 && !element.contains(providers)
      );
    });
    expect(
      beforeTiles.filter((element: Element): boolean => {
        return element.classList.contains("bg-gray-50");
      }),
    ).toEqual([]);
    expect(
      beforeTiles.some((element: Element): boolean => {
        return (element.textContent || "").includes("read-only credential");
      }),
    ).toBe(false);
  });

  /*
   * A tile's setup guide is a sibling of its Connect button, raised above
   * the tile's overlay. Following it reads the docs; it must not also open
   * the Add connection form behind the reader's back.
   */
  test("following a tile's setup guide does not open Add connection", async (): Promise<void> => {
    renderTable([]);
    renderEmptyState();

    const guide: HTMLElement = within(
      screen.getByTestId(
        `${EMPTY_STATE_ID}-provider-${SecurityEventConnectorProvider.CrowdStrikeFalcon}`,
      ),
    ).getByRole("link", {
      name: "CrowdStrike Falcon Setup guide (opens in a new tab)",
    });
    expect(guide).toHaveClass("relative", "z-10");

    // jsdom cannot open a new tab; stop the default and watch the bubble.
    const preventNavigation: (event: Event) => void = (event: Event): void => {
      event.preventDefault();
    };
    document.addEventListener("click", preventNavigation);
    try {
      await act(async (): Promise<void> => {
        fireEvent.click(guide);
      });
    } finally {
      document.removeEventListener("click", preventNavigation);
    }

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(API.post).not.toHaveBeenCalled();
  });

  test("the empty state's Add connection opens the same create form as the card button", async (): Promise<void> => {
    renderTable([]);

    render(
      <MemoryRouter>
        {tableProps().noItemsMessage as ReactElement}
      </MemoryRouter>,
    );

    const button: HTMLElement = screen.getByTestId(
      "security-event-connections-empty-state-add-connection",
    );
    expect(button).toBeEnabled();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.click(button);

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    expect(dialog).toBeInTheDocument();
    // The header button picks no product; that is the Provider step's job.
    expect(checkedProviders(dialog)).toEqual([]);
  });

  /*
   * End to end, through the real tile and the real form: clicking a
   * product's tile opens Add connection on the Provider step with that
   * product already chosen, so the customer does not pick it twice.
   */
  test("clicking the CrowdStrike Falcon tile opens Add connection with CrowdStrike chosen", async (): Promise<void> => {
    renderTable([]);
    renderEmptyState();

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await act(async (): Promise<void> => {
      fireEvent.click(
        screen.getByRole("button", { name: "Connect CrowdStrike Falcon" }),
      );
    });

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    const crowdStrike: HTMLElement = within(dialog).getByRole("radio", {
      name: /CrowdStrike Falcon/,
    });
    expect(crowdStrike).toHaveAttribute("aria-checked", "true");
    expect(checkedProviders(dialog)).toEqual([crowdStrike]);
    expect(within(dialog).getAllByRole("radio").length).toBeGreaterThanOrEqual(
      EXPECTED_TILES.length,
    );
    // Opening the form is not creating a connection.
    expect(API.post).not.toHaveBeenCalled();
  });

  test.each(EXPECTED_TILES)(
    "the $title tile opens Add connection with only $title chosen",
    async (tile: ExpectedTile): Promise<void> => {
      renderTable([]);
      renderEmptyState();

      await act(async (): Promise<void> => {
        fireEvent.click(
          screen.getByRole("button", { name: `Connect ${tile.title}` }),
        );
      });

      const dialog: HTMLElement = await screen.findByRole("dialog", {
        name: "Add connection",
      });
      expect(
        checkedProviders(dialog).map((radio: HTMLElement): string => {
          return radio.textContent || "";
        }),
      ).toEqual([expect.stringContaining(tile.title)]);
    },
  );

  /*
   * The form is keyed by the provider it was opened with, so a second tile
   * after closing the first starts from its own product, not the last one.
   */
  test("a second tile after closing the first opens with the second product chosen", async (): Promise<void> => {
    renderTable([]);
    renderEmptyState();

    await act(async (): Promise<void> => {
      fireEvent.click(
        screen.getByRole("button", { name: "Connect CrowdStrike Falcon" }),
      );
    });
    const first: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    expect(
      within(first).getByRole("radio", { name: /CrowdStrike Falcon/ }),
    ).toHaveAttribute("aria-checked", "true");
    await closeDialog(first);

    await act(async (): Promise<void> => {
      fireEvent.click(
        screen.getByRole("button", { name: "Connect Okta System Log" }),
      );
    });
    const second: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    expect(checkedProviders(second)).toEqual([
      within(second).getByRole("radio", { name: /Okta System Log/ }),
    ]);
    expect(
      within(second).getByRole("radio", { name: /CrowdStrike Falcon/ }),
    ).toHaveAttribute("aria-checked", "false");
  });

  test("the card button and the empty state's button share one create handler", (): void => {
    renderTable([]);

    const cardButton: CardButtonSchema = tableProps().cardProps
      ?.buttons?.[0] as CardButtonSchema;
    const emptyState: ReactElement<{ onAddConnection: () => void }> =
      tableProps().noItemsMessage as ReactElement<{
        onAddConnection: () => void;
      }>;
    expect(emptyState.props.onAddConnection).toBe(cardButton.onClick);
  });

  /*
   * A provider tile in the empty state passes its provider through the same
   * handler; the form then opens on the Provider step with that card chosen.
   */
  test("the empty state can open the create form with a provider already selected", async (): Promise<void> => {
    renderTable([]);

    const emptyState: ReactElement<{
      onAddConnection: (provider?: SecurityEventConnectorProvider) => void;
    }> = tableProps().noItemsMessage as ReactElement<{
      onAddConnection: (provider?: SecurityEventConnectorProvider) => void;
    }>;

    await act(async (): Promise<void> => {
      emptyState.props.onAddConnection(
        SecurityEventConnectorProvider.CrowdStrikeFalcon,
      );
    });

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    expect(
      within(dialog).getByRole("radio", { name: /CrowdStrike Falcon/ }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(dialog)
        .getAllByRole("radio")
        .filter((radio: HTMLElement): boolean => {
          return radio.getAttribute("aria-checked") === "true";
        }),
    ).toHaveLength(1);
  });

  test("after a provider tile's form is closed, the card button opens a form with nothing chosen", async (): Promise<void> => {
    renderTable([]);

    await act(async (): Promise<void> => {
      (
        tableProps().noItemsMessage as ReactElement<{
          onAddConnection: (provider?: SecurityEventConnectorProvider) => void;
        }>
      ).props.onAddConnection(SecurityEventConnectorProvider.OktaSystemLog);
    });
    const first: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    expect(
      within(first).getByRole("radio", { name: /Okta System Log/ }),
    ).toHaveAttribute("aria-checked", "true");

    await act(async (): Promise<void> => {
      fireEvent.click(
        within(first).getAllByRole("button", { name: "Close" })[0]!,
      );
    });
    await waitFor((): void => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    await act(async (): Promise<void> => {
      (tableProps().cardProps?.buttons?.[0] as CardButtonSchema).onClick();
    });
    const second: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });
    expect(
      within(second)
        .getAllByRole("radio")
        .filter((radio: HTMLElement): boolean => {
          return radio.getAttribute("aria-checked") === "true";
        }),
    ).toEqual([]);
  });

  /*
   * A member who cannot create connections sees why, written out (a
   * tooltip never shows on a touch screen), and a static gallery: the
   * tiles name the products without offering to connect them, and every
   * setup guide is still one click away.
   */
  test("members who cannot create connections get a disabled empty-state button with the reason", (): void => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: NO_CREATE_REASON,
    });
    renderTable([]);

    const emptyState: ReactElement<{
      canCreate: boolean;
      createDisabledReason?: string;
    }> = tableProps().noItemsMessage as ReactElement<{
      canCreate: boolean;
      createDisabledReason?: string;
    }>;
    expect(emptyState.props.canCreate).toBe(false);
    expect(emptyState.props.createDisabledReason).toBe(NO_CREATE_REASON);

    render(<MemoryRouter>{emptyState}</MemoryRouter>);

    const button: HTMLElement = screen.getByTestId(
      `${EMPTY_STATE_ID}-add-connection`,
    );
    expect(button).toBeDisabled();
    fireEvent.click(button);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    const reason: HTMLElement = screen.getByTestId(
      `${EMPTY_STATE_ID}-disabled-reason`,
    );
    expect(reason).toBeVisible();
    expect(reason).toHaveTextContent(NO_CREATE_REASON);

    // Nothing to pick, so the heading no longer asks for a pick.
    expect(
      screen.queryByRole("list", { name: "Pick a product to connect" }),
    ).not.toBeInTheDocument();
    const tiles: HTMLElement = screen.getByRole("list", {
      name: "Supported products",
    });
    expect(within(tiles).getAllByRole("listitem")).toHaveLength(
      EXPECTED_TILES.length,
    );
    expect(within(tiles).queryAllByRole("button")).toEqual([]);
    expect(
      screen.queryByRole("button", { name: /^Connect / }),
    ).not.toBeInTheDocument();
    expect(document.querySelectorAll("[data-provider-tile]")).toHaveLength(0);
    /*
     * The name is plain text now; the guide link's screen-reader prefix
     * repeats it, so the visible name is looked up as the paragraph.
     */
    for (const tile of EXPECTED_TILES) {
      expect(
        within(
          screen.getByTestId(`${EMPTY_STATE_ID}-provider-${tile.provider}`),
        ).getByText(tile.title, { selector: "p" }),
      ).toBeVisible();
    }

    // The guides stay useful to someone who cannot add a connection.
    const guides: Array<HTMLElement> = within(tiles).getAllByRole("link");
    expect(guides).toHaveLength(EXPECTED_TILES.length);
    for (const [index, tile] of EXPECTED_TILES.entries()) {
      expect(guides[index]).toHaveAccessibleName(
        `${tile.title} Setup guide (opens in a new tab)`,
      );
      expect(guides[index]?.getAttribute("href")).toMatch(
        new RegExp(`/docs/integrations/${tile.docsSlug}$`),
      );
    }

    // No connect buttons exist on the tiles; only the disabled Add button and the read-only category filters remain.
    expect(within(tiles).queryAllByRole("button")).toEqual([]);
    expect(
      screen
        .getAllByRole("button")
        .filter((candidate: HTMLElement): boolean => {
          return !(candidate.getAttribute("data-testid") || "").startsWith(
            `${EMPTY_STATE_ID}-category-`,
          );
        }),
    ).toEqual([button]);
    expect(API.post).not.toHaveBeenCalled();
  });

  test("members who cannot create connections see no reason line when the gate gives none", (): void => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({ isAllowed: false });
    renderTable([]);
    renderEmptyState();

    expect(
      screen.getByTestId(`${EMPTY_STATE_ID}-add-connection`),
    ).toBeDisabled();
    expect(
      screen.queryByTestId(`${EMPTY_STATE_ID}-disabled-reason`),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("list", { name: "Supported products" }),
    ).toBeInTheDocument();
  });

  test("members who can create connections see no disabled reason", (): void => {
    renderTable([]);
    renderEmptyState();

    expect(
      screen.getByTestId(`${EMPTY_STATE_ID}-add-connection`),
    ).toBeEnabled();
    expect(
      screen.queryByTestId(`${EMPTY_STATE_ID}-disabled-reason`),
    ).not.toBeInTheDocument();
  });

  /*
   * The help panel used to be two: the framework card's and the retired
   * SecOps card's. Both now live behind the one card's help button.
   */
  test("the help panel is the framework guide followed by the Google SecOps guide", (): void => {
    renderTable([]);

    const help: { title: string; description?: string; markdown: string } =
      tableProps().helpContent as {
        title: string;
        description?: string;
        markdown: string;
      };
    expect(help.title).toBe("How Security Event Connections Work");
    expect(help.markdown).toBe(securityEventConnectionsHelpMarkdown());

    /*
     * In the help dialog's shape (#8889): what a connection is in short,
     * the framework's topics, then the Google SecOps help's own sections as
     * topics after them, with no line drawn between them.
     */
    const googleHelp: string =
      ConnectorProviderHelp[SecurityEventConnectorProvider.GoogleSecOps]!
        .markdown;
    const document: HelpDocument = readHelpDocument(help.markdown);

    expect(document.summary).toMatch(
      /^A connection brings in what one security product finds/,
    );
    expect(
      document.sections.map((section: HelpSection): string => {
        return section.title;
      }),
    ).toEqual([
      "How a Connection Works",
      "Testing and Health",
      "Credentials",
      "How the Google SecOps Connector Works",
      "Reading a Google SecOps Connector's Health",
    ]);
    expect(help.markdown).toContain(getConnectorProviderHelpTopics(googleHelp));
    expect(help.markdown).toContain(
      "\n\n## How the Google SecOps Connector Works\n",
    );
    expect(help.markdown).not.toMatch(/^---$/m);
    expect(help.markdown).toContain(
      "select **Detections** under **Data to import**",
    );
    expect(help.markdown).toContain("row's **Update credentials** action");
    expect(help.markdown).not.toContain("Update Service Account JSON");
    // One section per provider that has help, and only Google has one today.
    expect(connectorProviderHelpEntries()).toHaveLength(1);
  });

  test("shows the catalog title, status and the honest health vocabulary per row", (): void => {
    const imported: SecurityEventConnection = connection({
      _id: "44444444-4444-4444-8444-444444444444",
      name: "Imported Sentinel",
      provider: SecurityEventConnectorProvider.MicrosoftSentinel,
      lastEventIngestedAt: new Date(NOW - 30_000),
    });
    const paused: SecurityEventConnection = connection({
      _id: "55555555-5555-4555-8555-555555555555",
      name: "Paused Splunk",
      provider: SecurityEventConnectorProvider.SplunkEnterpriseSecurity,
      isEnabled: false,
    });
    renderTable([connection(), imported, paused, googleConnection()]);

    expect(row("Acme Okta")).toHaveTextContent("Okta System Log");
    expect(row("Acme Okta")).toHaveTextContent("Enabled");
    expect(row("Acme Okta")).toHaveTextContent(CONNECTOR_HEALTH_NO_EVENTS_YET);
    expect(row("Acme Okta")).not.toHaveTextContent(CONNECTOR_HEALTH_SUCCEEDED);

    expect(row("Imported Sentinel")).toHaveTextContent("Microsoft Sentinel");
    expect(row("Imported Sentinel")).toHaveTextContent(
      CONNECTOR_HEALTH_SUCCEEDED,
    );

    expect(row("Paused Splunk")).toHaveTextContent(
      "Splunk Enterprise Security",
    );
    expect(row("Paused Splunk")).toHaveTextContent("Disabled");
    expect(row("Paused Splunk")).toHaveTextContent("Schedule paused");

    // A Google row is judged by the same rule: no import yet is not success.
    expect(row("Customer SecOps")).toHaveTextContent("Google SecOps");
    expect(row("Customer SecOps")).toHaveTextContent(
      CONNECTOR_HEALTH_NO_EVENTS_YET,
    );
  });

  /*
   * More alerts came at once than one poll opens cases for (#17771): their
   * row says how many wait and since when, under its health.
   */
  test("a product's threats that wait to open their cases are told under its health", (): void => {
    const lastPollResult: JSONObject = {
      ...(pollResult() as unknown as JSONObject),
      waitingForCase: {
        count: 1,
        since: "2026-09-10T11:58:00.000Z",
        leftOut: 0,
      },
    };

    renderTable([
      connection({ lastPollResult }),
      connection({
        _id: "55555555-5555-4555-8555-555555555555",
        name: "Paused Okta",
        isEnabled: false,
        lastPollResult,
      }),
      googleConnection(),
    ]);

    expect(
      within(row("Acme Okta")).getByTestId(THREATS_WAITING_TEST_ID),
    ).toHaveTextContent(
      /^1 threat waits to open its case\. It came 2 minutes ago\.$/,
    );
    expect(row("Acme Okta")).toHaveTextContent(CONNECTOR_HEALTH_NO_EVENTS_YET);

    // A paused product, and one of which none waits, say nothing of it.
    for (const name of ["Paused Okta", "Customer SecOps"]) {
      expect(
        within(row(name)).queryByTestId(THREATS_WAITING_TEST_ID),
      ).toBeNull();
    }
  });

  /*
   * Official logos audit: each row's product reads beside that product's
   * official mark, decorative since the product's name is written beside
   * it. UI review of the one-colour marks: on its tile, as each SIEM's
   * mark is in Send to your SIEM right under this table - the two tables
   * drew their marks two ways on one page, bare here and on tiles there.
   */
  test("each row's product shows its official mark on its tile beside its name", (): void => {
    renderTable([
      connection(),
      connection({
        _id: "66666666-6666-4666-8666-666666666666",
        name: "Acme Splunk",
        provider: SecurityEventConnectorProvider.SplunkEnterpriseSecurity,
      }),
      googleConnection(),
    ]);

    for (const [name, logo] of [
      ["Acme Okta", "okta"],
      ["Acme Splunk", "splunk"],
      ["Customer SecOps", "google-security-operations"],
    ]) {
      const mark: Element | null = row(name!).querySelector(
        "[data-provider-logo]",
      );

      expect({ name, logo: mark?.getAttribute("data-provider-logo") }).toEqual({
        name,
        logo,
      });
      expect(mark).toHaveAttribute("aria-hidden", "true");
      // On the tile every connection list draws a product's mark on.
      expect(classesOf(mark!)).toEqual(
        expect.arrayContaining([
          ...PROVIDER_LOGO_TILE_CLASS_NAME.split(" "),
          ...getProviderLogoTileSizeClassName(CONNECTION_ROW_MARK_SIZE).split(
            " ",
          ),
          PROVIDER_LOGO_COLOR_CLASS_NAME,
        ]),
      );
    }
  });

  /*
   * Splunk's logo is its wordmark, half as wide again as the square marks:
   * drawn bare, "Splunk Enterprise Security" started further from the
   * column's edge than the other products' names. On tiles of one size,
   * every name starts at one place, whatever the mark's shape - and as far
   * from its tile as a SIEM's name in Send to your SIEM.
   */
  test("every product's mark takes one tile, the same size as a SIEM's, so the names line up", (): void => {
    expect(CONNECTION_ROW_MARK_SIZE).toBe(32);

    renderTable([
      connection(),
      connection({
        _id: "66666666-6666-4666-8666-666666666666",
        name: "Acme Splunk",
        provider: SecurityEventConnectorProvider.SplunkEnterpriseSecurity,
      }),
    ]);

    const tiles: Array<Element> = ["Acme Okta", "Acme Splunk"].map(
      (name: string): Element => {
        const tile: Element = row(name).querySelector("[data-provider-logo]")!;

        // The name comes right after the tile, so it starts where the others do.
        expect(tile.nextElementSibling).toHaveTextContent(
          name === "Acme Splunk" ? "Splunk Enterprise Security" : "Okta",
        );
        // Level with the name's first line, as a SIEM's tile is.
        expect(tile).toHaveClass("mt-0.5", "h-8", "w-8");
        expect(tile.parentElement).toHaveClass("flex", "items-start", "gap-3");
        return tile;
      },
    );

    // One footprint for a square mark and a wordmark alike.
    expect(classesOf(tiles[0]!).sort()).toEqual(classesOf(tiles[1]!).sort());
    // The wordmark still reads as wide as its shape needs inside the tile.
    expect(
      Number(getDrawnMark(tiles[1]!)!.getAttribute("width")),
    ).toBeGreaterThan(Number(getDrawnMark(tiles[0]!)!.getAttribute("width")));
    expect(
      Number(getDrawnMark(tiles[1]!)!.getAttribute("width")),
    ).toBeLessThanOrEqual(24);
  });

  /*
   * The retired SecOps table had a Scope column. "Alerts only" is still
   * visible at a glance, under the provider name, for a provider whose
   * records have an alerting distinction, and absent for every other one.
   */
  test("a Google SecOps row shows its provider and its Data to import choice under its name", (): void => {
    renderTable([
      googleConnection({ alertingOnly: true }),
      googleConnection({
        _id: "66666666-6666-4666-8666-666666666666",
        name: "All detections",
        alertingOnly: false,
      }),
      connection(),
    ]);

    const alertsOnly: HTMLElement = within(row("Customer SecOps")).getByTestId(
      "security-event-connection-provider",
    );
    expect(alertsOnly).toHaveTextContent("Google SecOps · Alerts only");
    expect(alertsOnly).toHaveClass("text-xs", "text-gray-500");
    // Under the name, in the same cell.
    expect(alertsOnly.parentElement).toHaveTextContent(
      "Customer SecOpsGoogle SecOps · Alerts only",
    );

    expect(
      within(row("All detections")).getByTestId(
        "security-event-connection-provider",
      ),
    ).toHaveTextContent("Google SecOps · Alerts and detections");
    expect(row("All detections")).not.toHaveTextContent("Alerts only");

    expect(
      within(row("Acme Okta")).getByTestId(
        "security-event-connection-provider",
      ),
    ).toHaveTextContent("Okta System Log");
    expect(row("Acme Okta")).not.toHaveTextContent("Alerts only");
    expect(row("Acme Okta")).not.toHaveTextContent("Alerts and detections");
  });

  test("the provider under a name is in the reader's words where they have them", (): void => {
    const words: Record<string, string> = {
      "Okta System Log": "Okta-Systemprotokoll",
      "Alerts only": "Nur Warnungen",
    };
    const translator: Translator = createTranslator(
      (text: string): string | undefined => {
        return words[text];
      },
      "de",
    );

    expect(
      getConnectionProviderDetailParts(
        { provider: SecurityEventConnectorProvider.OktaSystemLog },
        translator,
      ),
    ).toEqual(["Okta-Systemprotokoll"]);
    expect(
      getConnectionProviderDetailParts(
        {
          provider: SecurityEventConnectorProvider.GoogleSecOps,
          alertingOnly: true,
        },
        translator,
      ),
    ).toEqual(["Google SecOps", "Nur Warnungen"]);
  });

  /*
   * A row used to be a strip of six outlined buttons. It is now one button
   * and a ⋯ menu: the error when there is one to read, otherwise Test
   * connection, with every other action in the menu in the order the table
   * lists them. Nothing here is destructive, so the menu has no red tail.
   */
  test.each([
    { layout: "desktop", isMobile: false },
    { layout: "mobile", isMobile: true },
  ])(
    "$layout rows show one action as a button and the rest in a ⋯ menu",
    ({ isMobile }: { isMobile: boolean }): void => {
      mockIsMobile = isMobile;
      renderTable([
        connection(),
        connection({
          _id: "44444444-4444-4444-8444-444444444444",
          name: "Failing Okta",
          lastError: "Okta System Log request failed (HTTP 401)",
        }),
      ]);

      const healthy: HTMLElement = within(row()).getByTestId("row-actions");
      expect(within(healthy).getAllByRole("button")).toEqual([
        within(healthy).getByRole("button", { name: "Test connection" }),
        within(healthy).getByRole("button", { name: "More actions" }),
      ]);
      const healthyMenu: HTMLElement = openRowMenu(row());
      expect(menuItemTitles(healthyMenu)).toEqual([
        "Run now",
        "Diagnostics",
        "Edit",
        "Update credentials",
      ]);
      fireEvent.keyDown(
        within(healthyMenu).getByRole("menuitem", { name: "Run now" }),
        { key: "Escape" },
      );
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();

      const failing: HTMLElement = within(row("Failing Okta")).getByTestId(
        "row-actions",
      );
      expect(within(failing).getAllByRole("button")).toEqual([
        within(failing).getByRole("button", { name: "View Error" }),
        within(failing).getByRole("button", { name: "More actions" }),
      ]);
      expect(menuItemTitles(openRowMenu(row("Failing Okta")))).toEqual([
        "Test connection",
        "Run now",
        "Diagnostics",
        "Edit",
        "Update credentials",
      ]);
      // Opening a menu is not running anything in it.
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(API.post).not.toHaveBeenCalled();
    },
  );

  test("read-only members keep View Error and Diagnostics while every write action is locked", (): void => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: NO_UPDATE_REASON,
    });
    renderTable([
      connection({ lastError: "Okta System Log request failed (HTTP 401)" }),
    ]);

    // The error is the row's one button, and reading it needs no permission.
    const current: HTMLElement = row();
    expect(
      within(current).getByRole("button", { name: "View Error" }),
    ).toBeEnabled();

    const menu: HTMLElement = openRowMenu(current);
    for (const title of WRITE_ACTIONS) {
      const item: HTMLElement = within(menu).getByRole("menuitem", {
        name: title,
      });
      expectLockedMenuItem(item, NO_UPDATE_REASON);
      // Locked is inert: picking it opens nothing and sends nothing.
      fireEvent.click(item);
    }
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(
      within(menu).getByRole("menuitem", { name: "Diagnostics" }),
    ).toBeEnabled();

    const button: CardButtonSchema = tableProps().cardProps
      ?.buttons?.[0] as CardButtonSchema;
    expect(button.disabled).toBe(true);
    expect(button.tooltip).toBe(NO_UPDATE_REASON);
    expect(API.post).not.toHaveBeenCalled();
  });

  test("View Error appears only for rows with an error and opens the full message", (): void => {
    renderTable([
      connection({ lastError: "Okta System Log request failed (HTTP 401)" }),
      connection({
        _id: "44444444-4444-4444-8444-444444444444",
        name: "Healthy",
      }),
    ]);

    expect(
      within(row("Healthy")).queryByRole("button", { name: "View Error" }),
    ).not.toBeInTheDocument();
    fireEvent.click(within(row()).getByRole("button", { name: "View Error" }));
    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Last Error",
    });
    expect(
      within(dialog).getByLabelText("Full error message").textContent,
    ).toBe("Okta System Log request failed (HTTP 401)");
  });

  test("Test connection posts the connection id to the synchronous test route and shows the checklist", async (): Promise<void> => {
    renderTable([connection()]);

    fireEvent.click(
      within(row()).getByRole("button", { name: "Test connection" }),
    );

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Test connection: Acme Okta",
    });
    expect(
      await within(dialog).findByText("Passed with warnings"),
    ).toBeVisible();
    expect(dialog).toHaveTextContent("Access to Okta System Log");
    expect(dialog).toHaveTextContent("What is available to import");

    expect(API.post).toHaveBeenCalledTimes(1);
    expect(postCall()["data"]).toEqual({ connectionId: CONNECTION_ID });
    expect(postCall()["headers"]).toEqual({
      "project-id": PROJECT_ID.toString(),
    });
    const destination: globalThis.URL = new globalThis.URL(
      String(postCall()["url"]),
    );
    expect(destination.pathname).toMatch(/\/security-event-connection\/test$/);
    expect(Array.from(destination.searchParams.keys()).sort()).toEqual([]);
  });

  /*
   * Ported from the retired Google SecOps page: a Google row's test is the
   * same synchronous checklist, now through the shared route.
   */
  test("a Google SecOps row tests synchronously through the shared test route", async (): Promise<void> => {
    jest
      .mocked(API.post)
      .mockResolvedValue(
        new HTTPResponse(
          200,
          report("google-secops") as unknown as JSONObject,
          {},
        ),
      );
    renderTable([googleConnection()]);

    fireEvent.click(
      within(row("Customer SecOps")).getByRole("button", {
        name: "Test connection",
      }),
    );
    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Test connection: Customer SecOps",
    });
    expect(
      await within(dialog).findByText("Passed with warnings"),
    ).toBeVisible();
    expect(dialog).toHaveTextContent("Access to Google SecOps");
    expect(API.post).toHaveBeenCalledTimes(1);
    expect(postCall()["data"]).toEqual({ connectionId: GOOGLE_ID });
    expect(new globalThis.URL(String(postCall()["url"])).pathname).toMatch(
      /\/security-event-connection\/test$/,
    );
  });

  test("Run now opens diagnostics and queues a poll for that connection", async (): Promise<void> => {
    jest
      .mocked(API.post)
      .mockResolvedValue(
        new HTTPResponse(
          200,
          { runId: "66666666-6666-4666-8666-666666666666" },
          {},
        ),
      );
    renderTable([connection()]);

    clickRowMenuItem(row(), "Run now");

    expect(
      await screen.findByRole("dialog", {
        name: "Connection diagnostics: Acme Okta",
      }),
    ).toBeVisible();
    await waitFor((): void => {
      expect(API.post).toHaveBeenCalledTimes(1);
    });
    expect(postCall()["data"]).toEqual({ type: "poll" });
    expect(new globalThis.URL(String(postCall()["url"])).pathname).toMatch(
      new RegExp(`/security-event-connection/${CONNECTION_ID}/run$`),
    );
    // The diagnostics modal never selects the write-only secrets column.
    expect(
      jest.mocked(ModelAPI.getItem).mock.calls[0]?.[0].select,
    ).not.toHaveProperty("secrets");
  });

  test("Diagnostics shows the same health wording and UTC times with a local-time title", async (): Promise<void> => {
    renderTable([connection()]);

    clickRowMenuItem(row(), "Diagnostics");

    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Connection diagnostics: Acme Okta",
    });
    expect(
      within(dialog).getByRole("region", { name: "Scheduled polling" }),
    ).toHaveTextContent(CONNECTOR_HEALTH_NO_EVENTS_YET);
    const lastAttempt: HTMLElement = within(dialog).getAllByText(
      "2026-09-10 11:59:00 UTC",
    )[0] as HTMLElement;
    expect(lastAttempt.getAttribute("title")).toMatch(/^Local time: /);
    expect(API.post).not.toHaveBeenCalled();
  });

  test("Diagnostics for a Google SecOps row speaks in detections and Data to import", async (): Promise<void> => {
    jest
      .mocked(ModelAPI.getItem)
      .mockResolvedValue(googleConnection({ alertingOnly: false }));
    renderTable([googleConnection({ alertingOnly: false })]);

    clickRowMenuItem(row("Customer SecOps"), "Diagnostics");
    const dialog: HTMLElement = await screen.findByRole("dialog", {
      name: "Connection diagnostics: Customer SecOps",
    });
    const scheduled: HTMLElement = within(dialog).getByRole("region", {
      name: "Scheduled polling",
    });
    expect(within(scheduled).getByText("Data to import")).toBeVisible();
    expect(within(scheduled).getByText("Alerts and detections")).toBeVisible();
    expect(
      within(dialog).getByRole("button", { name: "Preview detections" }),
    ).toBeVisible();
    expect(
      within(dialog).queryByRole("button", { name: "Preview records" }),
    ).not.toBeInTheDocument();
  });

  /*
   * stale-report-after-failed-rerun: Diagnostics kept the previous
   * checklist when a later Test connection request failed.
   *
   * Three ways a re-run fails. The test route refuses in its own words, as
   * a 400 (SecurityEventConnectionAPI's BadDataException), and the server
   * fails in its own words, as a 500: the dialog says them. A 502 is never
   * the API's - the route answers none - but a gateway's page for a server
   * it could not reach, so the dialog says the server did not answer
   * (API.getFriendlyMessage, #8413). This test used to answer the re-run
   * with a 502 carrying a sentence, and expected the sentence (#11505).
   */
  test.each([
    {
      answer: "a refusal in the API's own words",
      status: 400,
      body: { message: "The connection no longer exists." },
      says: "The connection no longer exists.",
    },
    {
      answer: "the server's own failure",
      status: 500,
      body: { message: "The API could not reach Okta." },
      says: "The API could not reach Okta.",
    },
    {
      answer: "a gateway's 502",
      status: 502,
      body: {},
      says: "The OneUptime server did not answer.",
    },
  ])(
    "Diagnostics Test connection clears the previous checklist when a re-run fails: $answer",
    async (failure: {
      answer: string;
      status: number;
      body: JSONObject;
      says: string;
    }): Promise<void> => {
      renderTable([connection()]);

      clickRowMenuItem(row(), "Diagnostics");
      const dialog: HTMLElement = await screen.findByRole("dialog", {
        name: "Connection diagnostics: Acme Okta",
      });
      const checks: HTMLElement = within(dialog).getByRole("region", {
        name: "On-demand checks",
      });

      fireEvent.click(
        within(checks).getByRole("button", { name: "Test connection" }),
      );
      expect(
        await within(checks).findByText("Passed with warnings"),
      ).toBeVisible();

      jest
        .mocked(API.post)
        .mockResolvedValue(
          new HTTPErrorResponse(failure.status, failure.body, {}),
        );
      fireEvent.click(
        within(checks).getByRole("button", { name: "Test connection" }),
      );

      await waitFor(() => {
        expect(checks.textContent).toContain(failure.says);
      });
      expect(
        within(checks).queryByText("Passed with warnings"),
      ).not.toBeInTheDocument();
      expect(
        within(checks).queryByRole("region", {
          name: "Connection test report",
        }),
      ).not.toBeInTheDocument();
    },
  );

  test("Edit and Update credentials open the form modal in the matching mode", async (): Promise<void> => {
    renderTable([connection()]);

    clickRowMenuItem(row(), "Edit");
    const edit: HTMLElement = await screen.findByRole("dialog", {
      name: "Edit connection: Acme Okta",
    });
    expect(within(edit).getByLabelText(/^Okta organization URL/)).toHaveValue(
      "https://acme.okta.com",
    );
    fireEvent.click(within(edit).getAllByRole("button", { name: "Close" })[0]!);
    await waitFor((): void => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    // The menu closed behind the first pick; the second opens it again.
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    clickRowMenuItem(row(), "Update credentials");
    const credentials: HTMLElement = await screen.findByRole("dialog", {
      name: "Update credentials: Acme Okta",
    });
    expect(within(credentials).getByLabelText(/^API token/)).toHaveAttribute(
      "placeholder",
      "Unchanged",
    );
    expect(
      within(credentials).queryByLabelText(/^Okta organization URL/),
    ).not.toBeInTheDocument();
  });
});

/*
 * A SECURITY CASE'S STEP LINKS TO A CONNECTION (#11376): the Google
 * Workspace line "add the scope ... to the domain-wide delegation of the
 * Google Workspace connection under Security Events > Connections" links
 * here with ?connection=<id>, and the connection's form opens to edit it,
 * as Cloud > Connect opens an AWS connection's (#11039) - for someone who
 * may change it, with what the form edits and never a credential. Anyone
 * else sees the list. Closing the form forgets the link.
 */
describe("a link that names a connection", () => {
  const WORKSPACE_ID: string = "9a7e6c5d-0000-4000-8000-0000000060a1";
  const PAGE: string = `/dashboard/${PROJECT_ID.toString()}/security-events/connections`;

  function workspaceConnection(): SecurityEventConnection {
    return connection({
      _id: WORKSPACE_ID,
      name: "Acme Google Workspace",
      provider: SecurityEventConnectorProvider.GoogleWorkspace,
      config: { adminEmail: "admin@acme.com" },
      alertingOnly: false,
      caseMinimumSeverity: "Critical",
    });
  }

  function openAt(search: string): void {
    window.history.pushState({}, "", `${PAGE}${search}`);
  }

  function dialogStep(dialog: HTMLElement): string {
    return (
      within(dialog)
        .getByRole("navigation", { name: "Progress" })
        .querySelector('[aria-current="step"]')?.textContent || ""
    );
  }

  async function next(dialog: HTMLElement): Promise<void> {
    await act(async (): Promise<void> => {
      fireEvent.click(within(dialog).getByRole("button", { name: "Next" }));
    });
  }

  beforeEach((): void => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    mockRows.clear();
    mockTableProps.clear();
    mockIsMobile = false;
    mockTransport();
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(workspaceConnection());
  });

  afterEach((): void => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
    window.history.pushState({}, "", "/");
  });

  test("opens the connection's form to edit it, read with what the form edits - never a credential", async (): Promise<void> => {
    openAt(`?connection=${WORKSPACE_ID}`);
    renderTable([connection()]);

    const edit: HTMLElement = await screen.findByRole("dialog", {
      name: "Edit connection: Acme Google Workspace",
    });

    expect(within(edit).getByLabelText(/^Administrator email/)).toHaveValue(
      "admin@acme.com",
    );
    expect(jest.mocked(ModelAPI.getItem).mock.calls).toHaveLength(1);

    const read: JSONObject = jest.mocked(ModelAPI.getItem).mock
      .calls[0]![0] as unknown as JSONObject;

    expect((read["id"] as ObjectID).toString()).toBe(WORKSPACE_ID);
    expect(read["select"]).toEqual(SECURITY_EVENT_CONNECTION_FORM_SELECT);
    expect(read["select"]).not.toHaveProperty("secrets");
  });

  test("the form keeps the connection's threshold for opening cases: Critical stays Critical", async (): Promise<void> => {
    openAt(`?connection=${WORKSPACE_ID}`);
    renderTable([]);

    const edit: HTMLElement = await screen.findByRole("dialog", {
      name: "Edit connection: Acme Google Workspace",
    });

    await next(edit);
    expect(dialogStep(edit)).toBe("Credentials");
    await next(edit);
    expect(dialogStep(edit)).toBe("Polling");
    expect(
      within(edit).getByRole("combobox", { name: /^Open Cases From/ }),
    ).toBeInTheDocument();
    expect(edit).toHaveTextContent("Critical only");
    expect(edit).not.toHaveTextContent("Never - import as events only");
  });

  test("closing the form forgets the link: a refresh opens nothing", async (): Promise<void> => {
    openAt(`?connection=${WORKSPACE_ID}&tab=1`);
    renderTable([]);

    const edit: HTMLElement = await screen.findByRole("dialog", {
      name: "Edit connection: Acme Google Workspace",
    });

    await closeDialog(edit);

    expect(window.location.search).toBe("?tab=1");
  });

  /*
   * #11553: someone who may only see connections - a Security Member -
   * got the whole list, with nothing to say which connection the case
   * meant. Now the list is on that one connection, named, read-only.
   */
  test("someone who may only see connections sees the list on that one connection, named: its name alone is read, and no form opens", async (): Promise<void> => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: NO_UPDATE_REASON,
    });
    openAt(`?connection=${WORKSPACE_ID}`);
    renderTable([workspaceConnection()]);

    // On it from the first render, never every connection first.
    expect((tableProps().query as unknown as JSONObject)["_id"]).toBe(
      WORKSPACE_ID,
    );

    const notice: HTMLElement = await screen.findByTestId(
      "security-event-connections-linked-connection",
    );

    expect(notice).toHaveTextContent(
      "Showing Acme Google Workspace, the connection a security case links to.",
    );
    expect(notice).toHaveTextContent("Show all connections");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(row("Acme Google Workspace")).toBeInTheDocument();
    expect(jest.mocked(ModelAPI.getItem).mock.calls).toHaveLength(1);

    const read: JSONObject = jest.mocked(ModelAPI.getItem).mock
      .calls[0]![0] as unknown as JSONObject;

    expect((read["id"] as ObjectID).toString()).toBe(WORKSPACE_ID);
    // Its name, never what the form edits nor a credential.
    expect(read["select"]).toEqual({ _id: true, name: true });
  });

  test("a link that writes the id in capitals names the same connection", async (): Promise<void> => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: NO_UPDATE_REASON,
    });
    openAt(`?connection=${WORKSPACE_ID.toUpperCase()}`);
    renderTable([workspaceConnection()]);

    expect(
      await screen.findByTestId("security-event-connections-linked-connection"),
    ).toHaveTextContent("Showing Acme Google Workspace");
    expect((tableProps().query as unknown as JSONObject)["_id"]).toBe(
      WORKSPACE_ID.toUpperCase(),
    );
  });

  test("Show all connections lists every connection and forgets the link: a refresh opens the whole list", async (): Promise<void> => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: NO_UPDATE_REASON,
    });
    openAt(`?connection=${WORKSPACE_ID}&tab=1`);
    renderTable([workspaceConnection()]);

    const notice: HTMLElement = await screen.findByTestId(
      "security-event-connections-linked-connection",
    );

    await act(async (): Promise<void> => {
      fireEvent.click(within(notice).getByRole("button"));
    });

    expect(
      screen.queryByTestId("security-event-connections-linked-connection"),
    ).not.toBeInTheDocument();
    expect(tableProps().query as unknown as JSONObject).not.toHaveProperty(
      "_id",
    );
    expect(window.location.search).toBe("?tab=1");
  });

  test("someone who may only see connections, following a link to one gone since or another project's, sees every connection", async (): Promise<void> => {
    jest.spyOn(PermissionGate, "check").mockReturnValue({
      isAllowed: false,
      disabledReason: NO_UPDATE_REASON,
    });
    jest.spyOn(ModelAPI, "getItem").mockRejectedValue(new Error("Not found"));
    openAt(`?connection=${WORKSPACE_ID}`);
    renderTable([connection()]);

    await act(async (): Promise<void> => {
      await Promise.resolve();
    });

    await waitFor((): void => {
      expect(tableProps().query as unknown as JSONObject).not.toHaveProperty(
        "_id",
      );
    });
    expect(
      screen.queryByTestId("security-event-connections-linked-connection"),
    ).not.toBeInTheDocument();
    expect(row()).toBeInTheDocument();
  });

  test("someone who may change connections gets the form, never a list filtered to it", async (): Promise<void> => {
    openAt(`?connection=${WORKSPACE_ID}`);
    renderTable([connection()]);

    await screen.findByRole("dialog", {
      name: "Edit connection: Acme Google Workspace",
    });

    expect(tableProps().query as unknown as JSONObject).not.toHaveProperty(
      "_id",
    );
    expect(
      screen.queryByTestId("security-event-connections-linked-connection"),
    ).not.toBeInTheDocument();
  });

  test("a connection gone since, or another project's, opens nothing; nor does anything but an id", async (): Promise<void> => {
    jest.spyOn(ModelAPI, "getItem").mockRejectedValue(new Error("Not found"));
    openAt(`?connection=${WORKSPACE_ID}`);
    renderTable([]);

    await act(async (): Promise<void> => {
      await Promise.resolve();
    });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    cleanup();

    jest.mocked(ModelAPI.getItem).mockClear();
    for (const search of ["?connection=../../admin", "?connection=", ""]) {
      openAt(search);
      renderTable([]);

      await act(async (): Promise<void> => {
        await Promise.resolve();
      });

      expect({
        search,
        read: jest.mocked(ModelAPI.getItem).mock.calls,
      }).toEqual({ search, read: [] });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      cleanup();
    }
  });

  test("the rows read what Edit shows: a connection's threshold for opening cases, found along the way", (): void => {
    renderTable([connection()]);

    // Without it, Edit showed one that opens cases from High alerts as "Never", and saved it so.
    expect(tableProps().selectMoreFields).toEqual(
      expect.objectContaining({ caseMinimumSeverity: true }),
    );
    expect(SECURITY_EVENT_CONNECTION_FORM_SELECT).toEqual(
      expect.objectContaining({
        caseMinimumSeverity: true,
        config: true,
        alertingOnly: true,
        pollIntervalInMinutes: true,
      }),
    );
  });
});

/*
 * Security Events > Connections used to render this table above a second,
 * Google-only table. It is now the reseller gate in front of three cards:
 * your logs, this table of security tools, and the SIEMs OneUptime sends
 * to - where a Google SecOps connection is still one row like any other.
 */
describe("Security Events > Connections page", () => {
  beforeEach((): void => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    mockRows.clear();
    mockTableProps.clear();
    mockIsMobile = false;
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  function renderPage(project: Project | null): void {
    render(
      <MemoryRouter>
        <SecurityEventsConnectionsPage
          pageRoute={new Route("/dashboard/security-events/connections")}
          currentProject={project}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  }

  function project(enableTelemetryFeatures?: boolean): Project {
    const value: Project = new Project();
    value.id = PROJECT_ID;
    if (enableTelemetryFeatures !== undefined) {
      const reseller: Reseller = new Reseller();
      reseller.enableTelemetryFeatures = enableTelemetryFeatures;
      value.reseller = reseller;
    }
    return value;
  }

  test("renders one table, where a Google SecOps connection is a row like any other", async (): Promise<void> => {
    mockRows.set("SecurityEventConnection", [connection(), googleConnection()]);
    await act(async (): Promise<void> => {
      renderPage(project());
    });

    expect(
      screen.getAllByRole("table").map((table: HTMLElement): string | null => {
        return table.getAttribute("aria-label");
      }),
    ).toEqual(["Your security tools", "Send to your SIEM"]);
    expect(Array.from(mockTableProps.keys())).toEqual([
      "SecurityEventConnection",
      "SecurityEventDestination",
    ]);
    // Your logs comes first, above both tables.
    expect(
      screen.getByRole("switch", {
        name: "Find security events in your logs",
      }),
    ).toBeInTheDocument();
    expect(row("Customer SecOps")).toHaveTextContent("Google SecOps");
    expect(row("Acme Okta")).toHaveTextContent("Okta System Log");
    expect(screen.queryByText(RESELLER_MESSAGE)).not.toBeInTheDocument();
  });

  test.each([
    ["a plan that includes telemetry", true],
    ["no reseller plan", undefined],
  ])(
    "shows the table for %s",
    async (_label: string, enabled: boolean | undefined): Promise<void> => {
      await act(async (): Promise<void> => {
        renderPage(project(enabled));
      });

      expect(
        screen.getByRole("table", { name: "Your security tools" }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("table", { name: "Send to your SIEM" }),
      ).toBeInTheDocument();
      expect(screen.queryByText(RESELLER_MESSAGE)).not.toBeInTheDocument();
    },
  );

  test("shows the table while the project is still loading", async (): Promise<void> => {
    await act(async (): Promise<void> => {
      renderPage(null);
    });

    expect(
      screen.getByRole("table", { name: "Your security tools" }),
    ).toBeInTheDocument();
  });

  test("a reseller plan without telemetry shows only the gate message", async (): Promise<void> => {
    mockRows.set("SecurityEventConnection", [googleConnection()]);
    await act(async (): Promise<void> => {
      renderPage(project(false));
    });

    expect(screen.getByText(RESELLER_MESSAGE)).toBeVisible();
    expect(screen.queryAllByRole("table")).toHaveLength(0);
    expect(mockTableProps.size).toBe(0);
    expect(API.post).not.toHaveBeenCalled();
  });
});

/*
 * Ported from the retired GoogleSecOpsConnectionsErrors suite. Last Error
 * used to be a truncated column; the outage behind this page was an error
 * nobody could read. It is now an action that opens the complete message
 * and copies it for support, on both row layouts.
 */
describe("Last Error actions", () => {
  const originalClipboard: PropertyDescriptor | undefined =
    Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const writeText: ReturnType<typeof jest.fn<(text: string) => Promise<void>>> =
    jest.fn<(text: string) => Promise<void>>();

  const LONG_ERROR: string =
    "Google SecOps alerts fetch failed (HTTP 400):\n" +
    "Customer context: café / 日本語 / 🚨\n" +
    JSON.stringify(
      {
        error: {
          message: "Request contains an invalid argument.",
          details: [
            {
              description: "Diagnostic context ".repeat(600),
              field: "instance",
              resolution:
                "Verify the instance resource name in tenant settings.",
              received: "<script>alert('literal error text')</script>",
            },
          ],
        },
      },
      null,
      2,
    );

  function errorConnection(
    name: string,
    error: string | null | undefined,
  ): SecurityEventConnection {
    const value: SecurityEventConnection = googleConnection({
      _id: ObjectID.generate().toString(),
      name,
    });
    if (error !== undefined) {
      // API responses can contain null even though the model field is a string.
      value.lastError = error as string;
    }
    return value;
  }

  function openError(connectionName: string = "Production"): HTMLElement {
    fireEvent.click(
      within(screen.getByTestId(connectionName)).getByRole("button", {
        name: "View Error",
      }),
    );
    act((): void => {
      // Finish the modal's entry animation without relying on wall-clock timing.
      jest.advanceTimersByTime(80);
    });
    return screen.getByRole("dialog", { name: "Last Error" });
  }

  beforeEach((): void => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    mockRows.clear();
    mockTableProps.clear();
    mockIsMobile = false;
    writeText.mockReset();
    writeText.mockResolvedValue();
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  afterAll((): void => {
    if (originalClipboard) {
      Object.defineProperty(navigator, "clipboard", originalClipboard);
    } else {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  test("replaces the Last Error column with an action while still fetching the stored error", (): void => {
    renderTable([errorConnection("Production", LONG_ERROR)]);

    expect(
      screen.queryByRole("columnheader", { name: "Last Error" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("columnheader", { name: "Actions" })).toBeVisible();
    expect(tableProps().selectMoreFields).toEqual(
      expect.objectContaining({ lastError: true }),
    );

    const current: HTMLElement = screen.getByTestId("Production");
    const viewError: HTMLElement = within(current).getByRole("button", {
      name: "View Error",
    });
    expect(viewError).toBeEnabled();
    expect(viewError.closest("td")).toBe(
      current.querySelector("td:last-child"),
    );
    expect(current).not.toHaveTextContent("Google SecOps alerts fetch failed");
    expect(screen.queryByRole("button", { name: "Copy Error" })).toBeNull();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  describe.each([
    { layout: "desktop", isMobile: false },
    { layout: "mobile", isMobile: true },
  ])("$layout rows", ({ isMobile }: { isMobile: boolean }): void => {
    beforeEach((): void => {
      mockIsMobile = isMobile;
    });

    test.each([undefined, null, ""])(
      "shows no error action for a healthy connection with lastError=%s",
      (error: string | null | undefined): void => {
        renderTable([errorConnection("Production", error)]);

        expect(screen.getByTestId("Production")).toBeVisible();
        expect(screen.queryByRole("button", { name: "View Error" })).toBeNull();
        expect(screen.queryByRole("button", { name: "Copy Error" })).toBeNull();
        expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
        expect(writeText).not.toHaveBeenCalled();
      },
    );

    test("opens and copies the complete multiline error, then can reopen after closing", async (): Promise<void> => {
      renderTable([errorConnection("Production", LONG_ERROR)]);

      const dialog: HTMLElement = openError();
      expect(dialog).toHaveTextContent(
        "Copy this message when contacting support. Credentials are redacted.",
      );
      const fullError: HTMLElement =
        within(dialog).getByLabelText("Full error message");
      expect(fullError.textContent).toBe(LONG_ERROR);
      expect(fullError.tagName).toBe("PRE");
      expect(fullError).toHaveAttribute("tabindex", "0");
      expect(dialog.querySelector("script")).toBeNull();

      await act(async (): Promise<void> => {
        fireEvent.click(
          within(dialog).getByRole("button", { name: "Copy Error" }),
        );
      });
      expect(writeText).toHaveBeenCalledTimes(1);
      expect(writeText).toHaveBeenCalledWith(LONG_ERROR);
      expect(within(dialog).getByText("Copied!")).toBeVisible();

      act((): void => {
        jest.advanceTimersByTime(1000);
      });
      expect(
        within(dialog).getByRole("button", { name: "Copy Error" }),
      ).toHaveTextContent("Copy Error");

      fireEvent.click(
        within(dialog).getAllByRole("button", { name: "Close" })[1]!,
      );
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Copy Error" })).toBeNull();
      expect(screen.getByRole("button", { name: "View Error" })).toBeEnabled();

      // A missing action-completion callback leaves this button stuck loading.
      expect(
        within(openError()).getByLabelText("Full error message").textContent,
      ).toBe(LONG_ERROR);
    });

    test.each(["Enter", " "])(
      "copies the full message from the dialog with the %s key",
      async (key: string): Promise<void> => {
        renderTable([errorConnection("Production", LONG_ERROR)]);
        const dialog: HTMLElement = openError();
        await act(async (): Promise<void> => {
          fireEvent.keyDown(
            within(dialog).getByRole("button", { name: "Copy Error" }),
            { key },
          );
        });
        expect(writeText).toHaveBeenCalledTimes(1);
        expect(writeText).toHaveBeenCalledWith(LONG_ERROR);
      },
    );

    test("opens the selected connection's error and leaves healthy rows without the action", async (): Promise<void> => {
      const firstError: string = "First tenant: permission denied";
      const secondError: string = "Second tenant: instance not found";
      renderTable([
        errorConnection("First tenant", firstError),
        errorConnection("Healthy tenant", undefined),
        errorConnection("Second tenant", secondError),
      ]);

      expect(
        screen.getAllByRole("button", { name: "View Error" }),
      ).toHaveLength(2);
      expect(
        within(screen.getByTestId("Healthy tenant")).queryByRole("button", {
          name: "View Error",
        }),
      ).toBeNull();

      const secondDialog: HTMLElement = openError("Second tenant");
      expect(
        within(secondDialog).getByLabelText("Full error message").textContent,
      ).toBe(secondError);
      await act(async (): Promise<void> => {
        fireEvent.click(
          within(secondDialog).getByRole("button", { name: "Copy Error" }),
        );
      });
      expect(writeText).toHaveBeenCalledWith(secondError);
      fireEvent.click(
        within(secondDialog).getAllByRole("button", { name: "Close" })[0]!,
      );

      const firstDialog: HTMLElement = openError("First tenant");
      expect(
        within(firstDialog).getByLabelText("Full error message").textContent,
      ).toBe(firstError);
    });

    test("hides a cleared error after refresh and opens the latest error if the connection fails again", (): void => {
      const current: SecurityEventConnection = errorConnection(
        "Production",
        "Previous failure",
      );
      const view: RenderResult = renderTable([current]);

      openError();
      fireEvent.keyDown(document, { key: "Escape" });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      current.lastError = "";
      view.rerender(tableElement());
      expect(screen.queryByRole("button", { name: "View Error" })).toBeNull();

      current.lastError = "Latest failure after a successful poll";
      view.rerender(tableElement());
      expect(
        within(openError()).getByLabelText("Full error message").textContent,
      ).toBe(current.lastError);
    });

    test("allows read-only members to view and copy errors while update actions remain disabled", async (): Promise<void> => {
      jest.spyOn(PermissionGate, "check").mockReturnValue({
        isAllowed: false,
        disabledReason: NO_UPDATE_REASON,
      });
      const error: string =
        "Google SecOps alerts fetch failed (HTTP 403): permission denied";
      renderTable([errorConnection("Production", error)]);

      const menu: HTMLElement = openRowMenu(screen.getByTestId("Production"));
      for (const title of WRITE_ACTIONS) {
        expectLockedMenuItem(
          within(menu).getByRole("menuitem", { name: title }),
          NO_UPDATE_REASON,
        );
      }
      // Diagnostics is the one item left to focus; Escape leaves from there.
      fireEvent.keyDown(
        within(menu).getByRole("menuitem", { name: "Diagnostics" }),
        { key: "Escape" },
      );
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "View Error" })).toBeEnabled();

      const dialog: HTMLElement = openError();
      expect(
        within(dialog).getByLabelText("Full error message").textContent,
      ).toBe(error);
      await act(async (): Promise<void> => {
        fireEvent.click(
          within(dialog).getByRole("button", { name: "Copy Error" }),
        );
      });
      expect(writeText).toHaveBeenCalledWith(error);
    });
  });
});

/*
 * A window that cannot be read in one poll no longer pins polling (review
 * findings bound-hit-window-never-advances and
 * alerts-view-budget-pins-cursor-forever). The poller records what it did
 * in chunkMinutes, nextChunkMinutes and forcedAdvance; run details must say
 * it plainly, and a forced advance must name the range to import.
 */
describe("run details for a window one poll could not read", () => {
  function run(
    overrides: Partial<SecurityEventConnectionRunResult>,
    type: SecurityEventConnectionRun["type"] = "poll",
  ): SecurityEventConnectionRun {
    const value: SecurityEventConnectionRun = new SecurityEventConnectionRun();
    value._id = "77777777-7777-4777-8777-777777777777";
    value.securityEventConnectionId = new ObjectID(CONNECTION_ID);
    value.type = type;
    value.status = overrides.status || "partial";
    value.startedAt = new Date("2026-09-10T12:00:00Z");
    value.completedAt = new Date("2026-09-10T12:00:05Z");
    value.result = pollResult({
      type: type || "poll",
      provider: SecurityEventConnectorProvider.AwsSecurityHub,
      status: "partial",
      complete: false,
      windowStart: "2026-09-10T11:29:00Z",
      windowEnd: "2026-09-10T12:00:00Z",
      ...overrides,
    }) as unknown as JSONObject;
    return value;
  }

  function renderRun(value: SecurityEventConnectionRun): HTMLElement {
    render(
      <MemoryRouter>
        <SecurityEventConnectionRunDetails run={value} />
      </MemoryRouter>,
    );
    return screen.getByRole("region", { name: "Run details" });
  }

  afterEach((): void => {
    cleanup();
  });

  test("a forced advance is an alert naming the minute to import", (): void => {
    const details: HTMLElement = renderRun(
      run({
        chunkMinutes: 1,
        nextChunkMinutes: 1,
        forcedAdvance: true,
        warnings: [
          "More records were created in the one minute from 2026-09-10T11:59:00.000Z to 2026-09-10T12:00:00.000Z than one poll can read.",
        ],
      }),
    );

    const forcedAdvanceNotice: RegExp = /Polling moved past one minute/;
    const alert: HTMLElement = within(details)
      .getAllByRole("alert")
      .find((element: HTMLElement): boolean => {
        return forcedAdvanceNotice.test(element.textContent || "");
      }) as HTMLElement;
    expect(alert).toBeVisible();
    expect(alert).toHaveTextContent(
      "More findings were created in one minute than one poll can read.",
    );
    expect(alert).toHaveTextContent(
      "use Import this time range under Find historical findings for 2026-09-10 11:59:00 UTC → 2026-09-10 12:00:00 UTC",
    );
    expect(details).toHaveTextContent("Window read by this poll1 minute");
    // The specific notice replaces the generic "did not finish" line.
    expect(details).not.toHaveTextContent("did not finish processing");
    // The poller's own warning is still listed verbatim.
    expect(details).toHaveTextContent(
      "More records were created in the one minute from",
    );
  });

  test("a narrowed window says the next poll reads a shorter window from the same start", (): void => {
    const details: HTMLElement = renderRun(
      run({ chunkMinutes: 1440, nextChunkMinutes: 720 }),
    );

    expect(details).toHaveTextContent("Window read by this poll24 hours");
    expect(details).toHaveTextContent(
      "Next scheduled poll readsUp to 12 hours",
    );
    expect(details).toHaveTextContent(
      "The next scheduled poll reads a window of 12 hours from the same starting point",
    );
    expect(details).not.toHaveTextContent("Polling moved past one minute");
    expect(details).not.toHaveTextContent("moved the cursor to the last");
  });

  test("a resumed window says the cursor moved to the last record read", (): void => {
    const details: HTMLElement = renderRun(
      run({ chunkMinutes: 60, nextChunkMinutes: 60 }),
    );

    expect(details).toHaveTextContent("1 hour, the same length");
    /*
     * One sentence for every connector, looked up whole: "record" rather
     * than each connector's own singular ("finding"), which no other
     * language could glue in.
     */
    expect(details).toHaveTextContent(
      "moved the cursor to the last record it read. The next scheduled poll continues from there with a window of 1 hour.",
    );
    expect(details).not.toHaveTextContent("from the same starting point");
  });

  test("a complete poll widens the next window without any alert", (): void => {
    const details: HTMLElement = renderRun(
      run({
        status: "success",
        complete: true,
        chunkMinutes: 30,
        nextChunkMinutes: 60,
      }),
    );

    expect(details).toHaveTextContent("Next scheduled poll readsUp to 1 hour");
    expect(within(details).queryAllByRole("alert")).toHaveLength(0);
  });

  test("a failed poll keeps its window and raises no volume notice", (): void => {
    const details: HTMLElement = renderRun(
      run({
        status: "failed",
        chunkMinutes: 30,
        nextChunkMinutes: 30,
        error: "AWS Security Hub request failed (HTTP 503)",
      }),
    );

    expect(details).toHaveTextContent(
      "A failed poll does not change the window",
    );
    expect(details).not.toHaveTextContent("moved the cursor to the last");
    // A failure is not a volume signal: no narrowing notice.
    expect(details).not.toHaveTextContent("reads a window of");
    expect(details).not.toHaveTextContent("than one poll can read");
  });

  test("runs without window fields keep the generic notice, with range advice for imports", (): void => {
    const details: HTMLElement = renderRun(run({}, "backfill"));

    expect(details).toHaveTextContent(
      "This run did not finish processing every record in the window. Choose a shorter time range to read the rest",
    );
    expect(
      within(details).queryByTestId("poll-window-progress"),
    ).not.toBeInTheDocument();
  });
});

describe("connection health vocabulary", () => {
  test("a succeeding poll that never imported reads as polling, not success", (): void => {
    const item: SecurityEventConnection = connection();
    expect(connectorHealth(item, NOW)).toBe(CONNECTOR_HEALTH_NO_EVENTS_YET);

    item.lastEventIngestedAt = new Date(NOW - 30_000);
    expect(connectorHealth(item, NOW)).toBe(CONNECTOR_HEALTH_SUCCEEDED);
  });

  test("walks every other state in order of precedence", (): void => {
    const item: SecurityEventConnection = connection({
      lastPolledAt: undefined,
      lastSuccessfulPollAt: undefined,
      lastPollResult: undefined,
      createdAt: new Date(NOW - 60_000),
    });
    expect(connectorHealth(item, NOW)).toBe("Waiting for first poll");
    item.lastPolledAt = new Date(NOW - 60_000);
    expect(connectorHealth(item, NOW)).toBe("Details unavailable");
    item.lastPollResult = pollResult({
      status: "empty",
      windowEnd: "2026-09-10T12:00:00Z",
    }) as unknown as JSONObject;
    expect(connectorHealth(item, NOW)).toBe("No records returned");
    item.lastError = "Permission denied";
    expect(connectorHealth(item, NOW)).toBe("Last poll failed");
    item.lastPolledAt = new Date(NOW - 8 * 60_000);
    expect(connectorHealth(item, NOW)).toBe("Poll overdue");
    item.isEnabled = false;
    expect(connectorHealth(item, NOW)).toBe("Schedule paused");
  });
});

/*
 * An AWS connection that signs in as the server OneUptime runs on keeps no
 * credentials (#14913), so its row offers none to replace.
 */
describe("an AWS connection's row (#14913)", () => {
  const AWS_ID: string = "88888888-8888-4888-8888-888888888888";

  function awsConnection(config: JSONObject): SecurityEventConnection {
    return connection({
      _id: AWS_ID,
      name: "Org Security Hub",
      provider: SecurityEventConnectorProvider.AwsSecurityHub,
      config,
    });
  }

  beforeEach((): void => {
    mockRows.clear();
    mockTableProps.clear();
    mockIsMobile = false;
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.restoreAllMocks();
  });

  test.each([
    ["an access key", { region: "us-east-1", accessKeyId: "AKIASYNTHETIC" }],
    [
      "an access key it says it has",
      {
        region: "us-east-1",
        authMethod: "access-key",
        accessKeyId: "AKIASYNTHETIC",
      },
    ],
  ] as Array<[string, JSONObject]>)(
    "with %s, offers Update credentials",
    (_name: string, config: JSONObject): void => {
      expect(hasConnectionCredentials(awsConnection(config))).toBe(true);
      renderTable([awsConnection(config)]);
      expect(menuItemTitles(openRowMenu(row("Org Security Hub")))).toEqual([
        "Run now",
        "Diagnostics",
        "Edit",
        "Update credentials",
      ]);
    },
  );

  test("as the server, offers no credentials to update", (): void => {
    const config: JSONObject = {
      region: "us-east-1",
      authMethod: "server-identity",
      roleArn: "arn:aws:iam::123456789012:role/OneUptimeSecurityHub",
    };
    expect(hasConnectionCredentials(awsConnection(config))).toBe(false);
    renderTable([awsConnection(config)]);
    expect(menuItemTitles(openRowMenu(row("Org Security Hub")))).toEqual([
      "Run now",
      "Diagnostics",
      "Edit",
    ]);
  });

  test("a product OneUptime does not know any more still offers them", (): void => {
    expect(
      hasConnectionCredentials(
        connection({
          provider: "retired" as SecurityEventConnectorProvider,
          config: {},
        }),
      ),
    ).toBe(true);
  });
});

/*
 * A CrowdSec connection (#11158) is sent its alerts, and never polled: its
 * row says whether alerts arrive, offers Send alerts and View alerts where
 * a polled connection offers Run now and Diagnostics, and draws the quiet
 * dash where a poll's values would be. Made from the table, it opens its
 * Send alerts at once: what comes next is pointing CrowdSec at it.
 */
describe("a CrowdSec connection's row (#11158)", () => {
  const CROWDSEC_ID: string = "66666666-6666-4666-8666-666666666666";
  const NOT_POLLED: string =
    "This connection's alerts are sent to OneUptime, so it is never polled.";

  function crowdsecConnection(
    overrides: SecurityEventConnectionOverrides = {},
  ): SecurityEventConnection {
    return connection({
      _id: CROWDSEC_ID,
      name: "Edge CrowdSec",
      provider: SecurityEventConnectorProvider.CrowdSec,
      config: { blockIndicators: false },
      createdAt: new Date(NOW - 24 * 60 * 60_000),
      lastPolledAt: undefined,
      lastSuccessfulPollAt: undefined,
      lastPollResult: undefined,
      ...overrides,
    });
  }

  beforeAll(async (): Promise<void> => {
    await preloadProviderLogoMarks();
  });

  beforeEach((): void => {
    jest.useFakeTimers();
    jest.setSystemTime(NOW);
    mockRows.clear();
    mockTableProps.clear();
    mockIsMobile = false;
    mockTransport();
  });

  afterEach((): void => {
    cleanup();
    jest.clearAllTimers();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("offers Send alerts and View alerts, never Run now or Diagnostics", (): void => {
    renderTable([crowdsecConnection(), connection()]);

    const actions: HTMLElement = within(row("Edge CrowdSec")).getByTestId(
      "row-actions",
    );
    expect(within(actions).getAllByRole("button")).toEqual([
      within(actions).getByRole("button", { name: "Test connection" }),
      within(actions).getByRole("button", { name: "More actions" }),
    ]);
    expect(menuItemTitles(openRowMenu(row("Edge CrowdSec")))).toEqual([
      "Send alerts",
      "View alerts",
      "Edit",
      "Update credentials",
    ]);
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });

    // A polled connection beside it keeps its own.
    expect(menuItemTitles(openRowMenu(row()))).toEqual([
      "Run now",
      "Diagnostics",
      "Edit",
      "Update credentials",
    ]);
  });

  test("its Health says whether alerts arrive, never that a poll is overdue", (): void => {
    renderTable([
      crowdsecConnection(),
      crowdsecConnection({
        _id: "77777777-7777-4777-8777-777777777777",
        name: "Busy CrowdSec",
        lastEventIngestedAt: new Date(NOW - 3 * 24 * 60 * 60_000),
      }),
      crowdsecConnection({
        _id: "88888888-8888-4888-8888-888888888888",
        name: "Paused CrowdSec",
        isEnabled: false,
      }),
    ]);

    expect(
      within(row("Edge CrowdSec")).getByText("Waiting for alerts"),
    ).toBeVisible();
    expect(
      within(row("Busy CrowdSec")).getByText("Receiving alerts"),
    ).toBeVisible();
    expect(
      within(row("Paused CrowdSec")).getByText("Cases paused"),
    ).toBeVisible();
    expect(screen.queryByText("Poll overdue")).not.toBeInTheDocument();
  });

  test("a poll's values are the quiet dash, saying why", (): void => {
    renderTable([crowdsecConnection()]);

    const dashes: Array<HTMLElement> = within(
      row("Edge CrowdSec"),
    ).getAllByTestId("table-empty-value");

    // Its interval, when it last polled and when it last polled well.
    expect(dashes).toHaveLength(3);

    for (const dash of dashes) {
      expect(dash).toHaveAttribute("title", NOT_POLLED);
      expect(dash).toHaveTextContent("Not polled");
    }
  });

  test("Send alerts opens the notification for this connection", async (): Promise<void> => {
    renderTable([crowdsecConnection()]);

    clickRowMenuItem(row("Edge CrowdSec"), "Send alerts");
    const sendAlerts: HTMLElement = await screen.findByRole("dialog", {
      name: "Send alerts: Edge CrowdSec",
    });

    expect(sendAlerts.textContent).toContain(
      `security-events/v1/ingest?connection=${CROWDSEC_ID}&format=crowdsec`,
    );
    expect(sendAlerts.textContent).toContain(
      "sudo cscli notifications test oneuptime",
    );
  });

  test("View alerts opens Security Events on what the connection received", (): void => {
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});
    renderTable([crowdsecConnection()]);

    clickRowMenuItem(row("Edge CrowdSec"), "View alerts");

    expect(navigate).toHaveBeenCalledTimes(1);
    const to: string = String(
      (navigate.mock.calls[0] as Array<unknown>)[0] as Route,
    );
    expect(to).toContain("security-events");
    expect(decodeURIComponent(to)).toContain(CROWDSEC_ID);
  });

  test("made from the table, it opens its Send alerts at once", async (): Promise<void> => {
    jest
      .spyOn(ModelAPI, "create")
      .mockResolvedValue(
        new HTTPResponse(200, { _id: CROWDSEC_ID } as JSONObject, {}),
      );
    renderTable([]);
    renderEmptyState();

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByRole("button", { name: "Connect CrowdSec" }));
    });
    const add: HTMLElement = await screen.findByRole("dialog", {
      name: "Add connection",
    });

    for (let step: number = 0; step < 3; step++) {
      await act(async (): Promise<void> => {
        fireEvent.click(within(add).getByRole("button", { name: "Next" }));
      });
    }

    fireEvent.change(within(add).getByLabelText(/^Name/), {
      target: { value: "Edge CrowdSec" },
    });
    await act(async (): Promise<void> => {
      fireEvent.click(
        within(add).getByRole("button", { name: "Create connection" }),
      );
    });

    expect(
      await screen.findByRole("dialog", {
        name: "Send alerts: Edge CrowdSec",
      }),
    ).toBeVisible();
    expect(
      screen.queryByRole("dialog", { name: "Add connection" }),
    ).not.toBeInTheDocument();
  });
});

describe("the health of a connection that is sent its alerts", () => {
  test("says whether they arrive, however long ago the last one did, and that cases pause when it is off", (): void => {
    const item: SecurityEventConnection = connection({
      provider: SecurityEventConnectorProvider.CrowdSec,
      lastPolledAt: undefined,
      lastSuccessfulPollAt: undefined,
      lastPollResult: undefined,
      createdAt: new Date(NOW - 7 * 24 * 60 * 60_000),
    });

    expect(connectorHealth(item, NOW)).toBe(
      CONNECTOR_HEALTH_WAITING_FOR_ALERTS,
    );
    expect(connectorHealthTone(CONNECTOR_HEALTH_WAITING_FOR_ALERTS)).toBe(
      "neutral",
    );

    item.lastEventIngestedAt = new Date(NOW - 5 * 24 * 60 * 60_000);
    expect(connectorHealth(item, NOW)).toBe(CONNECTOR_HEALTH_RECEIVING_ALERTS);
    expect(connectorHealthTone(CONNECTOR_HEALTH_RECEIVING_ALERTS)).toBe("good");

    // An error a poll would have written says nothing of alerts sent.
    item.lastError = "Permission denied";
    expect(connectorHealth(item, NOW)).toBe(CONNECTOR_HEALTH_RECEIVING_ALERTS);

    item.isEnabled = false;
    expect(connectorHealth(item, NOW)).toBe(CONNECTOR_HEALTH_CASES_PAUSED);
    expect(connectorHealthTone(CONNECTOR_HEALTH_CASES_PAUSED)).toBe("neutral");
  });

  test("each state says what it means under the pointer", (): void => {
    expect(connectorHealthTooltip(CONNECTOR_HEALTH_WAITING_FOR_ALERTS)).toBe(
      "No alert has arrived through this connection yet. Send alerts says how to send them, and how to send a test alert.",
    );
    expect(connectorHealthTooltip(CONNECTOR_HEALTH_RECEIVING_ALERTS)).toBe(
      "Alerts arrive as the product raises them. Last Event Imported says when the latest one did.",
    );
    expect(connectorHealthTooltip(CONNECTOR_HEALTH_CASES_PAUSED)).toBe(
      "The connection is disabled: the alerts it receives are kept as events, and open no cases.",
    );
  });
});
