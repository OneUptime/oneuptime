import "@testing-library/jest-dom";
import {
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
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * AN ON-CALL RUN'S OWN PAGE OPENS WITH WHAT IT WAS ABOUT (#16336).
 *
 * The page was the run's timeline alone. A person who followed a link to it
 * read who was paged and when, and had to go and find the run in the logs to
 * learn which incident it was about and which policy had paged them. A card
 * above the timeline says it now, in the pieces the run's row in the logs is
 * drawn from (OnCallRunFacts.test.tsx).
 *
 * The real pages are driven here - both addresses a run has, under On-Call >
 * Execution Logs and under its policy - with the API's answer and the
 * timeline's table stood in for. The card asks for everything it draws in
 * one read, waits and fails in the card's own way, and is read again
 * whenever the timeline under it is: a run moves on while its page is open.
 */

const getItemMock: MockFunction = getJestMockFunction();
const modelTableMock: MockFunction = getJestMockFunction();

let heldPermissions: Array<Permission> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: unknown): ReactElement => {
      modelTableMock(props);
      return <div data-testid="run-timeline" />;
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return heldPermissions;
      },
      getProjectPermissions: () => {
        return {
          permissions: heldPermissions.map((permission: Permission) => {
            return { permission, labelIds: [], _type: "UserPermission" };
          }),
        };
      },
      getGlobalPermissions: () => {
        return { globalPermissions: [] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return false;
      },
      getUserId: () => {
        return null;
      },
      getProfilePictureRoute: () => {
        return "/picture";
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: {
        to?: { toString: () => string };
        children: ReactNode;
        className?: string;
      }): ReactElement => {
        return (
          <a href={props.to?.toString()} className={props.className}>
            {props.children}
          </a>
        );
      },
    };
  },
);

import OnCallDutyExecutionLogView from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutyExecutionLogView";
import OnCallDutyPolicyExecutionLogView from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutyPolicy/ExecutionLogView";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Incident from "../../../Models/DatabaseModels/Incident";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { getOnCallPolicyRunRecordHandledMessage } from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunEnding";
import Permission from "../../../Types/Permission";
import { CARD_MODEL_DETAIL_HEADERLESS_BODY_CLASS_NAME } from "../../../UI/Components/ModelDetail/CardModelDetail";
import { WHOLE_WORDS_PILL_TEXT_CLASS_NAME } from "../../../UI/Components/Pill/Pill";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const RUN_ID: string = "eeeeeeee-0000-4000-8000-000000016336";
const INCIDENT_ID: string = "aaaaaaaa-0000-4000-8000-000000016336";
const POLICY_ID: string = "dddddddd-0000-4000-8000-000000016336";

const WAIT_TIMEOUT: number = 20000;

const LABELS: Array<string> = [
  "Triggered By",
  "On-Call Policy",
  "Status",
  "Triggered at",
  "Acknowledged By",
];

interface ShownPage {
  name: string;
  address: string;
  page: React.FunctionComponent<PageComponentProps>;
}

const PAGES: Array<ShownPage> = [
  {
    name: "On-Call > Execution Logs",
    address: `/dashboard/${PROJECT_ID}/on-call-duty/execution-logs/${RUN_ID}`,
    page: OnCallDutyExecutionLogView,
  },
  {
    name: "its policy's Execution Logs",
    address: `/dashboard/${PROJECT_ID}/on-call-duty/policies/${POLICY_ID}/execution-logs/${RUN_ID}`,
    page: OnCallDutyPolicyExecutionLogView,
  },
];

const EACH_PAGE: Array<[string, ShownPage]> = PAGES.map(
  (shown: ShownPage): [string, ShownPage] => {
    return [shown.name, shown];
  },
);

// The text as a reader reads it: a no-break space is a space.
function read(element: Element | null | undefined): string {
  return (element?.textContent || "").replace(/\s+/g, " ").trim();
}

