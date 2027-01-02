import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * THE CASE'S ONEUPTIME AI CARD, AS THE RESPONDER'S LOG (#10352): while
 * OneUptime AI works the case, the section under the triage follows it,
 * reading where it stands every 10 seconds.
 *
 * #12692: that read ran on a setInterval of its own, on and on in a tab left
 * hidden for as long as OneUptime AI worked the case - or waited for a
 * person, for hours if nobody came. It runs on useVisibilityAwareInterval
 * now: nothing while the tab is hidden, once when it is shown again, and
 * nothing more while a read outlasts the 10 seconds. Drawn for real; only
 * the read of where it stands (SecurityCaseApi.getAiResponse) is stood in
 * for.
 */

const getAiResponseMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

// The Markdown viewer, as a stand-in that shows what it was handed.
jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  const mockReact: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: { text: string; safeMode?: boolean }) => {
      return mockReact.createElement(
        "div",
        {
          "data-testid": "markdown",
          "data-safe-mode": String(props.safeMode === true),
        },
        props.text,
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/SecurityCaseApi",
  () => {
    return {
      __esModule: true,
      default: {
        getAiResponse: (...args: Array<unknown>) => {
          return getAiResponseMock(...args);
        },
      },
    };
  },
);

import SecurityCaseAiResponseSection, {
  SECURITY_CASE_AI_RESPONSE_POLL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/AiResponse/SecurityCaseAiResponseSection";
import { SECURITY_CASE_AI_RESPONSE_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/AiResponse/SecurityCaseAiResponseCopy";
import {
  parseSecurityCaseAiResponse,
  SecurityCaseAiResponseView,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/AiResponse/SecurityCaseAiResponseModel";
import SecurityCase from "../../../Models/DatabaseModels/SecurityCase";
import ObjectID from "../../../Types/ObjectID";
import {
  SecurityCaseAiActionKind,
  SecurityCaseAiActionStatus,
  SecurityCaseAiResponseState,
} from "../../../Types/SecurityCase/SecurityCaseAi";

const MINUTE: number = 60_000;
const CASE_ID: string = "20000000-0000-4000-8000-000000000077";

// Where OneUptime AI stands on the case, as the server answers it.
function standing(
  state: SecurityCaseAiResponseState,
): SecurityCaseAiResponseView {
  return parseSecurityCaseAiResponse({
    isOn: true,
    state: state,
    tookCaseAt: "2026-12-01T10:00:00.000Z",
    actions: [],
  });
}

function reads(): number {
  return getAiResponseMock.mock.calls.length;
}

async function drawSection(): Promise<void> {
  const row: SecurityCase = new SecurityCase();
  row._id = CASE_ID;

  await act(async () => {
    render(
      <MemoryRouter>
        <SecurityCaseAiResponseSection securityCase={row} />
      </MemoryRouter>,
    );
  });
  await advance(0);
}

// From now on a read answers only when the test says, with this answer.
function holdReads(answer: SecurityCaseAiResponseView): Array<() => void> {
  const answers: Array<() => void> = [];

  getAiResponseMock.mockImplementation(() => {
    return new Promise((resolve: (value: unknown) => void) => {
      answers.push((): void => {
        resolve(answer);
      });
    });
  });

  return answers;
}

beforeEach(() => {
  jest.useFakeTimers();
  // Each read comes exactly on its interval: no spread either way.
  tickOnTheInterval();
  getAiResponseMock.mockReset();
  getAiResponseMock.mockResolvedValue(
    standing(SecurityCaseAiResponseState.Working),
  );
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

/*
 * What the model wrote of a case is shaped by what it read: the alerts of
 * whoever attacked. Nothing in it is a link to click or an image to load.
 */
test("the report a case is closed with is Markdown in safe mode", async () => {
  getAiResponseMock.mockResolvedValue(
    parseSecurityCaseAiResponse({
      isOn: true,
      state: SecurityCaseAiResponseState.WaitingForPeople,
      tookCaseAt: "2026-12-01T10:00:00.000Z",
      actions: [
        {
          _id: "20000000-0000-4000-8000-000000000078",
          kind: SecurityCaseAiActionKind.CloseCase,
          status: SecurityCaseAiActionStatus.Asked,
          report: "Closed: see [the runbook](https://example.com).",
        },
      ],
    }),
  );
  await drawSection();

  const report: HTMLElement = within(
    screen.getByTestId(`${SECURITY_CASE_AI_RESPONSE_TEST_ID}-report`),
  ).getByTestId("markdown");

  expect(report).toHaveTextContent("see [the runbook](https://example.com)");
  expect(report).toHaveAttribute("data-safe-mode", "true");
});

describe("the section, while OneUptime AI works the case", () => {
  test("reads where it stands every 10 seconds, and no more once it has handed the case to people", async () => {
    await drawSection();
    expect(screen.getByTestId(SECURITY_CASE_AI_RESPONSE_TEST_ID)).toBeVisible();
    expect(reads()).toBe(1);
    expect(getAiResponseMock).toHaveBeenCalledWith(new ObjectID(CASE_ID));

    await advance(SECURITY_CASE_AI_RESPONSE_POLL_MS - 1_000);
    expect(reads()).toBe(1);
    await advance(1_000);
    expect(reads()).toBe(2);

    getAiResponseMock.mockResolvedValue(
      standing(SecurityCaseAiResponseState.HandedToPeople),
    );
    await advance(SECURITY_CASE_AI_RESPONSE_POLL_MS);
    expect(reads()).toBe(3);

    await advance(10 * MINUTE);
    expect(reads()).toBe(3);
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again 10 seconds later", async () => {
    // Waiting for a person: OneUptime AI still works the case.
    getAiResponseMock.mockResolvedValue(
      standing(SecurityCaseAiResponseState.WaitingForPeople),
    );
    await drawSection();
    expect(reads()).toBe(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(reads()).toBe(1);

    await setTabVisibility("visible");
    expect(reads()).toBe(2);

    await advance(SECURITY_CASE_AI_RESPONSE_POLL_MS - 1_000);
    expect(reads()).toBe(2);
    await advance(1_000);
    expect(reads()).toBe(3);
  });

  test("a read that outlasts the 10 seconds is left to land: no read starts on top of it", async () => {
    await drawSection();
    expect(reads()).toBe(1);
    const answers: Array<() => void> = holdReads(
      standing(SecurityCaseAiResponseState.Working),
    );

    await advance(SECURITY_CASE_AI_RESPONSE_POLL_MS);
    expect(reads()).toBe(2);

    // A minute goes by while it runs: not a read among them.
    await advance(MINUTE);
    expect(reads()).toBe(2);

    await act(async () => {
      answers.shift()!();
    });
    await advance(0);
    expect(screen.getByTestId(SECURITY_CASE_AI_RESPONSE_TEST_ID)).toBeVisible();

    // The next 10 seconds read once more, not the six it skipped.
    await advance(SECURITY_CASE_AI_RESPONSE_POLL_MS);
    expect(reads()).toBe(3);
  });
});
