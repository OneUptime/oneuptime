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
} from "@testing-library/react";
import * as React from "react";

/*
 * WHILE ONEUPTIME AI HOLDS THE PAGE: the AI Investigation card of an incident
 * or alert says AI is on it and when on-call paging starts unless AI
 * resolves it first, with Page now for anyone who wants a person at once.
 *
 * Driven through the real notice; only the reads of the held runs
 * (ModelAPI.getList) and Page now's request (API.post) are stubbed, and what
 * each asks for is asserted. The reader's permissions are stubbed where they
 * matter ("who it reads for"); elsewhere the snapshot has not landed, and the
 * notice asks, as it does then.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en", resolvedLanguage: "en" },
      };
    },
  };
});

import AiHoldNotice, {
  AI_HOLD_NOTICE_REFRESH_MS,
  AI_HOLD_NOTICE_TEST_ID,
  PAGE_NOW_LOCKED_SENTENCE,
  PAGE_NOW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/AiHoldNotice";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { OnCallPolicyAiHoldOutcome } from "../../../Types/OnCallDutyPolicy/OnCallPolicyAiHold";
import Permission from "../../../Types/Permission";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import User from "../../../UI/Utils/User";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

const INCIDENT_ID: ObjectID = new ObjectID(
  "a1a00000-0000-4000-8000-000000000001",
);
const ALERT_ID: ObjectID = new ObjectID("a1a00000-0000-4000-8000-000000000002");

// A class that draws a box: a wash, a frame, a shadow or a ring.
const BOX_CLASS: RegExp = /^(?:bg-(?!transparent)|border(?:-|$)|shadow|ring-)/;
const COMMON_HEADERS: Record<string, string> = {
  tenantid: "a1a00000-0000-4000-8000-0000000000aa",
};

interface ListArgs {
  modelType: unknown;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
}

interface PostArgs {
  url: URL;
  data: JSONObject;
  headers: Record<string, string>;
}

// What each read answers, in turn; the last one stays.
let holds: Array<Array<Date> | Error> = [];
let lastHold: Array<Date> | Error = [];
let pageNowAnswer: HTTPResponse<JSONObject> | HTTPErrorResponse;

let reads: Array<ListArgs> = [];
let posts: Array<PostArgs> = [];

function heldUntil(...moments: Array<Date>): Array<Date> {
  return moments;
}

// What the server answers a read of the held runs: one run for each moment.
function heldRuns(moments: Array<Date>): {
  data: Array<OnCallDutyPolicyExecutionLog>;
  count: number;
  skip: number;
  limit: number;
} {
  return {
    data: moments.map((pagingStartsAt: Date) => {
      const run: OnCallDutyPolicyExecutionLog =
        new OnCallDutyPolicyExecutionLog();
      run.id = ObjectID.generate();
      run.pagingStartsAt = pagingStartsAt;
      return run;
    }),
    count: moments.length,
    skip: 0,
    limit: 1,
  };
}

beforeEach(() => {
  reads = [];
  posts = [];
  holds = [];
  lastHold = [];
  pageNowAnswer = new HTTPResponse<JSONObject>(200, { startedRuns: 1 }, {});
  /*
   * The read every 15 seconds is spread by up to 10% either way; pinned at
   * the middle, it comes exactly on its interval, as these tests expect.
   */
  tickOnTheInterval();

  jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue(COMMON_HEADERS);

  jest.spyOn(ModelAPI, "getList").mockImplementation((async (
    args: ListArgs,
  ) => {
    reads.push(args);
    const answer: Array<Date> | Error = holds.shift() || lastHold;

    if (answer instanceof Error) {
      throw answer;
    }

    return heldRuns(answer);
  }) as never);

  jest.spyOn(API, "post").mockImplementation((async (args: PostArgs) => {
    posts.push(args);
    return pageNowAnswer;
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

function shownTime(at: Date): string {
  return OneUptimeDate.getLocalTimeString(at, {
    use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
  });
}

describe("with nothing held", () => {
  test("shows nothing, having asked for the incident's held pages", async () => {
    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    await waitFor(() => {
      expect(reads).toHaveLength(1);
    });
    await settle();

    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
    expect(reads[0]!.modelType).toBe(OnCallDutyPolicyExecutionLog);
    expect(reads[0]!.query).toEqual({
      triggeredByIncidentId: INCIDENT_ID,
      status: OnCallDutyPolicyStatus.Waiting,
      aiHoldOutcome: OnCallPolicyAiHoldOutcome.Holding,
    });
    // The first page to start is the one that says when paging starts.
    expect(reads[0]!.sort).toEqual({ pagingStartsAt: SortOrder.Ascending });
    expect(reads[0]!.limit).toBe(1);
    expect(reads[0]!.select).toEqual({ _id: true, pagingStartsAt: true });
  });

  test("an alert's card asks for that alert's held pages", async () => {
    render(<AiHoldNotice subjectType="alert" subjectId={ALERT_ID} />);

    await waitFor(() => {
      expect(reads).toHaveLength(1);
    });

    expect(reads[0]!.query).toEqual({
      triggeredByAlertId: ALERT_ID,
      status: OnCallDutyPolicyStatus.Waiting,
      aiHoldOutcome: OnCallPolicyAiHoldOutcome.Holding,
    });
  });

  test("a reader who may not read on-call runs sees no notice", async () => {
    lastHold = new Error("You do not have permission to read.");

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    await waitFor(() => {
      expect(reads).toHaveLength(1);
    });
    await settle();

    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
  });

  test("reads nothing more while nothing is held", async () => {
    jest.useFakeTimers();

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await settle();

    await act(async () => {
      jest.advanceTimersByTime(AI_HOLD_NOTICE_REFRESH_MS * 3);
    });

    expect(reads).toHaveLength(1);
  });
});

/*
 * Only a reader who certainly may not read on-call runs is spared the read:
 * the server would refuse it on every incident and alert they open.
 */
describe("who it reads for", () => {
  function signInWith(permissions: Array<Permission>): void {
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue(permissions);
    // The rows PermissionGate reads the blocks from: none.
    jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);
  }

  test("a reader who may not read on-call runs is spared the read, held page or not", async () => {
    // May work alerts, but not read on-call runs.
    signInWith([Permission.AlertMember]);
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="alert" subjectId={ALERT_ID} />);
    await settle();

    expect(reads).toHaveLength(0);
    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
  });

  test("a reader who may read on-call runs is told", async () => {
    signInWith([Permission.OnCallViewer]);
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    expect(
      await screen.findByTestId(AI_HOLD_NOTICE_TEST_ID),
    ).toBeInTheDocument();
    expect(reads).toHaveLength(1);
  });

  test("while the reader's permissions are still on their way, it asks: the server decides", async () => {
    signInWith([]);
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    expect(
      await screen.findByTestId(AI_HOLD_NOTICE_TEST_ID),
    ).toBeInTheDocument();
    expect(reads).toHaveLength(1);
  });
});

describe("while OneUptime AI holds the page", () => {
  test("says AI is on it, and when paging starts unless AI resolves the incident", async () => {
    const pagingStartsAt: Date = new Date(Date.now() + 8 * 60 * 1000);
    lastHold = heldUntil(pagingStartsAt);

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    const notice: HTMLElement = await screen.findByTestId(
      AI_HOLD_NOTICE_TEST_ID,
    );

    expect(notice).toHaveTextContent("OneUptime AI is on it");
    expect(notice).toHaveTextContent(
      `On-call paging starts at ${shownTime(pagingStartsAt)} unless OneUptime AI resolves this incident first.`,
    );
    expect(screen.getByTestId("ai-hold-page-now")).toHaveTextContent(
      "Page now",
    );
    // Read out as it changes, without taking the reader's focus.
    expect(notice).toHaveAttribute("aria-live", "polite");
  });

  test("on an alert, says the alert", async () => {
    const pagingStartsAt: Date = new Date(Date.now() + 5 * 60 * 1000);
    lastHold = heldUntil(pagingStartsAt);

    render(<AiHoldNotice subjectType="alert" subjectId={ALERT_ID} />);

    expect(await screen.findByTestId(AI_HOLD_NOTICE_TEST_ID)).toHaveTextContent(
      `On-call paging starts at ${shownTime(pagingStartsAt)} unless OneUptime AI resolves this alert first.`,
    );
  });

  test("reads again every few seconds, and goes once AI resolves it", async () => {
    jest.useFakeTimers();
    holds = [heldUntil(new Date(Date.now() + 8 * 60 * 1000))];
    lastHold = [];

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await settle();

    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();

    await act(async () => {
      jest.advanceTimersByTime(AI_HOLD_NOTICE_REFRESH_MS);
    });
    await settle();

    expect(reads).toHaveLength(2);
    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();

    // Nothing held: it stops reading.
    await act(async () => {
      jest.advanceTimersByTime(AI_HOLD_NOTICE_REFRESH_MS * 3);
    });

    expect(reads).toHaveLength(2);
  });

  test("keeps reading while AI still holds it", async () => {
    jest.useFakeTimers();
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await settle();

    /*
     * One interval at a time, each read answered before the next is due: a
     * read still on its way when the next comes round is left to land.
     */
    await advance(AI_HOLD_NOTICE_REFRESH_MS);
    await advance(AI_HOLD_NOTICE_REFRESH_MS);

    expect(reads.length).toBeGreaterThanOrEqual(3);
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();
  });
});

/*
 * #12692: THE HOLD IS READ AGAIN ONLY WHILE ITS TAB IS SHOWN. The read every
 * 15 seconds ran on a setInterval of its own, on and on in a tab left hidden
 * - an incident's page is one people leave open - for as long as AI held
 * the page. It runs on useVisibilityAwareInterval now: nothing while the tab
 * is hidden, once when it is shown again, and nothing more while a read
 * outlasts the 15 seconds.
 */
describe("while its tab is hidden", () => {
  const MINUTE: number = 60_000;

  test("hidden for an hour it reads nothing; shown again, once at once, and again 15 seconds later", async () => {
    jest.useFakeTimers();
    lastHold = heldUntil(new Date(Date.now() + 8 * MINUTE));

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await settle();
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();
    expect(reads).toHaveLength(1);

    await setTabVisibility("hidden");
    await advance(60 * MINUTE);
    expect(reads).toHaveLength(1);

    await setTabVisibility("visible");
    expect(reads).toHaveLength(2);

    await advance(AI_HOLD_NOTICE_REFRESH_MS - 1_000);
    expect(reads).toHaveLength(2);
    await advance(1_000);
    expect(reads).toHaveLength(3);
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();
  });

  test("a read that outlasts the 15 seconds is left to land: no read starts on top of it", async () => {
    jest.useFakeTimers();
    const held: Array<Date> = heldUntil(new Date(Date.now() + 8 * MINUTE));
    lastHold = held;

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await settle();
    expect(reads).toHaveLength(1);

    // From now on a read answers only when the test says: still held.
    const answers: Array<() => void> = [];
    jest.spyOn(ModelAPI, "getList").mockImplementation(((args: ListArgs) => {
      reads.push(args);

      return new Promise((resolve: (value: unknown) => void) => {
        answers.push((): void => {
          resolve(heldRuns(held));
        });
      });
    }) as never);

    await advance(AI_HOLD_NOTICE_REFRESH_MS);
    expect(reads).toHaveLength(2);

    // A minute goes by while it runs: not a read among them.
    await advance(4 * AI_HOLD_NOTICE_REFRESH_MS);
    expect(reads).toHaveLength(2);

    await act(async () => {
      answers.shift()!();
    });
    await settle();
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();

    // The next 15 seconds read once more, not the four it skipped.
    await advance(AI_HOLD_NOTICE_REFRESH_MS);
    expect(reads).toHaveLength(3);
  });
});

describe("Page now", () => {
  test("asks for the incident's pages to start, and the notice goes once they have", async () => {
    holds = [heldUntil(new Date(Date.now() + 8 * 60 * 1000))];
    lastHold = [];

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    fireEvent.click(await screen.findByTestId("ai-hold-page-now"));

    await waitFor(() => {
      expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
    });

    expect(posts).toHaveLength(1);
    expect(posts[0]!.url.toString()).toMatch(/\/ai-first-responder\/page-now$/);
    expect(posts[0]!.data).toEqual({ incidentId: INCIDENT_ID.toString() });
    expect(posts[0]!.headers).toEqual(COMMON_HEADERS);
    // It read the hold again once the pages had started.
    expect(reads).toHaveLength(2);
  });

  test("for an alert, sends the alert", async () => {
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="alert" subjectId={ALERT_ID} />);

    fireEvent.click(await screen.findByTestId("ai-hold-page-now"));

    await waitFor(() => {
      expect(posts).toHaveLength(1);
    });

    expect(posts[0]!.data).toEqual({ alertId: ALERT_ID.toString() });
  });

  test("refused, says why and keeps the notice to try again", async () => {
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));
    pageNowAnswer = new HTTPErrorResponse(
      403,
      { message: "You need permission to page on-call policies to page now." },
      {},
    );

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    fireEvent.click(await screen.findByTestId("ai-hold-page-now"));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "You need permission to page on-call policies to page now.",
    );
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();
    expect(screen.getByTestId("ai-hold-page-now")).not.toBeDisabled();
  });
});

