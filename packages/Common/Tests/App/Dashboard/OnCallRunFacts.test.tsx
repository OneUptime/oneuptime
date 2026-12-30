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
import { cleanup, render, screen } from "@testing-library/react";
import i18next from "i18next";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";

/*
 * WHAT AN ON-CALL RUN SAYS OF ITSELF (#16336).
 *
 * A run's page listed who was paged and when, and nothing of what they were
 * paged for or of which policy paged them. The three pieces that say it -
 * what triggered the run (RunTrigger), which policy ran (RunPolicy) and how
 * it stands (RunStatus) - draw it in a run's row of the on-call logs and at
 * the top of its own page alike, so the two can never disagree.
 *
 * They are drawn for real here, for every kind of record, for a reader who
 * may not open it, and for a record or a policy deleted since. The pages
 * that hold them are OnCallRunPage.test.tsx and OnCallOwnPages.test.tsx.
 */

let heldPermissions: Array<Permission> = [];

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
        dataTestId?: string;
      }): ReactElement => {
        return (
          <a
            href={props.to?.toString()}
            className={props.className}
            data-testid={props.dataTestId}
          >
            {props.children}
          </a>
        );
      },
    };
  },
);

import RunPolicy, {
  RUN_POLICY_SELECT,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/RunPolicy";
import RunStatus, {
  ON_CALL_LOGS_WAITING_MESSAGE_CLASS_NAME,
  RUN_PAGE_STATUS_LINE_CLASS_NAME,
  RUN_STATUS_SELECT,
  saysHowItEnded,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/RunStatus";
import RunTrigger, {
  RUN_FIRE_DRILL_SELECT,
  RUN_TRIGGER_SELECT,
  TriggeredRun,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/RunTrigger";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import User from "../../../Models/DatabaseModels/User";
import UserOnCallLog from "../../../Models/DatabaseModels/UserOnCallLog";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import {
  getOnCallPolicyRunRecordHandledMessage,
  ON_CALL_POLICY_RUN_NOBODY_REACHED_MESSAGE,
  ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
} from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunEnding";
import { OnCallPolicyAiHoldOutcome } from "../../../Types/OnCallDutyPolicy/OnCallPolicyAiHold";
import Permission from "../../../Types/Permission";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import { WHOLE_WORDS_PILL_TEXT_CLASS_NAME } from "../../../UI/Components/Pill/Pill";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  readDashboardLocaleAsDrawn,
} from "../../Helpers/DashboardLocales";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const RECORD_ID: string = "aaaaaaaa-0000-4000-8000-000000016336";
const POLICY_ID: string = "dddddddd-0000-4000-8000-000000016336";
const WORKFLOW_ID: string = "bbbbbbbb-0000-4000-8000-000000016336";
const MONITOR_ID: string = "cccccccc-0000-4000-8000-000000016336";

const TITLE: string = "Checkout is failing for customers in the EU";

// The text as a reader reads it: a no-break space is a space.
function read(element: Element | null | undefined): string {
  return (element?.textContent || "").replace(/\s+/g, " ").trim();
}

function draw(element: ReactElement): HTMLElement {
  cleanup();

  return render(<I18nextProvider i18n={i18next}>{element}</I18nextProvider>)
    .container;
}

function holding(...permissions: Array<Permission>): void {
  heldPermissions = permissions;
  PermissionGate.clearPermissionPropsCache();
}

beforeAll(async () => {
  await i18next.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: {} },
      fa: { translation: readDashboardLocaleAsDrawn("fa") },
      de: { translation: readDashboardLocaleAsDrawn("de") },
    },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/on-call-duty`);
  holding(Permission.ProjectMember);
});

afterEach(async () => {
  cleanup();
  await i18next.changeLanguage("en");
});

interface RecordKind {
  kind: string;
  number: string;
  // The record's page, by its path under the project.
  path: string;
  deleted: string;
  numberColumn: string;
  relation: keyof TriggeredRun;
  idColumn: keyof TriggeredRun;
  make: () => DatabaseBaseModel;
}

const RECORD_KINDS: Array<RecordKind> = [
  {
    kind: "Incident",
    number: "INC-42",
    path: `incidents/${RECORD_ID}`,
    deleted: "Deleted incident",
    numberColumn: "incidentNumber",
    relation: "triggeredByIncident",
    idColumn: "triggeredByIncidentId",
    make: (): DatabaseBaseModel => {
      return new Incident();
    },
  },
  {
    kind: "Alert",
    number: "ALT-7",
    path: `alerts/${RECORD_ID}`,
    deleted: "Deleted alert",
    numberColumn: "alertNumber",
    relation: "triggeredByAlert",
    idColumn: "triggeredByAlertId",
    make: (): DatabaseBaseModel => {
      return new Alert();
    },
  },
  {
    kind: "Alert Episode",
    number: "AE-3",
    path: `alerts/episodes/${RECORD_ID}`,
    deleted: "Deleted alert episode",
    numberColumn: "episodeNumber",
    relation: "triggeredByAlertEpisode",
    idColumn: "triggeredByAlertEpisodeId",
    make: (): DatabaseBaseModel => {
      return new AlertEpisode();
    },
  },
  {
    kind: "Incident Episode",
    number: "IE-9",
    path: `incidents/episodes/${RECORD_ID}`,
    deleted: "Deleted incident episode",
    numberColumn: "episodeNumber",
    relation: "triggeredByIncidentEpisode",
    idColumn: "triggeredByIncidentEpisodeId",
    make: (): DatabaseBaseModel => {
      return new IncidentEpisode();
    },
  },
];

const EACH_KIND: Array<[string, RecordKind]> = RECORD_KINDS.map(
  (kind: RecordKind): [string, RecordKind] => {
    return [kind.kind, kind];
  },
);

// A run triggered by a record of this kind, as the API reads it.
function runTriggeredBy(
  kind: RecordKind,
  data: {
    number?: number | undefined;
    withPrefix?: string | undefined;
    title?: string | undefined;
    isDeleted?: boolean | undefined;
  } = {},
): OnCallDutyPolicyExecutionLog {
  const run: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  const fields: JSONObject = run as unknown as JSONObject;

  fields[kind.idColumn] = new ObjectID(RECORD_ID) as unknown as JSONObject;

  if (!data.isDeleted) {
    const record: DatabaseBaseModel = kind.make();
    const recordFields: JSONObject = record as unknown as JSONObject;

    record._id = RECORD_ID;
    recordFields["title"] = data.title ?? TITLE;
    recordFields[kind.numberColumn] = data.number;
    recordFields[`${kind.numberColumn}WithPrefix`] = data.withPrefix;
    fields[kind.relation] = record as unknown as JSONObject;
  }

  return run;
}

function testRun(
  data: {
    monitorId?: string;
    monitorName?: string;
    isFireDrill?: boolean;
  } = {},
): OnCallDutyPolicyExecutionLog {
  const run: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  run.userNotificationEventType = UserNotificationEventType.TestPage;

  if (data.isFireDrill) {
    run.testPageFireDrillId = new ObjectID(
      "ffffffff-0000-4000-8000-000000016336",
    );
  }

  if (data.monitorId) {
    run.testPageFireDrillMonitorId = new ObjectID(data.monitorId);
  }

  if (data.monitorName) {
    const monitor: Monitor = new Monitor();
    monitor._id = MONITOR_ID;
    monitor.name = data.monitorName;
    run.testPageFireDrillMonitor = monitor;
  }

  return run;
}

describe("what triggered a run", () => {
  describe.each(EACH_KIND)("%s", (_name: string, kind: RecordKind) => {
    test("is named by its kind, its number and its title, and opens its page", () => {
      const cell: HTMLElement = draw(
        <RunTrigger
          run={runTriggeredBy(kind, { number: 42, withPrefix: kind.number })}
        />,
      );
      const link: HTMLElement = screen.getByRole("link");

      // The kind is a line of its own; the number and the title, one link.
      expect(read(cell.querySelector("p"))).toBe(kind.kind);
      expect(link).toHaveAccessibleName(`${kind.number} ${TITLE}`);
      expect(link).toHaveAttribute(
        "href",
        `/dashboard/${PROJECT_ID}/${kind.path}`,
      );
    });

    test("one from before its project gave its numbers a prefix is #42", () => {
      draw(<RunTrigger run={runTriggeredBy(kind, { number: 42 })} />);

      expect(screen.getByRole("link")).toHaveAccessibleName(`#42 ${TITLE}`);
    });

    test("one with no number at all is its title, with nothing before it", () => {
      draw(<RunTrigger run={runTriggeredBy(kind)} />);

      expect(screen.getByRole("link")).toHaveAccessibleName(TITLE);
      expect(screen.getByRole("link").textContent).toBe(TITLE);
    });

    test("deleted since, it says so, in grey, and links nowhere", () => {
      const cell: HTMLElement = draw(
        <RunTrigger run={runTriggeredBy(kind, { isDeleted: true })} />,
      );

      expect(read(cell)).toBe(kind.deleted);
      expect(screen.getByTestId("on-call-run-trigger-deleted")).toHaveClass(
        "text-gray-500",
      );
      expect(screen.queryByRole("link")).toBeNull();
    });

    /*
     * An on-call viewer reads the logs, and the titles in them, but no
     * incident and no alert: the link would only open "no access".
     */
    test("a reader who may read none of its kind reads the same words, with no link", () => {
      const run: OnCallDutyPolicyExecutionLog = runTriggeredBy(kind, {
        number: 42,
        withPrefix: kind.number,
      });
      const whole: string = read(draw(<RunTrigger run={run} />));

      holding(Permission.OnCallViewer);

      const cell: HTMLElement = draw(<RunTrigger run={run} />);

      expect(screen.queryByRole("link")).toBeNull();
      expect(read(cell)).toBe(whole);
      expect(read(cell)).toContain(`${kind.number} ${TITLE}`);
    });

    test("a long title wraps: nothing cuts it or keeps it on one line", () => {
      const long: string = `${TITLE} ${TITLE} ${TITLE}`;

      draw(
        <RunTrigger
          run={runTriggeredBy(kind, {
            number: 42,
            withPrefix: kind.number,
            title: long,
          })}
        />,
      );

      const title: HTMLElement = screen.getByText(long);
      let element: HTMLElement | null = title;

      while (element && element !== document.body) {
        expect(element.className).not.toMatch(/truncate|nowrap|line-clamp/);
        element = element.parentElement;
      }

      // The number alone keeps together.
      expect(screen.getByText(kind.number)).toHaveClass("whitespace-nowrap");
    });
  });

  /*
   * On a Persian page an English title's first line stood between its number
   * and its second: "Checkout is failing for INC-42 / customers in the EU".
   */
  test("the number stands before the title the title's way, whatever the page's", async () => {
    const persianTitle: string = "پرداخت در اروپا ناموفق است";
    const nameOf: (title: string) => HTMLElement = (
      title: string,
    ): HTMLElement => {
      draw(
        <RunTrigger
          run={runTriggeredBy(RECORD_KINDS[0]!, {
            number: 42,
            withPrefix: "INC-42",
            title: title,
          })}
        />,
      );

      return screen.getByTestId("on-call-run-trigger-name");
    };

    expect(nameOf(TITLE)).not.toHaveAttribute("dir");
    expect(nameOf(persianTitle)).toHaveAttribute("dir", "rtl");

    await i18next.changeLanguage("fa");

    expect(nameOf(TITLE)).toHaveAttribute("dir", "ltr");
    expect(nameOf(persianTitle)).not.toHaveAttribute("dir");
    expect(read(nameOf(persianTitle))).toBe(`INC-42 ${persianTitle}`);
  });

  test("a title is text, never markup", () => {
    draw(
      <RunTrigger
        run={runTriggeredBy(RECORD_KINDS[0]!, {
          title: '<img src=x onerror="alert(1)">',
        })}
      />,
    );

    expect(document.querySelector("img")).toBeNull();
    expect(screen.getByRole("link")).toHaveTextContent(
      '<img src=x onerror="alert(1)">',
    );
  });

  test("a test page has no record, and says so", () => {
    const cell: HTMLElement = draw(<RunTrigger run={testRun()} />);

    expect(read(cell)).toBe("Test page: no incident or alert");
    expect(
      screen.getByTestId("execution-log-test-page-trigger"),
    ).toBeInTheDocument();
  });

  test("a fire drill's test names the monitor it rehearsed, and opens it", () => {
    const cell: HTMLElement = draw(
      <RunTrigger
        run={testRun({
          isFireDrill: true,
          monitorId: MONITOR_ID,
          monitorName: "checkout-api",
        })}
      />,
    );

    expect(read(cell)).toBe(
      "Fire drill of monitor checkout-api: no incident or alert",
    );
    expect(screen.getByRole("link")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/monitors/${MONITOR_ID}`,
    );
  });

  test("of a monitor deleted since, a fire drill's test says that", () => {
    expect(
      read(draw(<RunTrigger run={testRun({ isFireDrill: true })} />)),
    ).toBe("Fire drill of a monitor that was deleted: no incident or alert");
  });

  test("a run that names nothing draws the quiet dash, not an empty cell", () => {
    expect(
      read(draw(<RunTrigger run={new OnCallDutyPolicyExecutionLog()} />)),
    ).toBe(QUIET_DASH_TEXT);
  });

  /*
   * The page of a person's own (User Settings > On-Call Logs) keeps the same
   * four references, and is drawn by the same piece.
   */
  test("a person's own page of the run says the same", () => {
    const kind: RecordKind = RECORD_KINDS[0]!;
    const page: UserOnCallLog = new UserOnCallLog();
    const run: OnCallDutyPolicyExecutionLog = runTriggeredBy(kind, {
      number: 42,
      withPrefix: kind.number,
    });

    page.triggeredByIncident = run.triggeredByIncident!;
    page.triggeredByIncidentId = run.triggeredByIncidentId!;

    expect(read(draw(<RunTrigger run={page} />))).toBe(
      read(draw(<RunTrigger run={run} />)),
    );
  });
});

describe("which policy ran", () => {
  function run(
    data: {
      hasPolicy?: boolean;
      isDeleted?: boolean;
      name?: string;
      workflowName?: string;
      workflowId?: string;
      startedBy?: string;
    } = {},
  ): OnCallDutyPolicyExecutionLog {
    const log: OnCallDutyPolicyExecutionLog =
      new OnCallDutyPolicyExecutionLog();

    if (data.hasPolicy || data.isDeleted) {
      log.onCallDutyPolicyId = new ObjectID(POLICY_ID);
    }

    if (data.hasPolicy) {
      const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
      policy._id = POLICY_ID;
      policy.name = data.name || "Payments primary";
      log.onCallDutyPolicy = policy;
    }

    if (data.workflowName) {
      log.triggeredByWorkflowName = data.workflowName;
    }

    if (data.workflowId) {
      log.triggeredByWorkflowId = new ObjectID(data.workflowId);
    }

    if (data.startedBy) {
      const user: User = new User();
      user._id = "10000000-0000-4000-8000-000000016336";
      user.name = new Name(data.startedBy);
      user.email = new Email("jane@example.com");
      log.triggeredByUser = user;
    }

    return log;
  }

  test("is named, and opens the policy", () => {
    draw(<RunPolicy run={run({ hasPolicy: true })} />);

    const link: HTMLElement = screen.getByRole("link");

    expect(link).toHaveAccessibleName("Payments primary");
    expect(link).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/on-call-duty/policies/${POLICY_ID}`,
    );
  });

  test("a reader who may read runs and no policies reads its name, with no link", () => {
    holding(Permission.ReadProjectOnCallDutyPolicyExecutionLog);

    const cell: HTMLElement = draw(
      <RunPolicy run={run({ hasPolicy: true })} />,
    );

    expect(read(cell)).toBe("Payments primary");
    expect(screen.queryByRole("link")).toBeNull();
  });

  test("deleted since, it says so, in grey - never that there was no policy", () => {
    const cell: HTMLElement = draw(
      <RunPolicy run={run({ isDeleted: true })} />,
    );

    expect(read(cell)).toBe("Deleted on-call policy");
    expect(screen.getByTestId("on-call-run-policy-deleted")).toHaveClass(
      "text-gray-500",
    );
    expect(screen.queryByTestId("on-call-direct-page")).toBeNull();
  });

  test("people paged with no policy: a direct page, and the workflow behind it, which it opens", () => {
    draw(
      <RunPolicy
        run={run({ workflowName: "Page the DBA", workflowId: WORKFLOW_ID })}
      />,
    );

    expect(screen.getByTestId("on-call-direct-page-label")).toHaveTextContent(
      "Direct page",
    );
    expect(read(screen.getByTestId("on-call-direct-page-workflow"))).toBe(
      "Workflow: Page the DBA",
    );
    expect(screen.getByRole("link")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/workflows/${WORKFLOW_ID}/builder`,
    );
  });

  test("or the person who paged them", () => {
    expect(
      read(draw(<RunPolicy run={run({ startedBy: "Jane Doe" })} />)),
    ).toContain("Jane Doe");
    expect(screen.getByTestId("on-call-direct-page-label")).toHaveTextContent(
      "Direct page",
    );
  });
});

describe("how a run stands", () => {
  function run(
    data: Partial<OnCallDutyPolicyExecutionLog>,
  ): OnCallDutyPolicyExecutionLog {
    const log: OnCallDutyPolicyExecutionLog =
      new OnCallDutyPolicyExecutionLog();

    return Object.assign(log, {
      onCallDutyPolicyId: new ObjectID(POLICY_ID),
      ...data,
    });
  }

  function inItsRow(data: Partial<OnCallDutyPolicyExecutionLog>): string {
    return read(draw(<RunStatus run={run(data)} />));
  }

  function onItsPage(data: Partial<OnCallDutyPolicyExecutionLog>): string {
    return read(draw(<RunStatus run={run(data)} isRunPage={true} />));
  }

  const HANDLED: Partial<OnCallDutyPolicyExecutionLog> = {
    status: OnCallDutyPolicyStatus.Completed,
    statusMessage: getOnCallPolicyRunRecordHandledMessage("incident"),
  };

  /*
   * The logs are read for how each run ended. Cut to "Execution Co..." by a
   * narrow column, one that paged its people and one that reached nobody
   * said the same (#22174).
   */
  test.each(Object.values(OnCallDutyPolicyStatus))(
    "its status is whole in a narrow column, on as many lines as it needs (%s)",
    (status: OnCallDutyPolicyStatus) => {
      inItsRow({ status: status });

      expect(screen.getByTestId("pill-text").className).toBe(
        WHOLE_WORDS_PILL_TEXT_CLASS_NAME,
      );
    },
  );

  test("its own page says how it ended, under its status; its row, the status alone", () => {
    expect(inItsRow(HANDLED)).toBe("Execution Completed");

    const said: string = onItsPage(HANDLED);
    const howItEnded: string = read(
      screen.getByTestId("on-call-run-how-it-ended"),
    );

    expect(howItEnded).toMatch(/incident .*acknowledged or resolved\.$/);
    expect(said).toBe(`Execution Completed${howItEnded}`);
  });

  test("a run that went through every escalation rule has nothing to add to its status", () => {
    expect(
      onItsPage({
        status: OnCallDutyPolicyStatus.Completed,
        statusMessage: ON_CALL_POLICY_RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
      }),
    ).toBe("Execution Completed");
  });

  test("one that reached nobody says so, and what to look at", () => {
    onItsPage({
      status: OnCallDutyPolicyStatus.CompletedWithNoNotifications,
      statusMessage: ON_CALL_POLICY_RUN_NOBODY_REACHED_MESSAGE,
    });

    expect(
      read(screen.getByTestId("on-call-run-how-it-ended")).length,
    ).toBeGreaterThan(20);
  });

  test("one that failed says what went wrong, as it was written", () => {
    onItsPage({
      status: OnCallDutyPolicyStatus.Error,
      statusMessage: "Paging timed out.",
    });

    expect(read(screen.getByTestId("on-call-run-how-it-ended"))).toBe(
      "Paging timed out.",
    );
  });

  test.each([
    OnCallDutyPolicyStatus.Scheduled,
    OnCallDutyPolicyStatus.Started,
    OnCallDutyPolicyStatus.Executing,
  ])(
    "one still going (%s) says nothing of an end",
    (status: OnCallDutyPolicyStatus) => {
      onItsPage({ status: status, statusMessage: "2 people were paged." });

      expect(screen.queryByTestId("on-call-run-how-it-ended")).toBeNull();
    },
  );

  test("a waiting run says what it waits for, in its row and on its page", () => {
    for (const isRunPage of [false, true]) {
      draw(
        <RunStatus
          run={run({
            status: OnCallDutyPolicyStatus.Waiting,
            statusMessage: "Waiting until working hours.",
          })}
          isRunPage={isRunPage}
        />,
      );

      expect(
        screen.getByTestId("execution-log-waiting-message"),
      ).toHaveTextContent("Waiting until working hours.");
      expect(screen.queryByTestId("on-call-run-how-it-ended")).toBeNull();
    }
  });

  /*
   * A hold OneUptime AI kept can end the run with it. The line of its
   * outcome says how then, and "Nobody was paged." again under it would
   * only repeat it.
   */
  test.each([
    [
      OnCallPolicyAiHoldOutcome.ResolvedByAI,
      "Resolved by OneUptime AI. Nobody was paged.",
    ],
    [
      OnCallPolicyAiHoldOutcome.RecoveredOnItsOwn,
      "Recovered on its own while OneUptime AI held the page.",
    ],
    [
      OnCallPolicyAiHoldOutcome.HandledByPerson,
      "Handled by a person while OneUptime AI held the page.",
    ],
  ])(
    "a hold that ended the run (%s) says how, once",
    (outcome: OnCallPolicyAiHoldOutcome, words: string) => {
      expect(onItsPage({ ...HANDLED, aiHoldOutcome: outcome })).toBe(
        `Execution Completed${words}`,
      );
      expect(saysHowItEnded({ ...HANDLED, aiHoldOutcome: outcome })).toBe(
        false,
      );
    },
  );

  test.each([
    OnCallPolicyAiHoldOutcome.HandedOff,
    OnCallPolicyAiHoldOutcome.HoldTimeRanOut,
    OnCallPolicyAiHoldOutcome.PageNowPressed,
  ])(
    "a hold the run paged after (%s) leaves it to say how it ended",
    (outcome: OnCallPolicyAiHoldOutcome) => {
      onItsPage({ ...HANDLED, aiHoldOutcome: outcome });

      expect(
        screen.getByTestId("execution-log-ai-hold-outcome"),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId("on-call-run-how-it-ended"),
      ).toBeInTheDocument();
    },
  );

  test("a page again, and an observer's page, say so in both places", () => {
    for (const said of [inItsRow, onItsPage]) {
      expect(
        said({
          status: OnCallDutyPolicyStatus.Executing,
          pageAgainNumber: 2,
        }),
      ).toContain("Paged again (2 of ");
      expect(
        said({
          status: OnCallDutyPolicyStatus.Executing,
          isObserverPage: true,
        }),
      ).toContain("Paged as observers");
    }
  });

  test("a test is marked as one in its row; on its page what triggered it has said so", () => {
    const test: Partial<OnCallDutyPolicyExecutionLog> = {
      status: OnCallDutyPolicyStatus.Executing,
      userNotificationEventType: UserNotificationEventType.TestPage,
    };

    expect(inItsRow(test)).toBe("ExecutingTest page");
    expect(onItsPage(test)).toBe("Executing");
  });

  test("a line under the pill wraps at a pill's width in a row, and at a line's length on the page", () => {
    inItsRow({
      status: OnCallDutyPolicyStatus.Executing,
      pageAgainNumber: 1,
    });
    expect(screen.getByTestId("execution-log-paged-again").className).toBe(
      ON_CALL_LOGS_WAITING_MESSAGE_CLASS_NAME,
    );

    onItsPage({ ...HANDLED, pageAgainNumber: 1 });
    expect(screen.getByTestId("execution-log-paged-again").className).toBe(
      RUN_PAGE_STATUS_LINE_CLASS_NAME,
    );
    expect(screen.getByTestId("on-call-run-how-it-ended")).toHaveClass(
      ...RUN_PAGE_STATUS_LINE_CLASS_NAME.split(" "),
    );
  });
});

/*
 * What a page asks the server for. A column a reader may not read through
 * the run fails the whole read, and the page with it: an incident episode's
 * number could not be until now.
 */
describe("what is read with a run", () => {
  const RELATIONS: Array<[string, new () => DatabaseBaseModel]> = [
    ["triggeredByIncident", Incident],
    ["triggeredByAlert", Alert],
    ["triggeredByAlertEpisode", AlertEpisode],
    ["triggeredByIncidentEpisode", IncidentEpisode],
  ];

  test.each(RELATIONS)(
    "every column asked of %s may be read through a run",
    (relation: string, modelType: new () => DatabaseBaseModel) => {
      const model: DatabaseBaseModel = new modelType();
      const asked: Array<string> = Object.keys(
        (RUN_TRIGGER_SELECT as JSONObject)[relation] as JSONObject,
      );

      expect(asked).toHaveLength(3);

      for (const column of asked) {
        const metadata: TableColumnMetadata =
          model.getTableColumnMetadata(column);

        expect({
          column,
          canReadOnRelationQuery: metadata.canReadOnRelationQuery,
        }).toEqual({ column, canReadOnRelationQuery: true });
      }
    },
  );

  test("each record is asked for with its id, which tells one deleted since from none at all", () => {
    for (const [relation] of RELATIONS) {
      expect((RUN_TRIGGER_SELECT as JSONObject)[`${relation}Id`]).toBe(true);
    }

    expect(RUN_POLICY_SELECT.onCallDutyPolicyId).toBe(true);
  });

  test("a run has every column asked for, and a person's own page every one of its trigger", () => {
    const run: OnCallDutyPolicyExecutionLog =
      new OnCallDutyPolicyExecutionLog();
    const page: UserOnCallLog = new UserOnCallLog();

    for (const select of [
      RUN_TRIGGER_SELECT,
      RUN_FIRE_DRILL_SELECT,
      RUN_POLICY_SELECT,
      RUN_STATUS_SELECT,
    ]) {
      for (const column of Object.keys(select)) {
        expect({ column, isThere: run.hasColumn(column) }).toEqual({
          column,
          isThere: true,
        });
      }
    }

    for (const column of Object.keys(RUN_TRIGGER_SELECT)) {
      expect({ column, isThere: page.hasColumn(column) }).toEqual({
        column,
        isThere: true,
      });
    }
  });
});

describe("in the reader's language", () => {
  const DELETED_LABELS: Array<string> = [
    ...RECORD_KINDS.map((kind: RecordKind): string => {
      return kind.deleted;
    }),
    "Deleted on-call policy",
  ];

  test.each(
    DASHBOARD_LANGUAGES.map((language: string) => {
      return [language];
    }),
  )("%s words every kind, and each deleted since", (language: string) => {
    for (const key of [
      ...DELETED_LABELS,
      ...RECORD_KINDS.map((kind: RecordKind): string => {
        return kind.kind;
      }),
    ]) {
      expect({
        key,
        isWorded: isWordedInDashboardLocale(key, language),
      }).toEqual({ key, isWorded: true });
    }
  });

  test("a German reads what was deleted in German", async () => {
    await i18next.changeLanguage("de");

    expect(
      read(
        draw(
          <RunTrigger
            run={runTriggeredBy(RECORD_KINDS[0]!, { isDeleted: true })}
          />,
        ),
      ),
    ).toBe("Gelöschter Vorfall");
  });

  test("on a Persian page the kind is Persian, and the number and an English title read left to right", async () => {
    await i18next.changeLanguage("fa");

    const cell: HTMLElement = draw(
      <RunTrigger
        run={runTriggeredBy(RECORD_KINDS[0]!, {
          number: 42,
          withPrefix: "INC-42",
        })}
      />,
    );

    expect(read(cell.querySelector("p"))).toBe("حادثه");
    expect(screen.getByText("INC-42")).toHaveAttribute("dir", "ltr");
    expect(screen.getByText(TITLE)).toHaveAttribute("dir", "ltr");
  });
});
