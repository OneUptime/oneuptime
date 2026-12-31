import "@testing-library/jest-dom";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import React, { ReactElement } from "react";
import { initReactI18next } from "react-i18next";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import CallLog from "../../../Models/DatabaseModels/CallLog";
import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import SmsLog from "../../../Models/DatabaseModels/SmsLog";
import CallStatus from "../../../Types/Call/CallStatus";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  getOnCallHeldLine,
  OnCallHeldChannel,
  OnCallHeldLine,
  OnCallHeldOutcome,
} from "../../../Types/OnCallDutyPolicy/OnCallHeldLine";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import SmsStatus from "../../../Types/SmsStatus";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  DASHBOARD_LANGUAGES,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * WHERE A HELD SMS OR CALL IS SEEN (#14381).
 *
 * In an alert storm a project can hold the SMS messages and calls that go
 * past what one person may get, and send one summary in their place. Nobody
 * may have to guess why a phone stayed quiet, so whoever looks finds it:
 *
 *   - on the run's Execution Timeline, under the person's Notification Sent
 *     (their other messages did go out): SMS held, or Call held;
 *   - in the project's log of SMS messages and that of calls: the row's View
 *     Status Message says why, and when its summary goes out or went out, in
 *     the reader's words. Such a row has no text of its own to open.
 *
 * The tables run as they are and hand their columns and actions to
 * ModelTable, replaced by a recorder; the cells and the dialogs are drawn
 * from the Dashboard's own locale files.
 */

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return [];
      },
      getProjectPermissions: () => {
        return [];
      },
      getGlobalPermissions: () => {
        return [];
      },
    },
  };
});

interface RecordedAction {
  title: string;
  isVisible?: ((item: unknown) => boolean) | undefined;
  onClick: (
    item: unknown,
    onCompleteAction: VoidFunction,
    onError: (error: Error) => void,
  ) => Promise<void>;
}

interface RecordedTable {
  columns: Array<{
    title?: string | undefined;
    getElement?: ((item: unknown) => ReactElement) | undefined;
  }>;
  actionButtons: Array<RecordedAction>;
}

let recorded: RecordedTable | null = null;

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: RecordedTable) => {
      recorded = props;
      return null;
    },
  };
});

import CallLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/CallLogsTable";
import SmsLogsTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationLogs/SmsLogsTable";
import ExecutionLogTimelineTable, {
  MESSAGE_HELD_LABELS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTimelineTable";

const PROJECT_ID: ObjectID = new ObjectID(
  "14381000-0000-4000-8000-0000000000c1",
);
const RUN_ID: ObjectID = new ObjectID("14381000-0000-4000-8000-0000000000c2");

const HELD_TEST_ID: string = "on-call-timeline-message-held";

const CHANNELS: ReadonlyArray<OnCallHeldChannel> = [
  OnCallPageChannel.SMS,
  OnCallPageChannel.Call,
];

function heldLine(
  channel: OnCallHeldChannel,
  outcome: Partial<OnCallHeldLine> = {},
): string {
  return getOnCallHeldLine({
    channel: channel,
    limit: channel === OnCallPageChannel.SMS ? 10 : 5,
    minutes: 5,
    outcome: OnCallHeldOutcome.Waiting,
    at: new Date("2026-12-29T14:05:00Z"),
    ...outcome,
  });
}

async function readIn(language: string): Promise<void> {
  await i18next.use(initReactI18next).init({
    lng: language,
    fallbackLng: "en",
    resources: {
      [language]: { translation: readDashboardLocale(language) },
      en: { translation: readDashboardLocale("en") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
  await i18next.changeLanguage(language);
}

beforeEach(async () => {
  recorded = null;
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  await readIn("en");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

// The table a page hands to ModelTable.
function tableOf(page: ReactElement): RecordedTable {
  recorded = null;
  render(page);
  expect(recorded).not.toBeNull();

  return recorded!;
}

function actionOf(table: RecordedTable, title: string): RecordedAction {
  const action: RecordedAction | undefined = table.actionButtons.find(
    (candidate: RecordedAction): boolean => {
      return candidate.title === title;
    },
  );

  expect(action).toBeDefined();

  return action!;
}

// What View Status Message says of a row, in the dialog it opens.
async function statusMessageOf(
  page: ReactElement,
  row: unknown,
): Promise<string> {
  const action: RecordedAction = actionOf(tableOf(page), "View Status Message");

  await act(async () => {
    await action.onClick(
      row,
      () => {},
      (error: Error) => {
        throw error;
      },
    );
  });

  const said: string = screen.getByRole("dialog").textContent || "";
  cleanup();

  return said;
}

describe("the run's Execution Timeline", () => {
  function step(
    statusMessage: string,
    status: OnCallDutyExecutionLogTimelineStatus = OnCallDutyExecutionLogTimelineStatus.NotificationSent,
  ): OnCallDutyPolicyExecutionLogTimeline {
    const line: OnCallDutyPolicyExecutionLogTimeline =
      new OnCallDutyPolicyExecutionLogTimeline();
    line.status = status;
    line.statusMessage = statusMessage;

    return line;
  }

  function drawStatus(line: OnCallDutyPolicyExecutionLogTimeline): HTMLElement {
    const table: RecordedTable = tableOf(
      <ExecutionLogTimelineTable onCallPolicyExecutionLogId={RUN_ID} />,
    );
    cleanup();

    const column: RecordedTable["columns"][number] | undefined =
      table.columns.find((candidate: { title?: string | undefined }) => {
        return candidate.title === "Status";
      });

    render(<div data-testid="cell">{column!.getElement!(line)}</div>);

    return screen.getByTestId("cell");
  }

  test.each(CHANNELS)(
    "says a person's %s was held under Notification Sent, whatever became of it since",
    (channel: OnCallHeldChannel) => {
      const label: string =
        channel === OnCallPageChannel.SMS ? "SMS held" : "Call held";

      for (const outcome of [
        {},
        {
          outcome: OnCallHeldOutcome.NotSentYet,
          words: "Error sending SMS.",
        },
        { outcome: OnCallHeldOutcome.SentInSummary, pages: 12 },
        { outcome: OnCallHeldOutcome.NotNeeded },
        {
          outcome: OnCallHeldOutcome.NotDelivered,
          words: "SMS could not be delivered.",
        },
      ]) {
        const cell: HTMLElement = drawStatus(step(heldLine(channel, outcome)));

        expect(within(cell).getByTestId(HELD_TEST_ID)).toHaveTextContent(
          new RegExp(`^${label}$`),
        );
        expect(cell).toHaveTextContent(`Notification Sent${label}`);
        cleanup();
      }

      expect(MESSAGE_HELD_LABELS[channel]).toBe(label);
    },
  );

  test("says nothing of it where nothing was held, or where the step ended another way", () => {
    for (const line of [
      step("Alert sent."),
      step(""),
      // Cut short, so it does not say what was held.
      step(heldLine(OnCallPageChannel.SMS).slice(0, 60)),
      step(
        heldLine(OnCallPageChannel.SMS),
        OnCallDutyExecutionLogTimelineStatus.SuccessfullyAcknowledged,
      ),
    ]) {
      const cell: HTMLElement = drawStatus(line);

      expect(within(cell).queryByTestId(HELD_TEST_ID)).toBeNull();
      cleanup();
    }
  });

  test("its View Status Message says why, and when the summary goes out", async () => {
    const said: string = await statusMessageOf(
      <ExecutionLogTimelineTable onCallPolicyExecutionLogId={RUN_ID} />,
      step(heldLine(OnCallPageChannel.Call)),
    );

    expect(said.replace(/\u00a0/g, " ")).toContain(
      "Call held: this person had reached the project's limit of 5 calls in 5 minutes.",
    );
    expect(said).toContain("It goes out in one summary soon after");
  });

  test("and when it is tried again, once a try did not get through", async () => {
    const said: string = await statusMessageOf(
      <ExecutionLogTimelineTable onCallPolicyExecutionLogId={RUN_ID} />,
      step(
        heldLine(OnCallPageChannel.Call, {
          outcome: OnCallHeldOutcome.NotSentYet,
          words: "Twilio took too long to answer.",
        }),
      ),
    );

    expect(said).toContain(
      "Its summary could not be sent yet. OneUptime tries again soon after",
    );
    expect(said).toContain("Last try: Twilio took too long to answer.");
  });

  test.each(DASHBOARD_LANGUAGES)(
    "in the reader's words: %s",
    async (language: string) => {
      await readIn(language);

      const locale: Record<string, string> = readDashboardLocale(language);

      for (const channel of CHANNELS) {
        const cell: HTMLElement = drawStatus(step(heldLine(channel)));
        const label: string | undefined = locale[MESSAGE_HELD_LABELS[channel]];

        expect(label).toBeTruthy();
        expect(within(cell).getByTestId(HELD_TEST_ID)).toHaveTextContent(
          label!,
        );
        cleanup();
      }
    },
  );
});

describe("the project's log of SMS messages, and that of calls", () => {
  function smsRow(values: Partial<SmsLog>): SmsLog {
    return Object.assign(new SmsLog(), values);
  }

  function callRow(values: Partial<CallLog>): CallLog {
    return Object.assign(new CallLog(), values);
  }

  test("a held one has no text of its own to open; one that went out has", () => {
    const sms: RecordedAction = actionOf(
      tableOf(<SmsLogsTable />),
      "View SMS Text",
    );

    expect(
      sms.isVisible!(
        smsRow({
          status: SmsStatus.Held,
          statusMessage: heldLine(OnCallPageChannel.SMS),
        }),
      ),
    ).toBe(false);
    expect(sms.isVisible!(smsRow({ smsText: "Disk is full." }))).toBe(true);
    cleanup();

    const call: RecordedAction = actionOf(
      tableOf(<CallLogsTable />),
      "View Call Text",
    );

    // What a call says is any JSON (CallRequest), which the model types as such.
    for (const said of [{}, { callData: {} as JSON }]) {
      expect(
        call.isVisible!(
          callRow({
            status: CallStatus.Held,
            statusMessage: heldLine(OnCallPageChannel.Call),
            ...said,
          }),
        ),
      ).toBe(false);
    }

    expect(
      call.isVisible!(
        callRow({
          callData: { data: [{ sayMessage: "Hi" }] } as unknown as JSON,
        }),
      ),
    ).toBe(true);
  });

  test("View Status Message says why it was held, and which summary told of it", async () => {
    const summed: Partial<OnCallHeldLine> = {
      outcome: OnCallHeldOutcome.SentInSummary,
      pages: 12,
    };

    const sms: string = await statusMessageOf(
      <SmsLogsTable />,
      smsRow({
        status: SmsStatus.SentInSummary,
        statusMessage: heldLine(OnCallPageChannel.SMS, summed),
      }),
    );

    expect(sms.replace(/\u00a0/g, " ")).toContain(
      "SMS held: this person had reached the project's limit of 10 SMS messages in 5 minutes. It went out at",
    );
    expect(sms.replace(/\u00a0/g, " ")).toContain(
      "in one summary of 12 pages.",
    );

    const call: string = await statusMessageOf(
      <CallLogsTable />,
      callRow({
        status: CallStatus.Skipped,
        statusMessage: heldLine(OnCallPageChannel.Call, {
          outcome: OnCallHeldOutcome.NotNeeded,
        }),
      }),
    );

    expect(call.replace(/\u00a0/g, " ")).toContain(
      "Call held: this person had reached the project's limit of 5 calls in 5 minutes. Nobody needed it any more once its summary was due, so it was not sent.",
    );
  });

  test("and says any other line as the on-call logs do, or as the provider said it", async () => {
    expect(
      await statusMessageOf(
        <SmsLogsTable />,
        smsRow({
          status: SmsStatus.Sent,
          statusMessage: "Message ID: SM1342fe1b2c904d1ab04f0fc7a58abca9",
        }),
      ),
    ).toContain("Sent with message ID SM1342fe1b2c904d1ab04f0fc7a58abca9.");
    expect(
      await statusMessageOf(
        <CallLogsTable />,
        callRow({
          status: CallStatus.Error,
          statusMessage: "The number is not valid.",
        }),
      ),
    ).toContain("The number is not valid.");
  });

  test("in the reader's language: German", async () => {
    await readIn("de");

    const said: string = await statusMessageOf(
      <SmsLogsTable />,
      smsRow({
        status: SmsStatus.Skipped,
        statusMessage: heldLine(OnCallPageChannel.SMS, {
          outcome: OnCallHeldOutcome.NotNeeded,
        }),
      }),
    );

    expect(said).toContain(
      "Als die Zusammenfassung fällig war, brauchte niemand mehr diese Alarmierung, daher wurde sie nicht gesendet.",
    );
    expect(said).not.toContain("this person had reached");
  });
});