function makeRun(
  data: Partial<OnCallDutyPolicyExecutionLog> = {},
): OnCallDutyPolicyExecutionLog {
  const incident: Incident = new Incident();
  incident._id = INCIDENT_ID;
  incident.title = "Checkout is failing";
  incident.incidentNumber = 42;
  incident.incidentNumberWithPrefix = "INC-42";

  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = POLICY_ID;
  policy.name = "Payments primary";

  const run: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  run._id = RUN_ID;

  return Object.assign(run, {
    triggeredByIncident: incident,
    triggeredByIncidentId: new ObjectID(INCIDENT_ID),
    onCallDutyPolicy: policy,
    onCallDutyPolicyId: new ObjectID(POLICY_ID),
    status: OnCallDutyPolicyStatus.Executing,
    createdAt: new Date("2026-12-29T09:14:00.000Z"),
    ...data,
  });
}

function person(name: string): User {
  const user: User = new User();
  user._id = "10000000-0000-4000-8000-000000016336";
  user.name = new Name(name);
  user.email = new Email("priya@example.com");
  return user;
}

function open(shown: ShownPage = PAGES[0]!): void {
  const Page: React.FunctionComponent<PageComponentProps> = shown.page;

  window.history.replaceState({}, "", shown.address);
  Navigation.setLocation(window.location as never);

  render(
    <I18nextProvider i18n={i18next}>
      <Page
        pageRoute={new Route(shown.address)}
        currentProject={null}
        hasPaymentMethod={false}
      />
    </I18nextProvider>,
  );
}

async function openAndRead(shown?: ShownPage): Promise<void> {
  open(shown);
  await screen.findByText("INC-42", {}, { timeout: WAIT_TIMEOUT });
}

function fields(): Array<HTMLElement> {
  return screen.getAllByTestId("detail-field");
}

function label(field: HTMLElement): string {
  return read(within(field).getByTestId("detail-label"));
}

// A field's value, by its label.
function value(labelled: string): HTMLElement {
  const found: HTMLElement | undefined = fields().find(
    (field: HTMLElement): boolean => {
      return label(field) === labelled;
    },
  );

  if (!found) {
    throw new Error(`No "${labelled}" among ${fields().map(label).join(", ")}`);
  }

  return within(found).getByTestId("detail-value");
}

interface RecordedColumn {
  title: string;
  hideBelowLargeScreen?: boolean;
  foldInto?: string;
  showTitleWhenFolded?: boolean;
  wrapContent?: boolean;
  getElement?: (item: OnCallDutyPolicyExecutionLogTimeline) => ReactElement;
}

interface RecordedTable {
  modelType: unknown;
  query: JSONObject;
  columns: Array<RecordedColumn>;
  onFetchSuccess: (
    rows: Array<OnCallDutyPolicyExecutionLogTimeline>,
    total: number,
  ) => void;
}

function timeline(): RecordedTable {
  const calls: Array<Array<unknown>> = modelTableMock.mock.calls as Array<
    Array<unknown>
  >;

  return calls[calls.length - 1]![0] as RecordedTable;
}

// The timeline's table was read: as it opened, or by its Refresh.
async function timelineIsRead(): Promise<void> {
  await act(async () => {
    timeline().onFetchSuccess([], 0);
  });
}

beforeAll(async () => {
  await i18next.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: {} } },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getUserPrefers12HourFormat").mockReturnValue(true);
  OneUptimeDate.setUserTimezone("Europe/London" as never);
  heldPermissions = [Permission.ProjectMember];
  PermissionGate.clearPermissionPropsCache();
  modelTableMock.mockClear();
  getItemMock.mockReset();
  getItemMock.mockImplementation(() => {
    return Promise.resolve(makeRun());
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
});

