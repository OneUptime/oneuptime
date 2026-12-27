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
 * The Markdown viewer as plain text: the conversation's own rules are what
 * these tests are about, not a lazily loaded renderer.
 */
jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  const mockReact: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: { text: string }) => {
      return mockReact.createElement(
        "div",
        { "data-testid": "llm-markdown" },
        props.text,
      );
    },
  };
});

import LlmConversationView, {
  getLlmConversationTitle,
} from "../../../../App/FeatureSet/Dashboard/src/Components/LlmConversations/LlmConversationView";
import { LLM_HIDDEN_BY_A_SCRUB_RULE_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/LlmConversations/LlmHiddenByScrubRule";
import { LLM_USAGE_HIDDEN_GROUP_KEY } from "../../../Types/Telemetry/LlmUsageApi";
import LlmConversationTranscriptUtil, {
  LlmTranscript,
} from "../../../Utils/Telemetry/LlmConversationTranscript";
import {
  LlmConversationKeyKind,
  LlmLogEventsRead,
  LLM_CONVERSATION_ROUTE,
} from "../../../Types/Telemetry/LlmConversationApi";
import { LlmAnswerIssue } from "../../../Types/Telemetry/LlmAnswerIssue";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Service from "../../../Models/DatabaseModels/Service";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";
import {
  PROJECT_ID,
  T0,
  TRACE_ID,
  call,
  content,
  conversationResponse,
  goTo,
  msg,
  text,
  travelTranscript,
} from "./LlmConversationFixtures";

/*
 * ONE CONVERSATION, TO READ OR TO REPLAY.
 *
 * Opened from the list, a conversation shows everything at once - who it
 * was with, in which app, what it cost and what went wrong - and the whole
 * transcript. The replay then plays it back the way the person lived it.
 * The page reads its conversation from the URL, so every way that URL can
 * be wrong, and every way the server can answer, is covered here.
 */

const APP_ID: string = "6f1e2d3c-4b5a-4968-8776-655443322110";
const BASE: string = `/dashboard/${PROJECT_ID}/llm/conversations`;

let postSpy: ReturnType<typeof jest.spyOn>;
let frames: Array<FrameRequestCallback> = [];

function runFrame(now: number): void {
  const pending: Array<FrameRequestCallback> = frames;
  frames = [];

  act(() => {
    for (const callback of pending) {
      callback(now);
    }
  });
}

function respondWith(body: JSONObject): void {
  postSpy.mockImplementation(async (): Promise<HTTPResponse<JSONObject>> => {
    return new HTTPResponse<JSONObject>(200, body, {});
  });
}

function postedBody(): JSONObject {
  const calls: Array<Array<unknown>> = postSpy.mock.calls as Array<
    Array<unknown>
  >;

  return (calls[calls.length - 1]![0] as { data: JSONObject }).data;
}

async function openConversation(
  path: string = `${BASE}/c%3Achat-1?from=2026-10-10T09%3A00%3A00.000Z&to=2026-10-10T09%3A01%3A03.000Z`,
): Promise<void> {
  goTo(path);

  render(
    <MemoryRouter initialEntries={[path]}>
      <LlmConversationView />
    </MemoryRouter>,
  );

  await waitFor(() => {
    expect(
      screen.queryByTestId("llm-conversation-loading"),
    ).not.toBeInTheDocument();
  });
}

function stepTypes(): Array<string | null> {
  return screen
    .getAllByTestId("llm-step")
    .map((step: HTMLElement): string | null => {
      return step.getAttribute("data-step-type");
    });
}

function fact(key: string): string | null {
  return (
    screen
      .getByTestId("llm-conversation-header")
      .querySelector(`[data-fact="${key}"]`)?.textContent || null
  );
}

beforeEach(() => {
  frames = [];
  Object.defineProperty(window, "requestAnimationFrame", {
    configurable: true,
    writable: true,
    value: (callback: FrameRequestCallback): number => {
      frames.push(callback);
      return frames.length;
    },
  });
  Object.defineProperty(window, "cancelAnimationFrame", {
    configurable: true,
    writable: true,
    value: (): void => {
      frames = [];
    },
  });

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation(async (): Promise<never> => {
      const service: Service = new Service();
      service._id = APP_ID;
      service.name = "Support bot";

      return { data: [service], count: 1, skip: 0, limit: 1 } as never;
    });
  postSpy = jest.spyOn(API, "post");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("reading a conversation", () => {
  test("asks for the conversation the URL names, with the list's hint", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    const calls: Array<Array<unknown>> = postSpy.mock.calls as Array<
      Array<unknown>
    >;

    expect(
      (calls[0]![0] as { url: { toString: () => string } }).url.toString(),
    ).toContain(LLM_CONVERSATION_ROUTE);
    expect(postedBody()).toEqual({
      key: "c:chat-1",
      startTime: "2026-10-10T09:00:00.000Z",
      endTime: "2026-10-10T09:01:03.000Z",
    });
  });

  test("leads with what the person asked, and says who, what, when and how much", async () => {
    const transcript: LlmTranscript = LlmConversationTranscriptUtil.build([
      call({
        spanId: "c1",
        serviceId: APP_ID,
        content: content({
          input: [msg("user", text("Where should I go in May?"))],
          output: [msg("assistant", text("Lisbon."))],
        }),
      }),
    ]);

    respondWith(conversationResponse(transcript));

    await openConversation();

    expect(screen.getByTestId("llm-conversation-title")).toHaveTextContent(
      "Where should I go in May?",
    );
    expect(fact("person")).toBe("ada@example.com");
    // The app, read by its id as the conversation draws it (#10764).
    await waitFor(() => {
      expect(fact("app")).toBe("Support bot");
    });
    expect(fact("models")).toBe("gpt-4o");
    expect(fact("duration")).toBe("1.0\u00A0s");
    expect(fact("answers")).toBe("1 answer");
    expect(fact("cost")).toBe("$0.0010");
    expect(fact("tokens")).toBe("15 tokens");
    expect(fact("started")).toBeTruthy();
  });

  test("the whole transcript, in order, with what went wrong marked", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    expect(stepTypes()).toEqual(["user", "assistant", "user", "assistant"]);
    expect(
      within(screen.getByTestId("llm-conversation-issues")).getByTestId(
        "llm-issue-badge-refused",
      ),
    ).toHaveTextContent("1 refusal");
    // Fully drawn: nothing is waiting in a replay.
    expect(
      screen.queryByTestId("llm-replay-hidden-note"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("llm-replay-play")).toHaveTextContent("Replay");
  });

  test("the instructions the AI was given are folded above the transcript", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    const instructions: HTMLElement = screen.getByTestId(
      "llm-conversation-instructions",
    );

    expect(instructions.tagName).toBe("DETAILS");
    expect(instructions).toHaveTextContent("Instructions the AI was given");
    expect(instructions).toHaveTextContent("You are a travel bot.");
    expect(
      within(instructions).queryByTestId("llm-step-cut-off"),
    ).not.toBeInTheDocument();
  });

  test("below instructions of which only the start was sent it says so", async () => {
    respondWith(
      conversationResponse({ ...travelTranscript(), instructionsCutOff: true }),
    );

    await openConversation();

    expect(
      within(screen.getByTestId("llm-conversation-instructions")).getByTestId(
        "llm-step-cut-off",
      ),
    ).toHaveTextContent("The rest was cut off before it reached OneUptime.");
  });

  test("opens the whole trace in Traces", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    expect(screen.getByText("Open in Traces").closest("a")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/traces/view/${TRACE_ID}`,
    );
  });

  test("a way back to every conversation", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    expect(screen.getByText("All conversations").closest("a")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/llm/conversations`,
    );
  });

  test("a normal conversation carries none of the notes", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    expect(
      screen.queryByTestId("llm-conversation-request-note"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("llm-conversation-no-content-note"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("llm-conversation-truncated-note"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("llm-conversation-log-events-note"),
    ).not.toBeInTheDocument();
  });
});

/*
 * Who a conversation was with, once a scrub rule hid them (#10631). The
 * server reads each call's person past what the rule left - the id, when
 * the rule left it whole - and names everyone a rule hid with the one
 * hidden key. The header says "Hidden by a scrub rule" for them, muted, and
 * their messages are spoken by the generic "User": never "[REDACTED]", a
 * mask or a token as if it were somebody. A conversation that names nobody
 * says no one, which reads otherwise.
 */
describe("a person a scrub rule hid", () => {
  // A call per person, each with a question and its answer.
  function chatWith(people: Array<string>): LlmTranscript {
    return LlmConversationTranscriptUtil.build(
      people.map((userLabel: string, index: number) => {
        return call({
          spanId: `p${index}`,
          startMs: T0 + index * 60_000,
          endMs: T0 + index * 60_000 + 2000,
          userLabel: userLabel,
          content: content({
            input: [msg("user", text(`Question ${index}`))],
            output: [msg("assistant", text(`Answer ${index}`))],
          }),
        });
      }),
    );
  }

  // Who each of the person's messages is spoken by.
  function speakers(): Array<string> {
    return screen
      .getAllByTestId("llm-step")
      .filter((step: HTMLElement): boolean => {
        return step.getAttribute("data-step-type") === "user";
      })
      .map((step: HTMLElement): string => {
        return step.querySelector("span.font-medium")?.textContent || "";
      });
  }

  function hiddenLabels(): Array<HTMLElement> {
    return within(
      screen.getByTestId("llm-conversation-header"),
    ).queryAllByTestId(LLM_HIDDEN_BY_A_SCRUB_RULE_TEST_ID);
  }

  test("everyone a rule hid is 'Hidden by a scrub rule', and speaks as 'User'", async () => {
    respondWith(
      conversationResponse(
        chatWith([LLM_USAGE_HIDDEN_GROUP_KEY, LLM_USAGE_HIDDEN_GROUP_KEY]),
      ),
    );

    await openConversation();

    expect(fact("person")).toBe("Hidden by a scrub rule");
    expect(hiddenLabels()).toHaveLength(1);
    expect(hiddenLabels()[0]).toHaveClass("bg-gray-100");
    expect(speakers()).toEqual(["User", "User"]);
    expect(document.body).not.toHaveTextContent("[REDACTED]");
  });

  test("the ids a rule left whole name the person, and speak for them", async () => {
    respondWith(conversationResponse(chatWith(["u-7", "u-7"])));

    await openConversation();

    expect(fact("person")).toBe("u-7");
    expect(hiddenLabels()).toHaveLength(0);
    expect(speakers()).toEqual(["u-7", "u-7"]);
  });

  /*
   * A message is not tied to the call that sent it, so once a rule hid
   * anyone in a conversation, any message could be theirs: none is put to
   * a name.
   */
  test("someone named beside someone a rule hid: both said, and every message is 'User'", async () => {
    respondWith(
      conversationResponse(
        chatWith(["ada@example.com", LLM_USAGE_HIDDEN_GROUP_KEY]),
      ),
    );

    await openConversation();

    expect(fact("person")).toBe("ada@example.com, Hidden by a scrub rule");
    expect(hiddenLabels()).toHaveLength(1);
    expect(speakers()).toEqual(["User", "User"]);
  });

  // What a server that read the person before #10631 answered.
  test("what a rule left is never drawn as a person", async () => {
    respondWith(
      conversationResponse(chatWith(["j***@***.com", "ada@example.com"])),
    );

    await openConversation();

    expect(fact("person")).toBe("ada@example.com, Hidden by a scrub rule");
    expect(document.body).not.toHaveTextContent("j***@***.com");
    expect(speakers()).toEqual(["User", "User"]);
  });

  test("a conversation that names nobody says no one, and no rule", async () => {
    respondWith(conversationResponse(chatWith(["", ""])));

    await openConversation();

    expect(fact("person")).toBeNull();
    expect(hiddenLabels()).toHaveLength(0);
    expect(speakers()).toEqual(["User", "User"]);
  });
});

/*
 * Prompts and answers an app sends as GenAI log events are read with the
 * conversation, for a reader of that app's logs. When they were not shown,
 * the page says why - never "not recorded", which they may well be.
 */
describe("prompts and answers sent as log events", () => {
  function silentTranscript(): LlmTranscript {
    return LlmConversationTranscriptUtil.build([call({ spanId: "c1" })]);
  }

  // What the answer that has no content says, and whether it links setup.
  function silentAnswer(): { text: string; linksSetup: boolean } {
    const step: HTMLElement = screen
      .getAllByTestId("llm-step")
      .find((element: HTMLElement): boolean => {
        return element.getAttribute("data-step-type") === "silent_answer";
      })!;

    return {
      text: step.textContent || "",
      linksSetup:
        within(step).queryByText("How to record prompts and answers") !== null,
    };
  }

  test("read from the logs: shown like any other, with no note", async () => {
    respondWith(
      conversationResponse(travelTranscript(), {
        logEvents: LlmLogEventsRead.Read,
      }),
    );

    await openConversation();

    expect(
      screen.queryByTestId("llm-conversation-log-events-note"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("llm-conversation-no-content-note"),
    ).not.toBeInTheDocument();
  });

  test("a reader who may not read the app's logs is told so, and not that nothing was recorded", async () => {
    respondWith(
      conversationResponse(silentTranscript(), {
        logEvents: LlmLogEventsRead.NotAllowed,
      }),
    );

    await openConversation();

    const note: HTMLElement = screen.getByTestId(
      "llm-conversation-log-events-note",
    );

    expect(note).toHaveAttribute("data-state", LlmLogEventsRead.NotAllowed);
    /*
     * Said the way the product says what a permission hides, without
     * claiming the app sent any: the reader cannot be told whether it did.
     */
    expect(note).toHaveTextContent(
      "Any prompts and answers sent as log events are hidden: you need permission to read the logs of the app that sent them.",
    );
    // A quiet grey note with a lock: nothing is broken.
    expect(note.className).toContain("bg-gray-50");
    expect(note.className).not.toContain("bg-amber-50");
    expect(note).not.toHaveAttribute("role");
    // Nothing to try again: asking again reads the same.
    expect(
      screen.queryByTestId("llm-conversation-log-events-retry"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("llm-conversation-no-content-note"),
    ).not.toBeInTheDocument();
    expect(stepTypes()).toEqual(["silent_answer"]);
    // The answer is not said to be unrecorded, nor sent to set recording up.
    expect(silentAnswer().text).toContain(
      "The AI answered. What it said isn't shown.",
    );
    expect(silentAnswer().text).not.toContain("not recorded");
    expect(silentAnswer().linksSetup).toBe(false);
  });

  test("some calls' logs readable, others not: still told some are not shown", async () => {
    respondWith(
      conversationResponse(travelTranscript(), {
        logEvents: LlmLogEventsRead.NotAllowed,
      }),
    );

    await openConversation();

    expect(
      screen.getByTestId("llm-conversation-log-events-note"),
    ).toHaveAttribute("data-state", LlmLogEventsRead.NotAllowed);
    expect(screen.getAllByTestId("llm-step").length).toBeGreaterThan(1);
  });

  test("logs that could not be read: says so, and Try again reads the conversation again", async () => {
    respondWith(
      conversationResponse(silentTranscript(), {
        logEvents: LlmLogEventsRead.Failed,
      }),
    );

    await openConversation();

    const note: HTMLElement = screen.getByTestId(
      "llm-conversation-log-events-note",
    );

    expect(note).toHaveAttribute("data-state", LlmLogEventsRead.Failed);
    expect(note).toHaveTextContent(
      "The logs couldn't be read, so any prompts and answers sent as log events aren't shown.",
    );
    // Something went wrong: the amber note, with Try again as its one action.
    expect(note.className).toContain("bg-amber-50");

    const retry: HTMLElement = within(note).getByRole("button", {
      name: "Try again",
    });

    expect(retry).toBe(screen.getByTestId("llm-conversation-log-events-retry"));
    expect(retry).toHaveAttribute("type", "button");
    // A keyboard reader sees where focus is.
    expect(retry.className).toContain("focus-visible:ring-2");
    expect(
      screen.queryByTestId("llm-conversation-no-content-note"),
    ).not.toBeInTheDocument();
    expect(silentAnswer().text).toContain(
      "The AI answered. What it said isn't shown.",
    );
    expect(silentAnswer().linksSetup).toBe(false);

    respondWith(
      conversationResponse(travelTranscript(), {
        logEvents: LlmLogEventsRead.Read,
      }),
    );
    fireEvent.click(screen.getByTestId("llm-conversation-log-events-retry"));

    expect(
      await screen.findByTestId("llm-conversation-view"),
    ).toBeInTheDocument();
    await waitFor(() => {
      expect(
        screen.queryByTestId("llm-conversation-loading"),
      ).not.toBeInTheDocument();
    });
    expect(
      screen.queryByTestId("llm-conversation-log-events-note"),
    ).not.toBeInTheDocument();
    expect(postSpy).toHaveBeenCalledTimes(2);
    expect(stepTypes().length).toBeGreaterThan(1);
  });

  test("read, with nothing in them (content capture off): not recorded, as before", async () => {
    respondWith(
      conversationResponse(silentTranscript(), {
        logEvents: LlmLogEventsRead.Read,
      }),
    );

    await openConversation();

    expect(
      screen.getByTestId("llm-conversation-no-content-note"),
    ).toHaveTextContent(
      "Prompts and answers were not recorded for this conversation",
    );
    expect(
      screen.queryByTestId("llm-conversation-log-events-note"),
    ).not.toBeInTheDocument();
    // Nothing hidden: the answer was not recorded, and says how to record it.
    expect(silentAnswer().text).toContain(
      "The AI answered. What it said was not recorded.",
    );
    expect(silentAnswer().linksSetup).toBe(true);
  });
});

describe("what the page says about the conversation it shows", () => {
  test("one request, when the app sent no conversation id", async () => {
    respondWith(
      conversationResponse(travelTranscript(), {
        kind: LlmConversationKeyKind.Request,
      }),
    );

    await openConversation(`${BASE}/t%3A${TRACE_ID}`);

    const note: HTMLElement = screen.getByTestId(
      "llm-conversation-request-note",
    );

    expect(note).toHaveTextContent(
      "Your app did not send a conversation id, so this shows one request",
    );
    expect(
      within(note).getByText("Group calls into conversations").closest("a"),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/llm/connect`);
  });

  test("prompts and answers that were not recorded", async () => {
    const transcript: LlmTranscript = LlmConversationTranscriptUtil.build([
      call({ spanId: "c1" }),
    ]);

    respondWith(conversationResponse(transcript));

    await openConversation();

    expect(
      screen.getByTestId("llm-conversation-no-content-note"),
    ).toHaveTextContent(
      "Prompts and answers were not recorded for this conversation",
    );
    expect(stepTypes()).toEqual(["silent_answer"]);
  });

  test("a conversation too long to read whole", async () => {
    respondWith(conversationResponse(travelTranscript(), { truncated: true }));

    await openConversation();

    expect(
      screen.getByTestId("llm-conversation-truncated-note"),
    ).toHaveTextContent("it shows its first 500 AI calls");
  });
});

describe("when the conversation cannot be shown", () => {
  test("a link that names no conversation", async () => {
    const navigate: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {});

    await openConversation(`${BASE}/not-a-key`);

    expect(postSpy).not.toHaveBeenCalled();
    expect(screen.getByTestId("llm-conversation-invalid")).toHaveTextContent(
      "This link does not point to a conversation",
    );

    fireEvent.click(screen.getByTestId("llm-conversation-back"));

    expect(String(navigate.mock.calls[0]![0])).toBe(
      `/dashboard/${PROJECT_ID}/llm/conversations`,
    );
  });

  test("an error says what went wrong, and Try again tries again", async () => {
    postSpy.mockImplementationOnce(async (): Promise<HTTPErrorResponse> => {
      return new HTTPErrorResponse(
        403,
        { error: "You cannot read traces." },
        {},
      );
    });

    await openConversation();

    expect(screen.getByTestId("llm-conversation-error")).toHaveTextContent(
      "Couldn't load this conversation",
    );
    expect(screen.getByTestId("llm-conversation-error")).toHaveTextContent(
      "You cannot read traces.",
    );

    respondWith(conversationResponse(travelTranscript()));
    fireEvent.click(screen.getByTestId("refresh-button"));

    expect(
      await screen.findByTestId("llm-conversation-view"),
    ).toBeInTheDocument();
    expect(postSpy).toHaveBeenCalledTimes(2);
  });

  test("an answer the page cannot read is an error, not a blank page", async () => {
    respondWith({ key: "c:chat-1" });

    await openConversation();

    expect(screen.getByTestId("llm-conversation-error")).toHaveTextContent(
      "The conversation could not be read.",
    );
  });

  test("a conversation with no calls left, perhaps past retention", async () => {
    respondWith(conversationResponse({ ...travelTranscript(), steps: [] }));

    await openConversation();

    expect(screen.getByTestId("llm-conversation-not-found")).toHaveTextContent(
      "No AI calls found for this conversation",
    );
  });
});

describe("replaying", () => {
  test("a link to a message opens the replay there, the rest still to come", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation(`${BASE}/c%3Achat-1?step=1`);

    expect(stepTypes()).toEqual(["user", "assistant"]);
    expect(screen.getByTestId("llm-replay-hidden-note")).toHaveTextContent(
      "2 more messages to come in the replay",
    );

    fireEvent.click(screen.getByTestId("llm-replay-show-all"));

    expect(stepTypes()).toHaveLength(4);
    expect(
      screen.queryByTestId("llm-replay-hidden-note"),
    ).not.toBeInTheDocument();
  });

  test("J and L step back and forward; the URL keeps the message", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    fireEvent.keyDown(window, { key: "j" });

    expect(stepTypes()).toHaveLength(3);
    expect(new URLSearchParams(window.location.search).get("step")).toBe("2");

    fireEvent.keyDown(window, { key: "ArrowLeft" });

    expect(stepTypes()).toHaveLength(2);
    expect(screen.getByTestId("llm-replay-hidden-note")).toHaveTextContent(
      "2 more messages to come in the replay",
    );

    fireEvent.keyDown(window, { key: "l" });

    expect(stepTypes()).toHaveLength(3);
    expect(screen.getByTestId("llm-replay-hidden-note")).toHaveTextContent(
      "1 more message to come in the replay",
    );

    fireEvent.keyDown(window, { key: "L" });

    // At the end the URL forgets the step.
    expect(stepTypes()).toHaveLength(4);
    expect(new URLSearchParams(window.location.search).has("step")).toBe(false);
  });

  test("K plays from the first message", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    fireEvent.keyDown(window, { key: "k" });

    expect(screen.getByTestId("llm-replay-play")).toHaveAttribute(
      "data-state",
      "playing",
    );
    expect(stepTypes()).toEqual(["user"]);
  });

  test("keys typed into a field, or with a modifier, are not the replay's", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    const input: HTMLInputElement = document.createElement("input");
    document.body.appendChild(input);

    fireEvent.keyDown(input, { key: "j" });
    fireEvent.keyDown(window, { key: "j", ctrlKey: true });

    expect(stepTypes()).toHaveLength(4);
    input.remove();
  });

  test("while the AI was answering, the replay shows it answering, counting up", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    fireEvent.click(screen.getByTestId("llm-replay-play"));
    runFrame(0);
    runFrame(1000);

    expect(screen.getByTestId("llm-replay-pending-answer")).toHaveTextContent(
      "AI is answering… 1.0 s",
    );
    // While playing, what is still to come is not announced.
    expect(
      screen.queryByTestId("llm-replay-hidden-note"),
    ).not.toBeInTheDocument();

    runFrame(2100);

    expect(
      screen.queryByTestId("llm-replay-pending-answer"),
    ).not.toBeInTheDocument();
    expect(stepTypes()).toEqual(["user", "assistant"]);
  });

  test("a message's time replays the conversation from that message", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation();

    const times: Array<HTMLElement> = screen.getAllByTestId("llm-step-time");

    fireEvent.click(times[2]!);

    expect(screen.getByTestId("llm-replay-play")).toHaveAttribute(
      "data-state",
      "playing",
    );
    expect(stepTypes()).toEqual(["user", "assistant", "user"]);
  });

  test("the replay's current message carries the ring", async () => {
    respondWith(conversationResponse(travelTranscript()));

    await openConversation(`${BASE}/c%3Achat-1?step=1`);

    const steps: Array<HTMLElement> = screen.getAllByTestId("llm-step");

    expect(steps[1]!.innerHTML).toContain("ring-indigo-400");
    expect(steps[0]!.innerHTML).not.toContain("ring-indigo-400");
  });
});

describe("getLlmConversationTitle", () => {
  const translator: ReturnType<typeof createTranslator> = createTranslator(
    undefined,
    "en",
  );

  test("the first thing the person asked, cut to two hundred characters", () => {
    expect(
      Array.from(
        getLlmConversationTitle({
          transcript: { ...travelTranscript(), title: "y".repeat(500) },
          kind: LlmConversationKeyKind.Conversation,
          conversationId: "chat-1",
          translator: translator,
        }),
      ).length,
    ).toBeLessThanOrEqual(200);
  });

  test("without a question: the request's trace, or the conversation id", () => {
    const untitled: LlmTranscript = { ...travelTranscript(), title: "" };

    expect(
      getLlmConversationTitle({
        transcript: untitled,
        kind: LlmConversationKeyKind.Request,
        conversationId: "",
        translator: translator,
      }),
    ).toBe(`Request ${TRACE_ID.slice(0, 8)}`);
    expect(
      getLlmConversationTitle({
        transcript: untitled,
        kind: LlmConversationKeyKind.Conversation,
        conversationId: "chat-1",
        translator: translator,
      }),
    ).toBe("Conversation chat-1");
  });

  test("a request with no steps has no trace to name", () => {
    expect(
      getLlmConversationTitle({
        transcript: { ...travelTranscript(), title: "", steps: [] },
        kind: LlmConversationKeyKind.Request,
        conversationId: "",
        translator: translator,
      }),
    ).toBe("Request ");
  });

  test("an answer's issue count is read from the transcript", () => {
    expect(travelTranscript().issueCounts[LlmAnswerIssue.Refused]).toBe(1);
    expect(T0).toBeGreaterThan(0);
  });
});
