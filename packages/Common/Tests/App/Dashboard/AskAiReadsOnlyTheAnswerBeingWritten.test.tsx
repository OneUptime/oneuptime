import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * #12440: ASK AI READS AGAIN ONLY THE ANSWER BEING WRITTEN.
 *
 * Ask AI used to hear every AI run event of the project, from the moment it
 * was first opened - panel open or closed, answer or no answer - and read
 * the open thread's last 50 messages again for each one, uncoalesced; and,
 * while an answer was written, read them again every 1.2 seconds as well,
 * hidden tab or not, a slow read overlapped by the next. Drawn for real
 * (useAiChat), with only its server and its realtime connection stood in
 * for, it now:
 *
 *   - listens to nothing and reads nothing while no answer is written;
 *   - while one is, listens to that run's own room only (its steps' and
 *     its end's news), and reads again for it at most once a second, one
 *     read at a time, with a read every two seconds when the run says
 *     nothing - and nothing while the tab is hidden, once when shown;
 *   - reads only from the oldest message still going on, and keeps the
 *     rest of the thread as it was read.
 */

const postMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

// The project is 11111111-1111-4111-8111-111111111111, as the mocks below say.
const CONVERSATION_ID: string = "55555555-5555-4555-8555-555555555555";
const RUN_ID: string = "77777777-7777-4777-8777-777777777777";
const OTHER_RUN_ID: string = "77777777-7777-4777-8777-000000000002";

// Every subscription the hook held, and whether it still holds it.
interface Subscription {
  request: {
    modelType: { name: string };
    eventType: string;
    modelId?: { toString: () => string } | undefined;
  };
  onEvent: () => void;
  isOpen: boolean;
}

const mockSubscriptions: Array<Subscription> = [];

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
        i18n: { language: "en", resolvedLanguage: "en" },
      };
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
        return postMock(...args);
      },
      getFriendlyMessage: () => {
        return "Could not reach the server.";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      getCommonHeaders: () => {
        return { tenantid: "11111111-1111-4111-8111-111111111111" };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("11111111-1111-4111-8111-111111111111");
      },
    },
  };
});