/*
 * One flat card: the notice is said the way the card says everything that
 * is not the report (InvestigationNotice) - a mark, a sentence and a
 * quieter line, Page now under them - never a tinted, bordered box inside
 * the card (#5351's notice was one; the browser half is the EventOverview
 * suite's "one flat AI investigation card", which reads it with ?hold=1).
 */
describe("drawn as the card draws a notice", () => {
  test("a mark, then what is happening, then when paging starts, then Page now", async () => {
    const pagingStartsAt: Date = new Date(Date.now() + 8 * 60 * 1000);
    lastHold = heldUntil(pagingStartsAt);

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    const notice: HTMLElement = await screen.findByTestId(
      AI_HOLD_NOTICE_TEST_ID,
    );
    const words: Array<string> = Array.from(notice.querySelectorAll("p")).map(
      (paragraph: HTMLParagraphElement): string => {
        return paragraph.textContent || "";
      },
    );

    expect(words).toEqual([
      "OneUptime AI is on it",
      `On-call paging starts at ${shownTime(pagingStartsAt)} unless OneUptime AI resolves this incident first.`,
    ]);
    // The mark comes first, Page now last.
    expect(notice.querySelector("svg")).not.toBeNull();
    expect(
      screen
        .getByTestId("ai-hold-notice-actions")
        .contains(screen.getByTestId(PAGE_NOW_TEST_ID)),
    ).toBe(true);
  });

  test("nothing in it is a box: no wash, frame or shadow outside Page now", async () => {
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="alert" subjectId={ALERT_ID} />);

    const notice: HTMLElement = await screen.findByTestId(
      AI_HOLD_NOTICE_TEST_ID,
    );
    const boxClasses: Array<string> = [notice, ...notice.querySelectorAll("*")]
      .filter((element: Element): boolean => {
        return !element.closest("button");
      })
      .flatMap((element: Element): Array<string> => {
        return Array.from(element.classList).filter(
          (className: string): boolean => {
            return BOX_CLASS.test(className);
          },
        );
      });

    expect(boxClasses).toEqual([]);
  });
});

