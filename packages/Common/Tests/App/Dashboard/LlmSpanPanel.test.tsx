import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

// The Markdown viewer, as a stand-in that shows what it was handed.
jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  const mockReact: typeof React = jest.requireActual("react") as typeof React;

  return {
    __esModule: true,
    default: (props: { text: string }) => {
      return mockReact.createElement("div", {}, props.text);
    },
  };
});

import LlmSpanPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/LlmSpanPanel";
import Log from "../../../Models/AnalyticsModels/Log";
import { SpanEvent } from "../../../Models/AnalyticsModels/Span";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { JSONObject } from "../../../Types/JSON";

/*
 * An AI call opened under Traces says there what its conversation says,
 * whichever way the app records it. Each test opens a call of one shape.
 */

const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";
const SPAN_ID: string = "00f067aa0ba902b7";
const DETAILS_EVENT: string = "gen_ai.client.inference.operation.details";

const HISTORY_CUT_OFF: string =
  "The chat history was cut off before it reached OneUptime. A message may be missing here.";
const REST_CUT_OFF: string =
  "The rest was cut off before it reached OneUptime.";

const CHAT: JSONObject = {
  "gen_ai.operation.name": "chat",
  "gen_ai.request.model": "gpt-5",
};

const QUESTION: string = "Where is my order?";
const ANSWER: string = "It left on Monday.";

function eventOf(name: string, attributes: JSONObject): SpanEvent {
  return {
    name: name,
    time: new Date("2026-10-10T10:00:01.000Z"),
    timeUnixNano: 1_791_626_401_000_000_000,
    attributes: attributes,
  };
}

function openCall(
  attributes: JSONObject,
  events?: Array<SpanEvent>,
): HTMLElement {
  return render(
    <LlmSpanPanel
      attributes={attributes}
      events={events}
      traceId={TRACE_ID}
      spanId={SPAN_ID}
      startTimeUnixNano="1791626400000000000"
      endTimeUnixNano="1791626402000000000"
    />,
  ).container;
}

// The messages below a title, each as whose it is and what it says; a note has no owner.
function messagesBelow(title: "Prompt" | "Completion"): Array<Array<string>> {
  const list: Element | null | undefined =
    screen.queryByText(title)?.nextElementSibling;

  return Array.from(list?.children || []).map(
    (message: Element): Array<string> => {
      return [
        message.firstElementChild?.textContent || "",
        (message.lastElementChild || message).textContent || "",
      ];
    },
  );
}

function logsAnswerWith(logs: Array<JSONObject>): void {
  getListMock.mockResolvedValue({
    data: logs.map((attributes: JSONObject): Log => {
      const log: Log = new Log();
      log.traceId = TRACE_ID;
      log.spanId = SPAN_ID;
      log.attributes = attributes;
      return log;
    }),
    count: logs.length,
    skip: 0,
    limit: 500,
  } as never);
}

// Of a call that lacks something the logs are read, and then all is there.
async function untilTheLogsAreRead(): Promise<void> {
  await waitFor((): void => {
    expect(getListMock).toHaveBeenCalled();
    expect(
      screen.queryByTestId("llm-span-log-events-loading"),
    ).not.toBeInTheDocument();
  });
}

beforeEach(() => {
  getListMock.mockReset();
  logsAnswerWith([]);
});

afterEach(() => {
  cleanup();
});