jest.mock("../../../UI/Utils/Realtime", () => {
  return {
    __esModule: true,
    default: {
      listenToModelEvent: (
        request: Subscription["request"],
        onEvent: () => void,
      ): (() => void) => {
        const subscription: Subscription = {
          request: request,
          onEvent: onEvent,
          isOpen: true,
        };
        mockSubscriptions.push(subscription);
        return (): void => {
          subscription.isOpen = false;
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/Analytics", () => {
  return {
    __esModule: true,
    default: {
      capture: () => {},
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AI/AIPlanGate",
  () => {
    return {
      __esModule: true,
      isAIAccessibleOnCurrentPlan: () => {
        return true;
      },
      default: () => {
        return null;
      },
    };
  },
);

import AIConversation from "../../../Models/DatabaseModels/AIConversation";
import AIConversationMessage from "../../../Models/DatabaseModels/AIConversationMessage";
import AIRunEvent from "../../../Models/DatabaseModels/AIRunEvent";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import AIChatMessageRole from "../../../Types/AI/AIChatMessageRole";
import AIChatMessageStatus from "../../../Types/AI/AIChatMessageStatus";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  ASK_AI_POLL_INTERVAL_MS,
  ASK_AI_REFRESH_MIN_INTERVAL_MS,
  UseAiChat,
  useAiChat,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/useAiChat";
import {
  getOldestActiveMessageTime,
  getRunBeingWritten,
  layNewestMessagesOver,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/AskAiAnswerBeingWritten";

const MINUTE: number = 60_000;

// ---- what the server holds ----------------------------------------------------

let thread: Array<AIConversationMessage> = [];

function message(data: {
  id: string;
  role: AIChatMessageRole;
  status?: AIChatMessageStatus | undefined;
  content?: string | undefined;
  minutesAgo: number;
  aiRunId?: string | undefined;
}): AIConversationMessage {
  const item: AIConversationMessage = new AIConversationMessage();
  item.id = new ObjectID(data.id);
  item.role = data.role;
  item.status = data.status || AIChatMessageStatus.Completed;
  item.contentInMarkdown = data.content ?? "An answer.";
  item.citations = [];
  item.widgets = [];
  item.toolActions = [];
  item.createdAt = new Date(Date.now() - data.minutesAgo * MINUTE);

  if (data.aiRunId) {
    item.aiRunId = new ObjectID(data.aiRunId);
  }

  return item;
}

// Two questions answered, and a third whose answer is being written.
function threadWithAnAnswerBeingWritten(): Array<AIConversationMessage> {
  return [
    message({
      id: "a1111111-1111-4111-8111-000000000001",
      role: AIChatMessageRole.User,
      minutesAgo: 30,
    }),
    message({
      id: "a1111111-1111-4111-8111-000000000002",
      role: AIChatMessageRole.Assistant,
      minutesAgo: 29,
      aiRunId: OTHER_RUN_ID,
    }),
    message({
      id: "a1111111-1111-4111-8111-000000000003",
      role: AIChatMessageRole.User,
      minutesAgo: 2,
    }),
    message({
      id: "a1111111-1111-4111-8111-000000000004",
      role: AIChatMessageRole.Assistant,
      status: AIChatMessageStatus.InProgress,
      content: "",
      minutesAgo: 1,
      aiRunId: RUN_ID,
    }),
  ];
}

// The same thread with every answer written.
function answeredThread(): Array<AIConversationMessage> {
  const answered: Array<AIConversationMessage> =
    threadWithAnAnswerBeingWritten();
  answered[3]!.status = AIChatMessageStatus.Completed;
  answered[3]!.contentInMarkdown = "The third answer.";
  return answered;
}

interface ListRequest {
  modelType: { name: string };
  query: JSONObject;
}

// The thread's reads, each with the query it asked.
function threadReads(): Array<ListRequest> {
  return getListMock.mock.calls
    .map((call: Array<unknown>): ListRequest => {
      return call[0] as ListRequest;
    })
    .filter((request: ListRequest): boolean => {
      return request.modelType === AIConversationMessage;
    });
}

// ---- the realtime connection ------------------------------------------------------

function openSubscriptions(): Array<Subscription> {
  return mockSubscriptions.filter((subscription: Subscription): boolean => {
    return subscription.isOpen;
  });
}

function describeSubscription(subscription: Subscription): string {
  const room: string = subscription.request.modelId
    ? subscription.request.modelId.toString()
    : "every record";
  return `${subscription.request.modelType.name} ${subscription.request.eventType} (${room})`;
}

/*
 * News of a run, as the server sends it: to whoever listens to every run
 * event of the project, and to whoever listens to that run's own room.
 */
async function newsOfRun(runId: string): Promise<void> {
  await act(async () => {
    for (const subscription of openSubscriptions()) {
      const isEveryRunEvent: boolean =
        subscription.request.modelType.name === "AIRunEvent" &&
        !subscription.request.modelId;
      const isThisRun: boolean =
        subscription.request.modelType.name === "AIRun" &&
        subscription.request.modelId?.toString() === runId;

      if (isEveryRunEvent || isThisRun) {
        subscription.onEvent();
      }
    }
  });
}

// ---- the hook, drawn ---------------------------------------------------------------

let chat: UseAiChat | null = null;

function Harness(): ReactElement {
  chat = useAiChat({ enabled: true, isVisible: true });
  return <div data-testid="thread">{chat.messages.length}</div>;
}

async function openTheThread(): Promise<void> {
  await act(async () => {
    render(
      <MemoryRouter>
        <Harness />
      </MemoryRouter>,
    );
  });
  await act(async () => {
    chat!.openConversation(CONVERSATION_ID);
  });
  await advance(0);
}

function statuses(): Array<string> {
  return (chat?.messages || []).map((item: AIConversationMessage): string => {
    return String(item.status);
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  tickOnTheInterval();
  mockSubscriptions.length = 0;
  chat = null;
  thread = threadWithAnAnswerBeingWritten();

  postMock.mockReset();
  getListMock.mockReset();
  getItemMock.mockReset();

  postMock.mockImplementation(async (): Promise<unknown> => {
    return new HTTPResponse<JSONObject>(
      200,
      { isAIEnabledForProject: true, providers: [] },
      {},
    );
  });

  getListMock.mockImplementation(
    async (request: ListRequest): Promise<unknown> => {
      if (request.modelType === AIConversation) {
        const conversation: AIConversation = new AIConversation();
        conversation.id = new ObjectID(CONVERSATION_ID);
        conversation.title = "Checkout";
        return { data: [conversation], count: 1, skip: 0, limit: 25 };
      }

      if (request.modelType === AIConversationMessage) {
        // The server answers newest first, from `createdAt` on when asked.
        const from: unknown = request.query["createdAt"];
        const since: number | null =
          from instanceof GreaterThanOrEqual
            ? new Date(from.value as Date).getTime()
            : null;
        const found: Array<AIConversationMessage> = thread.filter(
          (item: AIConversationMessage): boolean => {
            return since === null || item.createdAt!.getTime() >= since;
          },
        );
        return {
          data: [...found].reverse(),
          count: found.length,
          skip: 0,
          limit: 50,
        };
      }

      if (request.modelType === AIRunEvent) {
        return { data: [], count: 0, skip: 0, limit: 100 };
      }

      return { data: [], count: 0, skip: 0, limit: 25 };
    },
  );

  getItemMock.mockResolvedValue(null);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  resetTabVisibility();
});

describe("Ask AI with no answer being written", () => {
  test("listens to nothing and reads nothing: not for the person's other runs, not on a clock", async () => {
    thread = answeredThread();
    await openTheThread();
    expect(threadReads()).toHaveLength(1);

    // The person's other runs - in another tab, an investigation - go on.
    for (let event: number = 0; event < 60; event++) {
      await newsOfRun(OTHER_RUN_ID);
      await advance(1_000);
    }
    await advance(10 * MINUTE);

    expect(threadReads()).toHaveLength(1);
    expect(openSubscriptions().map(describeSubscription)).toEqual([]);
  });
});

describe("Ask AI while an answer is being written", () => {
  test("listens to that run's own room, and to nothing else", async () => {
    await openTheThread();

    expect(openSubscriptions().map(describeSubscription)).toEqual([
      `AIRun Update (${RUN_ID})`,
    ]);
  });

  test("its run's news reads the answer at once; a burst of it, once more a second later - one read at a time", async () => {
    await openTheThread();
    const opened: number = threadReads().length;

    await newsOfRun(RUN_ID);
    expect(threadReads()).toHaveLength(opened + 1);

    for (let event: number = 0; event < 10; event++) {
      await newsOfRun(RUN_ID);
    }
    expect(threadReads()).toHaveLength(opened + 1);

    await advance(ASK_AI_REFRESH_MIN_INTERVAL_MS);
    expect(threadReads()).toHaveLength(opened + 2);
  });

  test("a read slower than the news is left to land: never two at once", async () => {
    await openTheThread();
    const opened: number = threadReads().length;

    const held: Array<() => void> = [];
    const answer: (request: ListRequest) => Promise<unknown> =
      getListMock.getMockImplementation() as (
        request: ListRequest,
      ) => Promise<unknown>;
    getListMock.mockImplementation((request: unknown): Promise<unknown> => {
      if ((request as ListRequest).modelType !== AIConversationMessage) {
        return answer(request as ListRequest);
      }
      return new Promise((resolve: (value: unknown) => void) => {
        held.push(() => {
          resolve(answer(request as ListRequest));
        });
      });
    });

    // Ten seconds of news and ticks while the first read hangs.
    for (let second: number = 0; second < 10; second++) {
      await newsOfRun(RUN_ID);
      await advance(1_000);
    }
    expect(threadReads()).toHaveLength(opened + 1);

    getListMock.mockImplementation(answer as never);
    await act(async () => {
      for (const release of held.splice(0)) {
        release();
      }
    });
    await advance(0);

    // What was asked for meanwhile: one read more, not ten.
    expect(threadReads()).toHaveLength(opened + 2);
  });

  test("when its run says nothing, it reads every two seconds", async () => {
    await openTheThread();
    const opened: number = threadReads().length;

    await advance(ASK_AI_POLL_INTERVAL_MS - 100);
    expect(threadReads()).toHaveLength(opened);
    await advance(100);
    expect(threadReads()).toHaveLength(opened + 1);
    await advance(ASK_AI_POLL_INTERVAL_MS);
    expect(threadReads()).toHaveLength(opened + 2);
  });

  test("a wall clock held still never stops them: how long since a read is timed on the monotonic clock", async () => {
    await openTheThread();
    const opened: number = threadReads().length;

    // The time of day stands still, as a browser's pinned clock holds it.
    jest.spyOn(Date, "now").mockReturnValue(Date.now());

    for (let second: number = 0; second < 60; second++) {
      await advance(1_000);
    }

    /*
     * Timed on the wall clock, every tick after the first read looked just
     * after it: the answer was read once in the minute, and never again.
     */
    expect(threadReads().length - opened).toBeGreaterThanOrEqual(10);
  });

  test("a minute of an answer, its run's news every two seconds: 30 reads of it, not 80", async () => {
    await openTheThread();
    const opened: number = threadReads().length;

    for (let tick: number = 0; tick < 60; tick++) {
      if (tick % 2 === 1) {
        await newsOfRun(RUN_ID);
      }
      await advance(1_000);
    }

    expect(threadReads().length - opened).toBeLessThanOrEqual(31);
  });

  test("hidden, it reads nothing - not on the clock, not for its run's news; shown again, once", async () => {
    await openTheThread();
    const opened: number = threadReads().length;

    await setTabVisibility("hidden");
    for (let second: number = 0; second < 5 * 60; second++) {
      if (second % 2 === 0) {
        await newsOfRun(RUN_ID);
      }
      await advance(1_000);
    }
    expect(threadReads()).toHaveLength(opened);

    await setTabVisibility("visible");
    expect(threadReads()).toHaveLength(opened + 1);
  });

  test("it reads only from the answer being written on, and keeps the rest of the thread", async () => {
    await openTheThread();
    expect(threadReads()[0]!.query["createdAt"]).toBeUndefined();

    thread[3]!.contentInMarkdown = "The third answer, half written.";
    await newsOfRun(RUN_ID);

    const read: ListRequest = threadReads()[threadReads().length - 1]!;
    const from: unknown = read.query["createdAt"];
    expect(from).toBeInstanceOf(GreaterThanOrEqual);
    expect(new Date((from as GreaterThanOrEqual<Date>).value).getTime()).toBe(
      thread[3]!.createdAt!.getTime(),
    );

    expect(statuses()).toEqual([
      AIChatMessageStatus.Completed,
      AIChatMessageStatus.Completed,
      AIChatMessageStatus.Completed,
      AIChatMessageStatus.InProgress,
    ]);
    expect(chat!.messages[3]!.contentInMarkdown).toBe(
      "The third answer, half written.",
    );
  });

  test("once the answer is written, it stops listening and reads nothing more", async () => {
    await openTheThread();

    thread = answeredThread();
    await newsOfRun(RUN_ID);
    expect(statuses()[3]).toBe(AIChatMessageStatus.Completed);
    expect(openSubscriptions()).toEqual([]);

    const answered: number = threadReads().length;
    await advance(10 * MINUTE);
    expect(threadReads()).toHaveLength(answered);
  });
});

describe("what a read in the background asks for, and lays over the thread", () => {
  test("from the oldest message still going on: written, or waiting for an approval", () => {
    const messages: Array<AIConversationMessage> =
      threadWithAnAnswerBeingWritten();
    expect(getOldestActiveMessageTime(messages)).toEqual(
      messages[3]!.createdAt,
    );
    expect(getRunBeingWritten(messages)).toBe(RUN_ID);

    messages[1]!.status = AIChatMessageStatus.WaitingForApproval;
    expect(getOldestActiveMessageTime(messages)).toEqual(
      messages[1]!.createdAt,
    );

    expect(getOldestActiveMessageTime(answeredThread())).toBeNull();
    expect(getRunBeingWritten(answeredThread())).toBeNull();
  });

  test("the messages read replace those held from then on; those before stay", () => {
    const held: Array<AIConversationMessage> = threadWithAnAnswerBeingWritten();
    const since: Date = held[3]!.createdAt!;
    const read: Array<AIConversationMessage> = answeredThread().slice(3);

    const thread: Array<AIConversationMessage> = layNewestMessagesOver({
      held: held,
      since: since,
      newestFirst: [...read].reverse(),
    });

    expect(
      thread.map((item: AIConversationMessage): string => {
        return `${item.id!.toString().slice(-1)}:${item.status}`;
      }),
    ).toEqual(["1:Completed", "2:Completed", "3:Completed", "4:Completed"]);
  });

  test("a server that answers more than asked: each message once, in the order written", () => {
    const held: Array<AIConversationMessage> = threadWithAnAnswerBeingWritten();
    const everything: Array<AIConversationMessage> = answeredThread();

    const thread: Array<AIConversationMessage> = layNewestMessagesOver({
      held: held,
      since: held[3]!.createdAt!,
      newestFirst: [...everything].reverse(),
    });

    expect(
      thread.map((item: AIConversationMessage): string => {
        return item.id!.toString();
      }),
    ).toEqual(
      everything.map((item: AIConversationMessage): string => {
        return item.id!.toString();
      }),
    );
  });
});