/*
 * Page now takes the permission to page an on-call policy by hand, as the
 * server asks it (AiFirstResponderAPI). A Viewer or an On-Call Viewer may
 * read the hold - they are told AI is on it - but pressing Page now was
 * only ever refused: it is locked for them, saying why, as every locked
 * action is.
 */
describe("Page now for who may not page", () => {
  function signInWith(permissions: Array<Permission>): void {
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue(permissions);
    jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue(null);
  }

  test.each([
    ["a Viewer", Permission.Viewer],
    ["an On-Call Viewer", Permission.OnCallViewer],
  ] as Array<[string, Permission]>)(
    "%s is told AI is on it, with Page now locked, saying why - and pressing it sends nothing",
    async (_name: string, permission: Permission) => {
      signInWith([permission]);
      lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

      render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

      await screen.findByTestId(AI_HOLD_NOTICE_TEST_ID);
      const pageNow: HTMLElement = screen.getByTestId(PAGE_NOW_TEST_ID);

      expect(pageNow).toBeDisabled();
      expect(pageNow).toHaveAttribute("aria-disabled", "true");

      // Why, where every locked action says it: on the wrapper's tooltip.
      fireEvent.mouseEnter(
        screen.getByTestId(`${PAGE_NOW_TEST_ID}-disabled-wrapper`),
      );
      await waitFor(() => {
        expect(screen.getByRole("tooltip")).toHaveTextContent(
          "You do not have permission to page on-call policies.",
        );
      });
      /*
       * The permission by what it allows, as the custom role picker names
       * it - never the row it writes ("Create On-Call Duty Policy Execution
       * Log", as #5412's UI review found it).
       */
      expect(screen.getByRole("tooltip")).toHaveTextContent(
        "You need this permission: Execute On-Call Policies.",
      );
      expect(screen.getByRole("tooltip").textContent).not.toContain(
        "Execution Log",
      );

      fireEvent.click(pageNow);
      await settle();

      expect(posts).toHaveLength(0);
    },
  );

  test.each([
    ["a Project Member", Permission.ProjectMember],
    ["an On-Call Member", Permission.OnCallMember],
    [
      "someone given Execute On-Call Policies",
      Permission.CreateProjectOnCallDutyPolicyExecutionLog,
    ],
  ] as Array<[string, Permission]>)(
    "%s may press it",
    async (_name: string, permission: Permission) => {
      signInWith([permission, Permission.OnCallViewer]);
      lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

      render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

      await screen.findByTestId(AI_HOLD_NOTICE_TEST_ID);

      expect(screen.getByTestId(PAGE_NOW_TEST_ID)).not.toBeDisabled();
      expect(
        screen.queryByTestId(`${PAGE_NOW_TEST_ID}-disabled-wrapper`),
      ).toBeNull();
    },
  );

  test("while the reader's permissions are still on their way it may be pressed: the server decides", async () => {
    signInWith([]);
    lastHold = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);

    fireEvent.click(await screen.findByTestId(PAGE_NOW_TEST_ID));

    await waitFor(() => {
      expect(posts).toHaveLength(1);
    });
  });

  test("the words of the lock are a whole sentence of their own, to translate", () => {
    expect(PAGE_NOW_LOCKED_SENTENCE).toBe(
      "You do not have permission to page on-call policies.",
    );
  });
});