describe("a call says what was asked and answered", () => {
  // The current OpenTelemetry conventions: messages with parts.
  const IN_PARTS: JSONObject = {
    "gen_ai.system_instructions": JSON.stringify([
      { type: "text", content: "Be brief." },
    ]),
    "gen_ai.input.messages": JSON.stringify([
      { role: "user", parts: [{ type: "text", content: QUESTION }] },
      {
        role: "assistant",
        parts: [
          { type: "reasoning", content: "I have to look." },
          {
            type: "tool_call",
            id: "call-1",
            name: "find_order",
            arguments: '{"id":7}',
          },
        ],
      },
      {
        role: "tool",
        parts: [
          { type: "tool_call_response", id: "call-1", response: "On its way" },
        ],
      },
    ]),
    "gen_ai.output.messages": JSON.stringify([
      {
        role: "assistant",
        parts: [
          { type: "reasoning", content: "It has left." },
          { type: "text", content: ANSWER },
        ],
        finish_reason: "stop",
      },
    ]),
  };

  function expectAllOfIt(): void {
    expect(messagesBelow("Prompt")).toEqual([
      ["system", "Be brief."],
      ["user", QUESTION],
      ["assistant", '(thinking) I have to look.\n\n→ find_order({"id":7})'],
      ["tool", "← On its way"],
    ]);
    expect(messagesBelow("Completion")).toEqual([
      ["assistant", `(thinking) It has left.\n\n${ANSWER}`],
    ]);
    expect(screen.queryByText("(no text content)")).not.toBeInTheDocument();
    // It has all of it: no log is read.
    expect(getListMock).not.toHaveBeenCalled();
  }

  test("in messages with parts, on the span", () => {
    openCall({ ...CHAT, ...IN_PARTS });
    expectAllOfIt();
  });

  test("in messages with parts, in an event of the span", () => {
    openCall(CHAT, [eventOf(DETAILS_EVENT, IN_PARTS)]);
    expectAllOfIt();
  });

  test.each<[string, JSONObject, Array<SpanEvent>]>([
    [
      "messages with content",
      {
        ...CHAT,
        "gen_ai.input.messages": JSON.stringify([
          { role: "user", content: QUESTION },
        ]),
        "gen_ai.output.messages": JSON.stringify([
          { role: "assistant", content: ANSWER },
        ]),
      },
      [],
    ],
    [
      "indexed attributes (OpenLLMetry)",
      {
        ...CHAT,
        "gen_ai.prompt.0.role": "user",
        "gen_ai.prompt.0.content": QUESTION,
        "gen_ai.completion.0.role": "assistant",
        "gen_ai.completion.0.content": ANSWER,
      },
      [],
    ],
    [
      "nested attributes, as older rows have them",
      {
        gen_ai: {
          request: { model: "gpt-5" },
          prompt: { "0": { role: "user", content: QUESTION } },
          completion: { "0": { role: "assistant", content: ANSWER } },
        },
      },
      [],
    ],
    [
      "indexed attributes beside the whole request (OpenInference)",
      {
        "openinference.span.kind": "LLM",
        "input.value": JSON.stringify({ prompts: [QUESTION], model: "gpt-5" }),
        "output.value": JSON.stringify({ id: "answer-1", object: "answer" }),
        "llm.input_messages.0.message.role": "user",
        "llm.input_messages.0.message.content": QUESTION,
        "llm.output_messages.0.message.role": "assistant",
        "llm.output_messages.0.message.content": ANSWER,
      },
      [],
    ],
    [
      "one event for each message",
      CHAT,
      [
        eventOf("gen_ai.user.message", { content: QUESTION }),
        eventOf("gen_ai.choice", {
          "message.role": "assistant",
          "message.content": ANSWER,
          finish_reason: "stop",
        }),
      ],
    ],
    [
      "an answer that is plain text (the Vercel AI SDK)",
      {
        ...CHAT,
        "ai.prompt.messages": JSON.stringify([
          { role: "user", content: [{ type: "text", text: QUESTION }] },
        ]),
        "ai.response.text": ANSWER,
      },
      [],
    ],
    [
      "an answer in the pieces it came in (Gemini CLI)",
      {
        "gen_ai.operation.name": "llm_call",
        "gen_ai.input.messages": JSON.stringify([
          { role: "user", parts: [{ text: QUESTION }] },
        ]),
        "gen_ai.output.messages": JSON.stringify([
          { role: "model", parts: [{ text: "It left " }] },
          { role: "model", parts: [{ text: "on Monday." }] },
          null,
        ]),
      },
      [],
    ],
  ])(
    "in %s",
    (_shape: string, attributes: JSONObject, events: Array<SpanEvent>) => {
      openCall(attributes, events);

      expect(messagesBelow("Prompt")).toEqual([["user", QUESTION]]);
      expect(messagesBelow("Completion")).toEqual([["assistant", ANSWER]]);
      expect(getListMock).not.toHaveBeenCalled();
    },
  );

  test("in indexed attributes, where the answer asks for a tool", () => {
    openCall({
      ...CHAT,
      "gen_ai.prompt.0.role": "user",
      "gen_ai.prompt.0.content": QUESTION,
      "gen_ai.completion.0.role": "assistant",
      "gen_ai.completion.0.tool_calls.0.name": "find_order",
      "gen_ai.completion.0.tool_calls.0.arguments": '{"id":7}',
    });

    expect(messagesBelow("Completion")).toEqual([
      ["assistant", '→ find_order({"id":7})'],
    ]);
  });
});

