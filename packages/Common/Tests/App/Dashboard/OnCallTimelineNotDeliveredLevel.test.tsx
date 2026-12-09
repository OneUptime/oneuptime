import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A RUN'S TIMELINE SAYS NO PAGE OF A LEVEL WAS DELIVERED, AND THAT THE
 * POLICY DID NOT WAIT FOR IT (#12945).
 *
 * Every page a level sent was reported undelivered - an SMS the carrier
 * could not deliver, a call that failed - so the run moved on to the next
 * level at once (OnCallUndeliveredLevel), and the level wrote a line of its
 * own. On the run's Execution Timeline that row names nobody: where a
 * person would be, it says no page at the level was delivered - the rows of
 * the people it paged say how each failed - with "Moved on at once" under
 * it, as under a level that paged nobody.
 *
 * The table is replaced by a recorder so the columns can be read and each
 * cell drawn for real (as in OnCallTimelineEmptyLevel.test.tsx).
 */

const modelTableMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: unknown): ReactElement => {
      modelTableMock(props);
      return <div data-testid="model-table" />;
    },
  };
});

import ExecutionLogTimelineTable, {
  LEVEL_NOT_DELIVERED_LABEL,
  MOVED_ON_AT_ONCE_LABEL,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTimelineTable";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLogTimeline from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyExecutionLogTimelineStatus from "../../../Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import { ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE } from "../../../Types/OnCallDutyPolicy/OnCallUndeliveredLevel";

const RUN_ID: string = "aaaaaaaa-0000-4000-8000-000000000002";
const RULE_ID: string = "aaaaaaaa-0000-4000-8000-000000000003";

interface RecordedColumn {
  title: string;
  getElement?: (item: unknown) => ReactElement;
}

interface RecordedTable {
  columns: Array<RecordedColumn>;
}

beforeEach(() => {
  modelTableMock.mockReset();
});

afterEach(() => {
  cleanup();
});

// The "Notification Sent To" cell of a row, drawn for real.
function drawSentTo(item: OnCallDutyPolicyExecutionLogTimeline): void {
  render(
    <ExecutionLogTimelineTable
      onCallPolicyExecutionLogId={new ObjectID(RUN_ID)}
    />,
  );

  const calls: Array<Array<unknown>> = modelTableMock.mock.calls as Array<
    Array<unknown>
  >;
  const recorded: RecordedTable = calls[calls.length - 1]![0] as RecordedTable;
  cleanup();

  const column: RecordedColumn | undefined = recorded.columns.find(
    (candidate: RecordedColumn): boolean => {
      return candidate.title === "Notification Sent To";
    },
  );

  render(column!.getElement!(item));
}

// The level's own line: no person, no schedule, no team.
function notDeliveredLine(): OnCallDutyPolicyExecutionLogTimeline {
  const line: OnCallDutyPolicyExecutionLogTimeline =
    new OnCallDutyPolicyExecutionLogTimeline();
  line.status = OnCallDutyExecutionLogTimelineStatus.Skipped;
  line.statusMessage = ON_CALL_LEVEL_NOT_DELIVERED_TIMELINE_MESSAGE;
  line.onCallDutyPolicyId = new ObjectID(
    "aaaaaaaa-0000-4000-8000-000000000004",
  );
  line.onCallDutyPolicyEscalationRuleId = new ObjectID(RULE_ID);

  const rule: OnCallDutyPolicyEscalationRule =
    new OnCallDutyPolicyEscalationRule();
  rule._id = RULE_ID;
  rule.name = "Level 1";
  line.onCallDutyPolicyEscalationRule = rule;

  return line;
}

describe("the Execution Timeline's row for a level none of whose pages was delivered", () => {
  test("says no page at the level was delivered, and that the policy moved on at once", () => {
    drawSentTo(notDeliveredLine());

    expect(
      screen.getByTestId("on-call-timeline-level-not-delivered"),
    ).toHaveTextContent(LEVEL_NOT_DELIVERED_LABEL);
    expect(
      screen.getByTestId("on-call-timeline-moved-on-at-once"),
    ).toHaveTextContent(MOVED_ON_AT_ONCE_LABEL);
    expect(LEVEL_NOT_DELIVERED_LABEL).toBe(
      "No page at this level was delivered",
    );
  });

  test("is not read as a level that paged nobody, nor as a dash", () => {
    drawSentTo(notDeliveredLine());

    expect(
      screen.queryByTestId("on-call-timeline-level-paged-nobody"),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("-")).not.toBeInTheDocument();
  });
});
