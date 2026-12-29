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
 * WHAT YOU WERE PAGED ABOUT, IN YOUR OWN ON-CALL LOGS (#16336).
 *
 * User Settings > On-Call Logs lists the times you were paged, and each
 * opens the notifications you were sent. The list named the policy and its
 * escalation rule, and neither page named the incident or the alert: of ten
 * pages in one night, nothing said which was which. The list has a Triggered
 * By column now, and a page's own timeline opens with the same facts, drawn
 * by the pieces an on-call run is drawn from (OnCallRunFacts.test.tsx).
 *
 * The real pages are driven, with the tables replaced by a recorder and the
 * API's answer for the card stood in for.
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
      return <div data-testid="table" />;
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
        return { globalPermissions: [Permission.CurrentUser] };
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

import { ON_CALL_LOGS_NAME_COLUMN_MAX_WIDTH_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTable";
import { USER_ON_CALL_LOG_STATUS_LABELS } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OnCallLogStatusLabels";
import { OWN_PAGE_SELECT } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/OwnPageCells";
import {
  ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME,
  ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME,
  RUN_TRIGGER_SELECT,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/RunTrigger";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import UserOnCallLogsPage from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/OnCallLogs";
import UserOnCallLogsTimelinePage from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/OnCallLogsTimeline";
import Alert from "../../../Models/DatabaseModels/Alert";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import UserOnCallLog from "../../../Models/DatabaseModels/UserOnCallLog";
import UserOnCallLogTimeline from "../../../Models/DatabaseModels/UserOnCallLogTimeline";
import Route from "../../../Types/API/Route";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import UserNotificationExecutionStatus from "../../../Types/UserNotification/UserNotificationExecutionStatus";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const PAGE_ID: string = "99999999-0000-4000-8000-000000016336";
const ALERT_ID: string = "aaaaaaaa-0000-4000-8000-000000016336";
const POLICY_ID: string = "dddddddd-0000-4000-8000-000000016336";
const RULE_ID: string = "eeeeeeee-0000-4000-8000-000000016336";

const WAIT_TIMEOUT: number = 20000;

const LABELS: Array<string> = [
  "Triggered By",
  "On-Call Policy",
  "Escalation Rule",
  "Status",
  "Paged At",
  "Acknowledged At",
];

// The text as a reader reads it: a no-break space is a space.
function read(element: Element | null | undefined): string {
  return (element?.textContent || "").replace(/\s+/g, " ").trim();
}

function makePage(data: Partial<UserOnCallLog> = {}): UserOnCallLog {
  const alert: Alert = new Alert();
  alert._id = ALERT_ID;
  alert.title = "Disk is almost full on db-primary";
  alert.alertNumber = 7;
  alert.alertNumberWithPrefix = "ALT-7";

  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy._id = POLICY_ID;
  policy.name = "Payments primary";

  const rule: OnCallDutyPolicyEscalationRule =
    new OnCallDutyPolicyEscalationRule();
  rule._id = RULE_ID;
  rule.name = "First responders";
  rule.onCallDutyPolicyId = new ObjectID(POLICY_ID);

  const page: UserOnCallLog = new UserOnCallLog();
  page._id = PAGE_ID;

  return Object.assign(page, {
    triggeredByAlert: alert,
    triggeredByAlertId: new ObjectID(ALERT_ID),
    onCallDutyPolicy: policy,
    onCallDutyPolicyId: new ObjectID(POLICY_ID),
    onCallDutyPolicyEscalationRule: rule,
    onCallDutyPolicyEscalationRuleId: new ObjectID(RULE_ID),
    status: UserNotificationExecutionStatus.Executing,
    createdAt: new Date("2026-12-29T09:14:00.000Z"),
    ...data,
  });
}

function open(
  Page: React.FunctionComponent<PageComponentProps>,
  path: string,
): void {
  const address: string = `/dashboard/${PROJECT_ID}/user-settings/${path}`;

  window.history.replaceState({}, "", address);
  Navigation.setLocation(window.location as never);

  render(
    <I18nextProvider i18n={i18next}>
      <Page
        pageRoute={new Route(address)}
        currentProject={null}
        hasPaymentMethod={false}
      />
    </I18nextProvider>,
  );
}

interface RecordedColumn {
  title: string;
  wrapContent?: boolean;
  wrapMaxWidthClassName?: string;
  contentClassName?: string;
  hideBelowLargeScreen?: boolean;
  foldInto?: string;
  getElement?: (item: unknown) => ReactElement;
}

interface RecordedTable {
  modelType: unknown;
  columns: Array<RecordedColumn>;
  selectMoreFields: JSONObject;
  onFetchSuccess: (rows: Array<unknown>, total: number) => void;
}

function recorded(): RecordedTable {
  const calls: Array<Array<unknown>> = modelTableMock.mock.calls as Array<
    Array<unknown>
  >;

  return calls[calls.length - 1]![0] as RecordedTable;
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
  heldPermissions = [Permission.ProjectMember, Permission.CurrentUser];
  PermissionGate.clearPermissionPropsCache();
  modelTableMock.mockClear();
  getItemMock.mockReset();
  getItemMock.mockImplementation(() => {
    return Promise.resolve(makePage());
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
});

describe("your On-Call Logs", () => {
  function table(): RecordedTable {
    open(UserOnCallLogsPage, "on-call-logs");
    return recorded();
  }

  function column(title: string): RecordedColumn {
    const found: RecordedColumn | undefined = table().columns.find(
      (candidate: RecordedColumn): boolean => {
        return candidate.title === title;
      },
    );

    if (!found) {
      throw new Error(`No "${title}" column`);
    }

    return found;
  }

  function cell(title: string, item: UserOnCallLog): HTMLElement {
    const element: ReactElement = column(title).getElement!(item);

    cleanup();

    return render(<I18nextProvider i18n={i18next}>{element}</I18nextProvider>)
      .container;
  }

  test("say what triggered each page, right after the policy that paged you", () => {
    const titles: Array<string> = table().columns.map(
      (candidate: RecordedColumn): string => {
        return candidate.title;
      },
    );

    expect(titles).toEqual([
      "On-Call Policy",
      "Triggered By",
      "Escalation Rule",
      "Created At",
      "Status",
    ]);
  });

  test("name the alert by its number and title, and open it", () => {
    const drawn: HTMLElement = cell("Triggered By", makePage());

    expect(read(drawn)).toBe("AlertALT-7 Disk is almost full on db-primary");
    expect(within(drawn).getByRole("link")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/alerts/${ALERT_ID}`,
    );
  });

  test("a page about a record deleted since says so, and one about nothing draws the quiet dash", () => {
    const deleted: UserOnCallLog = makePage();
    delete deleted.triggeredByAlert;

    expect(read(cell("Triggered By", deleted))).toBe("Deleted alert");
    expect(read(cell("Triggered By", new UserOnCallLog()))).toBe(
      QUIET_DASH_TEXT,
    );
  });

  test("a page whose policy was deleted says that, not that it had none", () => {
    const deleted: UserOnCallLog = makePage();
    delete deleted.onCallDutyPolicy;

    expect(read(cell("On-Call Policy", deleted))).toBe(
      "Deleted on-call policy",
    );
  });

  test("a test page sent to you has no policy and no record, and says it was a test", () => {
    const testPage: UserOnCallLog = new UserOnCallLog();
    testPage.userNotificationEventType = UserNotificationEventType.TestPage;

    expect(read(cell("On-Call Policy", testPage))).toBe("Test page");
    expect(read(cell("Triggered By", testPage))).toBe(
      "Test page: no incident or alert",
    );
  });

  test("a policy's long name wraps, at the width the runs' own logs give it", () => {
    const policy: RecordedColumn = column("On-Call Policy");

    expect(policy.wrapContent).toBe(true);
    expect(policy.wrapMaxWidthClassName).toBe(
      ON_CALL_LOGS_NAME_COLUMN_MAX_WIDTH_CLASS_NAME,
    );
  });

  /*
   * Beside the side menu at 1280px the fifth column pushed every page's
   * status under the row's View Timeline.
   */
  test("where the list is tight the escalation rule goes under its policy, and nothing else folds", () => {
    const folded: Array<[string, string | undefined]> = table()
      .columns.filter((candidate: RecordedColumn): boolean => {
        return Boolean(candidate.hideBelowLargeScreen);
      })
      .map((candidate: RecordedColumn): [string, string | undefined] => {
        return [candidate.title, candidate.foldInto];
      });

    expect(folded).toEqual([["Escalation Rule", "onCallDutyPolicy"]]);
  });

  test("a long title wraps, at the width the runs' own logs give it", () => {
    const triggeredBy: RecordedColumn = column("Triggered By");

    expect(triggeredBy.wrapContent).toBe(true);
    expect(triggeredBy.wrapMaxWidthClassName).toBe(
      ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MAX_WIDTH_CLASS_NAME,
    );
    expect(triggeredBy.contentClassName).toBe(
      ON_CALL_LOGS_TRIGGERED_BY_COLUMN_MIN_WIDTH_CLASS_NAME,
    );
  });

  test("every row is read with what its cells draw", () => {
    expect(table().selectMoreFields).toEqual({
      statusMessage: true,
      ...RUN_TRIGGER_SELECT,
      ...OWN_PAGE_SELECT,
    });
  });

  test.each(Object.values(UserNotificationExecutionStatus))(
    "a page that is %s says so in the words its filter offers",
    (status: UserNotificationExecutionStatus) => {
      expect(read(cell("Status", makePage({ status })))).toBe(
        USER_ON_CALL_LOG_STATUS_LABELS[status],
      );
    },
  );

  test("a status nothing knows is drawn as a failure, as before", () => {
    expect(read(cell("Status", makePage({ status: "Lost" as never })))).toBe(
      USER_ON_CALL_LOG_STATUS_LABELS[UserNotificationExecutionStatus.Error],
    );
  });
});

describe("one of your pages, opened", () => {
  async function openPage(): Promise<void> {
    open(UserOnCallLogsTimelinePage, `on-call-logs/${PAGE_ID}`);
    await screen.findByText("ALT-7", {}, { timeout: WAIT_TIMEOUT });
  }

  function fields(): Array<HTMLElement> {
    return screen.getAllByTestId("detail-field");
  }

  function label(field: HTMLElement): string {
    return read(within(field).getByTestId("detail-label"));
  }

  function value(labelled: string): HTMLElement {
    const found: HTMLElement | undefined = fields().find(
      (field: HTMLElement): boolean => {
        return label(field) === labelled;
      },
    );

    if (!found) {
      throw new Error(`No "${labelled}" field`);
    }

    return within(found).getByTestId("detail-value");
  }

  async function timelineIsRead(): Promise<void> {
    await act(async () => {
      recorded().onFetchSuccess([], 0);
    });
  }

  test("begins with what it was about, over the notifications you were sent", async () => {
    await openPage();

    expect(fields().map(label)).toEqual(LABELS);
    expect(read(value("Triggered By"))).toBe(
      "AlertALT-7 Disk is almost full on db-primary",
    );
    expect(read(value("On-Call Policy"))).toBe("Payments primary");
    expect(read(value("Escalation Rule"))).toBe("First responders");
    expect(read(value("Status"))).toBe(
      USER_ON_CALL_LOG_STATUS_LABELS[UserNotificationExecutionStatus.Executing],
    );
    expect(read(value("Paged At"))).toContain("9:14 AM");
    // Nobody has answered yet: a dash, not an empty space.
    expect(read(value("Acknowledged At"))).toBe(QUIET_DASH_TEXT);

    expect(recorded().modelType).toBe(UserOnCallLogTimeline);
    expect(
      screen
        .getByTestId("card-model-detail-body")
        .compareDocumentPosition(screen.getByTestId("table")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("reads that page of yours, once", async () => {
    await openPage();
    await timelineIsRead();

    expect(getItemMock).toHaveBeenCalledTimes(1);

    const asked: JSONObject = getItemMock.mock.calls[0]![0] as JSONObject;

    expect(asked["modelType"]).toBe(UserOnCallLog);
    expect(String(asked["id"])).toBe(PAGE_ID);
  });

  test("says when you acknowledged it once the timeline is read again", async () => {
    await openPage();
    await timelineIsRead();

    getItemMock.mockImplementation(() => {
      return Promise.resolve(
        makePage({
          status: UserNotificationExecutionStatus.Completed,
          acknowledgedAt: new Date("2026-12-29T09:16:00.000Z"),
        }),
      );
    });

    await timelineIsRead();

    await waitFor(
      () => {
        expect(read(value("Acknowledged At"))).toContain("9:16 AM");
      },
      { timeout: WAIT_TIMEOUT },
    );
    expect(getItemMock).toHaveBeenCalledTimes(2);
  });

  test("of a workflow's direct page, there is no policy and no rule to name", async () => {
    getItemMock.mockImplementation(() => {
      const page: UserOnCallLog = makePage();
      delete page.onCallDutyPolicy;
      delete page.onCallDutyPolicyId;
      delete page.onCallDutyPolicyEscalationRule;
      delete page.onCallDutyPolicyEscalationRuleId;
      return Promise.resolve(page);
    });

    await openPage();

    expect(read(value("On-Call Policy"))).toContain("Direct page");
    expect(read(value("Escalation Rule"))).toBe(QUIET_DASH_TEXT);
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