/*
 * Only the newest read's answer lands. The read every 15 seconds could be
 * on its way when Page now was pressed, answer after the read Page now made
 * once the pages had started, and bring the notice back - with Page now -
 * until the next read 15 seconds later.
 */
describe("a read that answers late", () => {
  interface PendingRead {
    resolve: (moments: Array<Date>) => void;
  }

  let pending: Array<PendingRead> = [];

  // Every read waits until the test answers it, in the order it chooses.
  function holdReadsOpen(): void {
    pending = [];
    jest.spyOn(ModelAPI, "getList").mockImplementation(((args: ListArgs) => {
      reads.push(args);

      return new Promise((resolve: (value: unknown) => void) => {
        pending.push({
          resolve: (moments: Array<Date>): void => {
            resolve({
              data: moments.map((pagingStartsAt: Date) => {
                const run: OnCallDutyPolicyExecutionLog =
                  new OnCallDutyPolicyExecutionLog();
                run.id = ObjectID.generate();
                run.pagingStartsAt = pagingStartsAt;
                return run;
              }),
              count: moments.length,
              skip: 0,
              limit: 1,
            });
          },
        });
      });
    }) as never);
  }

  async function answer(index: number, moments: Array<Date>): Promise<void> {
    await act(async () => {
      pending[index]!.resolve(moments);
      await Promise.resolve();
    });
    await settle();
  }

  test("a refresh on its way when Page now is pressed never brings the notice back", async () => {
    jest.useFakeTimers();
    holdReadsOpen();
    const held: Array<Date> = heldUntil(new Date(Date.now() + 8 * 60 * 1000));

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await answer(0, held);
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();

    // The refresh every 15 seconds goes out, and has not answered yet.
    await act(async () => {
      jest.advanceTimersByTime(AI_HOLD_NOTICE_REFRESH_MS);
    });
    expect(reads).toHaveLength(2);

    // Page now: the pages start, and the notice reads again - nothing held.
    fireEvent.click(screen.getByTestId(PAGE_NOW_TEST_ID));
    await settle();
    expect(posts).toHaveLength(1);
    expect(reads).toHaveLength(3);
    await answer(2, []);
    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();

    // The refresh from before Page now answers last: still held, it said.
    await answer(1, held);

    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
  });

  test("a refresh that answers while Page now is on its way is not the news either", async () => {
    jest.useFakeTimers();
    holdReadsOpen();
    const held: Array<Date> = heldUntil(new Date(Date.now() + 8 * 60 * 1000));
    let finishPageNow: (() => void) | null = null;

    jest.spyOn(API, "post").mockImplementation(((args: PostArgs) => {
      posts.push(args);
      return new Promise((resolve: (value: unknown) => void) => {
        finishPageNow = (): void => {
          resolve(new HTTPResponse<JSONObject>(200, { startedRuns: 1 }, {}));
        };
      });
    }) as never);

    render(<AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />);
    await answer(0, held);

    await act(async () => {
      jest.advanceTimersByTime(AI_HOLD_NOTICE_REFRESH_MS);
    });
    fireEvent.click(screen.getByTestId(PAGE_NOW_TEST_ID));
    await settle();

    // The refresh answers before Page now does: it is dropped.
    await answer(1, held);
    expect(screen.getByTestId(PAGE_NOW_TEST_ID)).toBeDisabled();

    // While Page now is on its way, the refresh every 15 seconds waits.
    await act(async () => {
      jest.advanceTimersByTime(AI_HOLD_NOTICE_REFRESH_MS * 2);
    });
    expect(reads).toHaveLength(2);

    await act(async () => {
      finishPageNow!();
      await Promise.resolve();
    });
    await settle();
    expect(reads).toHaveLength(3);
    await answer(2, []);

    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
  });

  test("moved on to another incident, the last one's hold is not said there, nor its late answer", async () => {
    holdReadsOpen();
    const held: Array<Date> = heldUntil(new Date(Date.now() + 8 * 60 * 1000));
    const otherIncident: ObjectID = new ObjectID(
      "a1a00000-0000-4000-8000-000000000009",
    );

    const { rerender } = render(
      <AiHoldNotice subjectType="incident" subjectId={INCIDENT_ID} />,
    );
    await answer(0, held);
    expect(screen.getByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeInTheDocument();

    rerender(<AiHoldNotice subjectType="incident" subjectId={otherIncident} />);
    await settle();

    // Its own read is on its way: nothing is said meanwhile.
    expect(reads).toHaveLength(2);
    expect(reads[1]!.query).toEqual({
      triggeredByIncidentId: otherIncident,
      status: OnCallDutyPolicyStatus.Waiting,
      aiHoldOutcome: OnCallPolicyAiHoldOutcome.Holding,
    });
    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();

    await answer(1, []);

    expect(screen.queryByTestId(AI_HOLD_NOTICE_TEST_ID)).toBeNull();
  });
});