describe("a call of which the client cut the chat off", () => {
  const CUT_OFF: JSONObject = {
    "gen_ai.operation.name": "llm_call",
    "gen_ai.input.messages": `[{"role":"user","parts":[{"text":"${QUESTION}"}]},{"role":"model","parts":[{"text":"It left...[TRUNCATED: original length 12001]`,
    "gen_ai.output.messages": JSON.stringify([
      { role: "model", parts: [{ text: "On Friday." }] },
    ]),
  };

  test("shows all of it from the call's log events", async () => {
    logsAnswerWith([
      {
        "event.name": DETAILS_EVENT,
        "gen_ai.system_instructions": JSON.stringify([
          { type: "text", content: "Be brief." },
        ]),
        // Gemini CLI calls the model "system" here.
        "gen_ai.input.messages": JSON.stringify([
          { role: "user", parts: [{ type: "text", content: QUESTION }] },
          { role: "system", parts: [{ type: "text", content: ANSWER }] },
          { role: "user", parts: [{ type: "text", content: "Until when?" }] },
        ]),
      },
    ]);
    openCall(CUT_OFF);

    await screen.findByTestId("llm-span-log-events-source");

    expect(messagesBelow("Prompt")).toEqual([
      ["system", "Be brief."],
      ["user", QUESTION],
      ["assistant", ANSWER],
      ["user", "Until when?"],
    ]);
    expect(messagesBelow("Completion")).toEqual([["assistant", "On Friday."]]);
    expect(screen.queryByText(HISTORY_CUT_OFF)).not.toBeInTheDocument();
  });

  test("shows what there is of it, and says so, to who may not read the logs", async () => {
    getListMock.mockRejectedValue(
      new HTTPErrorResponse(403, { message: "Not allowed" }, {}) as never,
    );
    openCall(CUT_OFF);

    await screen.findByTestId("llm-span-log-events-note");

    expect(messagesBelow("Prompt")).toEqual([
      ["user", QUESTION],
      ["assistant", "It left"],
      ["", HISTORY_CUT_OFF],
    ]);
    expect(messagesBelow("Completion")).toEqual([["assistant", "On Friday."]]);
  });

  test("says that the end of its answer is missing", async () => {
    openCall({
      ...CHAT,
      "gen_ai.input.messages": JSON.stringify([
        { role: "user", content: QUESTION },
      ]),
      "gen_ai.output.messages":
        '[{"role":"assistant","parts":[{"type":"text","content":"It le',
    });

    await untilTheLogsAreRead();

    expect(messagesBelow("Prompt")).toEqual([["user", QUESTION]]);
    expect(messagesBelow("Completion")).toEqual([
      ["assistant", "It le"],
      ["", REST_CUT_OFF],
    ]);
  });

  describe("of its instructions only", () => {
    const CUT_OFF_INSTRUCTIONS: JSONObject = {
      "gen_ai.operation.name": "llm_call",
      "gen_ai.system_instructions":
        '"You are a shop assistant. Be...[TRUNCATED: original length 12001]',
      "gen_ai.input.messages": JSON.stringify([
        { role: "user", parts: [{ text: QUESTION }] },
      ]),
      "gen_ai.output.messages": JSON.stringify([
        { role: "model", parts: [{ text: ANSWER }] },
      ]),
    };

    test("shows them whole from the call's log events", async () => {
      logsAnswerWith([
        {
          "event.name": DETAILS_EVENT,
          "gen_ai.system_instructions": JSON.stringify([
            { type: "text", content: "You are a shop assistant. Be brief." },
          ]),
          "gen_ai.input.messages": JSON.stringify([
            { role: "user", parts: [{ type: "text", content: QUESTION }] },
          ]),
        },
      ]);
      openCall(CUT_OFF_INSTRUCTIONS);

      await screen.findByTestId("llm-span-log-events-source");

      expect(messagesBelow("Prompt")).toEqual([
        ["system", "You are a shop assistant. Be brief."],
        ["user", QUESTION],
      ]);
      expect(messagesBelow("Completion")).toEqual([["assistant", ANSWER]]);
    });

    test("says below them that their end is missing", async () => {
      openCall(CUT_OFF_INSTRUCTIONS);

      await untilTheLogsAreRead();

      expect(messagesBelow("Prompt")).toEqual([
        ["system", "You are a shop assistant. Be"],
        ["", REST_CUT_OFF],
        ["user", QUESTION],
      ]);
      expect(messagesBelow("Completion")).toEqual([["assistant", ANSWER]]);
    });
  });
});

describe("what is no chat is not shown as one", () => {
  test.each<[string, JSONObject]>([
    [
      "Gemini CLI",
      {
        "gen_ai.operation.name": "tool_call",
        "gen_ai.input.messages": JSON.stringify({ name: "ls", args: {} }),
        "gen_ai.output.messages": JSON.stringify({ response: { files: 2 } }),
      },
    ],
    [
      "OpenInference",
      {
        "openinference.span.kind": "TOOL",
        "input.value": '{"path":"docs"}',
        "output.value": "2 files",
      },
    ],
  ])("the run of a tool (%s)", async (_app: string, run: JSONObject) => {
    openCall(run);

    await untilTheLogsAreRead();

    expect(screen.getByText("Input tokens")).toBeInTheDocument();
    expect(messagesBelow("Prompt")).toEqual([]);
    expect(messagesBelow("Completion")).toEqual([]);
  });

  test("a value that another span was given is no AI call", () => {
    expect(
      openCall({ "input.value": "blue", "output.value": '{"id":7}' }),
    ).toBeEmptyDOMElement();
    expect(getListMock).not.toHaveBeenCalled();
  });
});