describe.each(EACH_PAGE)(
  "a run's page under %s",
  (_name: string, shown: ShownPage) => {
    test("says what triggered it, which policy ran, how it stands, since when and who acknowledged it", async () => {
      await openAndRead(shown);

      expect(fields().map(label)).toEqual(LABELS);
      expect(read(value("Triggered By"))).toBe(
        "IncidentINC-42 Checkout is failing",
      );
      expect(read(value("On-Call Policy"))).toBe("Payments primary");
      expect(read(value("Status"))).toBe("Executing");
      expect(read(value("Triggered at"))).toContain("9:14 AM");
      expect(read(value("Acknowledged By"))).toBe(QUIET_DASH_TEXT);
    });

    test("links to the incident and to the policy", async () => {
      await openAndRead(shown);

      expect(
        within(value("Triggered By")).getByRole("link", {
          name: "INC-42 Checkout is failing",
        }),
      ).toHaveAttribute(
        "href",
        `/dashboard/${PROJECT_ID}/incidents/${INCIDENT_ID}`,
      );
      expect(
        within(value("On-Call Policy")).getByRole("link", {
          name: "Payments primary",
        }),
      ).toHaveAttribute(
        "href",
        `/dashboard/${PROJECT_ID}/on-call-duty/policies/${POLICY_ID}`,
      );
    });

    test("reads the run of its address, once, with its timeline under it", async () => {
      await openAndRead(shown);
      await timelineIsRead();

      expect(getItemMock).toHaveBeenCalledTimes(1);

      const asked: JSONObject = getItemMock.mock.calls[0]![0] as JSONObject;

      expect(asked["modelType"]).toBe(OnCallDutyPolicyExecutionLog);
      expect(String(asked["id"])).toBe(RUN_ID);

      expect(timeline().modelType).toBe(OnCallDutyPolicyExecutionLogTimeline);
      expect(timeline().query["onCallDutyPolicyExecutionLogId"]).toBe(RUN_ID);

      // The card comes first.
      expect(
        screen
          .getByTestId("card-model-detail-body")
          .compareDocumentPosition(screen.getByTestId("run-timeline")) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    });
  },
);

/*
 * Beside the side menu on a laptop, whether anybody acknowledged stood past
 * the timeline card's edge. How it draws there is
 * E2E/WorkflowBuilder/OnCallLogsTables.spec.ts.
 */
describe("the timeline where its columns do not fit", () => {
  test("keeps the rule, when it started, whom it paged and the status, and folds the rest under them", async () => {
    await openAndRead(EACH_PAGE[0]![1]);

    const columns: Array<RecordedColumn> = timeline().columns;

    expect(
      columns
        .filter((column: RecordedColumn): boolean => {
          return !column.hideBelowLargeScreen;
        })
        .map((column: RecordedColumn): string => {
          return column.title;
        }),
    ).toEqual([
      "Escalation Rule",
      "Started At",
      "Notification Sent To",
      "Status",
    ]);
    expect(
      columns
        .filter((column: RecordedColumn): boolean => {
          return Boolean(column.hideBelowLargeScreen);
        })
        .map((column: RecordedColumn): Array<unknown> => {
          return [
            column.title,
            column.foldInto,
            Boolean(column.showTitleWhenFolded),
          ];
        }),
    ).toEqual([
      // Chips that name a channel say what they are by themselves.
      ["Notified Via", "alertSentToUser", false],
      ["Schedule (on-call schedule)", "alertSentToUser", true],
      ["Acknowledged At", "status", true],
    ]);
  });

  /*
   * A rule named for who it pages left whether anybody acknowledged less
   * than its words: "Successfully Ac..." (#22174). Both go on to another
   * line now.
   */
  test("the rule's name wraps, and no status is ever cut", async () => {
    await openAndRead(EACH_PAGE[0]![1]);

    const columnOf: (title: string) => RecordedColumn = (
      title: string,
    ): RecordedColumn => {
      return timeline().columns.find((column: RecordedColumn): boolean => {
        return column.title === title;
      })!;
    };
    const status: RecordedColumn = columnOf("Status");

    expect(columnOf("Escalation Rule").wrapContent).toBe(true);
    cleanup();

    for (const each of Object.values(OnCallDutyExecutionLogTimelineStatus)) {
      const step: OnCallDutyPolicyExecutionLogTimeline =
        new OnCallDutyPolicyExecutionLogTimeline();
      step.status = each;

      render(status.getElement!(step));

      expect({
        status: each,
        words: screen.getByTestId("pill-text").className,
      }).toEqual({ status: each, words: WHOLE_WORDS_PILL_TEXT_CLASS_NAME });
      cleanup();
    }
  });
});

describe("the card at the top of a run's page", () => {
  test("has no title over it and no rule along its top edge: its fields say what it is", async () => {
    await openAndRead();

    const body: HTMLElement = screen.getByTestId("card-model-detail-body");

    expect(body.className).toBe(CARD_MODEL_DETAIL_HEADERLESS_BODY_CLASS_NAME);
    expect(screen.queryByRole("heading")).toBeNull();
    // Nothing of a run is anybody's to edit.
    expect(screen.queryByRole("button", { name: /edit/i })).toBeNull();
  });

  /*
   * The server refuses a whole read that names one column its reader may
   * not have, so what is asked for is pinned: the record's number and title,
   * the policy's name, and no more of either.
   */
  test("asks for what it draws, and the ids that tell a deleted record from none", async () => {
    await openAndRead();

    const select: JSONObject = (getItemMock.mock.calls[0]![0] as JSONObject)[
      "select"
    ] as JSONObject;

    expect(select["triggeredByIncident"]).toMatchObject({
      title: true,
      incidentNumber: true,
      incidentNumberWithPrefix: true,
    });
    expect(select["triggeredByIncidentEpisode"]).toMatchObject({
      title: true,
      episodeNumber: true,
      episodeNumberWithPrefix: true,
    });
    expect(select["onCallDutyPolicy"]).toMatchObject({ name: true });
    expect(select["acknowledgedByUser"]).toMatchObject({
      name: true,
      email: true,
    });

    for (const column of [
      "triggeredByIncidentId",
      "triggeredByAlertId",
      "triggeredByAlertEpisodeId",
      "triggeredByIncidentEpisodeId",
      "onCallDutyPolicyId",
      "createdAt",
      "status",
      "statusMessage",
    ]) {
      expect({ column, asked: select[column] }).toEqual({
        column,
        asked: true,
      });
    }
  });

  test("names who acknowledged the run, and says how it ended", async () => {
    getItemMock.mockImplementation(() => {
      return Promise.resolve(
        makeRun({
          status: OnCallDutyPolicyStatus.Completed,
          statusMessage: getOnCallPolicyRunRecordHandledMessage("incident"),
          acknowledgedByUser: person("Priya Shah"),
        }),
      );
    });

    await openAndRead();

    expect(read(value("Acknowledged By"))).toContain("Priya Shah");
    expect(read(value("Status"))).toMatch(
      /^Execution Completed.*incident .*acknowledged or resolved\.$/,
    );
  });

  test("the moment it was triggered is a time a machine reads too, in the reader's own zone", async () => {
    await openAndRead();

    const time: HTMLElement = value("Triggered at").querySelector(
      "time",
    ) as HTMLElement;

    expect(new Date(time.getAttribute("datetime")!).toISOString()).toBe(
      "2026-12-29T09:14:00.000Z",
    );
    expect(read(time)).toContain("Dec 29");
  });

  test("of an incident and a policy deleted since, says so in both places", async () => {
    getItemMock.mockImplementation(() => {
      const run: OnCallDutyPolicyExecutionLog = makeRun();
      delete run.triggeredByIncident;
      delete run.onCallDutyPolicy;
      return Promise.resolve(run);
    });

    open();
    await screen.findByText("Deleted incident", {}, { timeout: WAIT_TIMEOUT });

    expect(read(value("Triggered By"))).toBe("Deleted incident");
    expect(read(value("On-Call Policy"))).toBe("Deleted on-call policy");
    expect(screen.queryByRole("link")).toBeNull();
    // The rest of the run is as readable as ever.
    expect(read(value("Status"))).toBe("Executing");
  });

  test("a reader with no access to incidents reads which one it was, and no link to it", async () => {
    heldPermissions = [Permission.OnCallViewer];
    PermissionGate.clearPermissionPropsCache();

    await openAndRead();

    expect(read(value("Triggered By"))).toBe(
      "IncidentINC-42 Checkout is failing",
    );
    expect(within(value("Triggered By")).queryByRole("link")).toBeNull();
    // They read policies, so that one still opens.
    expect(
      within(value("On-Call Policy")).getByRole("link"),
    ).toBeInTheDocument();
  });

  test("while the run is read, its place is kept and nothing is said of it", async () => {
    let answer: (run: OnCallDutyPolicyExecutionLog) => void = (): void => {};

    getItemMock.mockImplementation(() => {
      return new Promise<OnCallDutyPolicyExecutionLog>(
        (resolve: (run: OnCallDutyPolicyExecutionLog) => void): void => {
          answer = resolve;
        },
      );
    });

    open();

    // A cell for each field, so nothing below moves when they come.
    expect(screen.getAllByTestId("detail-skeleton-cell")).toHaveLength(
      LABELS.length,
    );
    expect(screen.queryByText(QUIET_DASH_TEXT)).toBeNull();
    expect(screen.getByTestId("run-timeline")).toBeInTheDocument();

    await act(async () => {
      answer(makeRun());
    });

    expect(await screen.findByText("INC-42")).toBeInTheDocument();
    expect(screen.queryByTestId("detail-skeleton-cell")).toBeNull();
  });

  test("a run that could not be read says so in the card, and leaves the timeline be", async () => {
    getItemMock.mockImplementation(() => {
      return Promise.reject(new Error("The server took too long."));
    });

    open();

    expect(
      await screen.findByTestId(
        "model-detail-error",
        {},
        { timeout: WAIT_TIMEOUT },
      ),
    ).toHaveTextContent("The server took too long.");
    expect(screen.getByTestId("run-timeline")).toBeInTheDocument();
  });
});

/*
 * A run moves on while its page is open. The timeline has a Refresh, and
 * reading it again reads the card again: a page that listed who acknowledged
 * under a run "Executing" for nobody would contradict itself.
 */
describe("the card keeps up with the timeline under it", () => {
  test("Refresh on the timeline reads the run again, and the card says what is so now", async () => {
    await openAndRead();
    await timelineIsRead();

    expect(getItemMock).toHaveBeenCalledTimes(1);
    expect(read(value("Status"))).toBe("Executing");

    getItemMock.mockImplementation(() => {
      return Promise.resolve(
        makeRun({
          status: OnCallDutyPolicyStatus.Completed,
          acknowledgedByUser: person("Priya Shah"),
        }),
      );
    });

    await timelineIsRead();

    await waitFor(
      () => {
        expect(read(value("Status"))).toBe("Execution Completed");
      },
      { timeout: WAIT_TIMEOUT },
    );
    expect(read(value("Acknowledged By"))).toContain("Priya Shah");
    expect(getItemMock).toHaveBeenCalledTimes(2);
  });

  test("each Refresh, not every other one", async () => {
    await openAndRead();
    await timelineIsRead();

    for (const reads of [2, 3, 4]) {
      await timelineIsRead();
      await waitFor(
        () => {
          expect(getItemMock).toHaveBeenCalledTimes(reads);
        },
        { timeout: WAIT_TIMEOUT },
      );
    }
  });

  test("the card keeps what it says while it is read again: nothing blinks", async () => {
    await openAndRead();
    await timelineIsRead();

    getItemMock.mockImplementation(() => {
      return new Promise<OnCallDutyPolicyExecutionLog>((): void => {});
    });

    await timelineIsRead();

    expect(screen.getByText("INC-42")).toBeInTheDocument();
    expect(screen.queryByTestId("detail-skeleton-cell")).toBeNull();
  });
});

test.each(
  DASHBOARD_LANGUAGES.map((language: string): [string] => {
    return [language];
  }),
)("%s words every label of the card", (language: string) => {
  for (const key of LABELS) {
    expect({ key, isWorded: isWordedInDashboardLocale(key, language) }).toEqual(
      { key, isWorded: true },
    );
  }
});
