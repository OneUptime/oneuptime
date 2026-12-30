import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React from "react";

/*
 * An insight's page tells what belongs with it: the one it waits behind, or
 * was closed with, by its title and a link, and what waits behind it. Every
 * insight has a page of its own, so a link from one to another shows
 * nothing of the one before.
 */

const FIRST: string = "11111111-1111-4111-8111-111111111111";
const SECOND: string = "22222222-2222-4222-8222-222222222222";
const THIRD: string = "33333333-3333-4333-8333-333333333333";

let shownId: string = FIRST;

jest.mock("react-router-dom", () => {
  return {
    __esModule: true,
    useParams: () => {
      return { id: shownId };
    },
  };
});

interface ReadRequest {
  modelType: { name: string };
  id: { toString: () => string };
  query: {
    status?: string | undefined;
    evidence?: { relatedTo: string } | undefined;
  };
  sort: Record<string, unknown>;
}

// The insights that there are, by id. A title is read unless it is held.
let insights: Map<string, AIInsight> = new Map();
let relatedReads: Array<ReadRequest> = [];
let readInsight: (id: string) => Promise<AIInsight | null>;
let answerRelated: () => Promise<void>;
let triageOf: (id: string) => JSONObject;

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: async (request: {
        url: { toString: () => string };
        data: JSONObject;
      }): Promise<unknown> => {
        return new HTTPResponse<JSONObject>(
          200,
          request.url.toString().includes("/triage-run")
            ? triageOf(String(request.data["insightId"]))
            : {},
          {},
        );
      },
      getFriendlyMessage: (): string => {
        return "The server did not answer.";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: async (request: ReadRequest): Promise<AIInsight | null> => {
        return readInsight(request.id.toString());
      },
      getList: async (request: ReadRequest): Promise<unknown> => {
        if (!request.query.evidence) {
          return { data: [], count: 0, skip: 0, limit: 5 };
        }
        relatedReads.push(request);
        await answerRelated();
        const { status, evidence } = request.query;
        const data: Array<AIInsight> = [...insights.values()].filter(
          (insight: AIInsight): boolean => {
            return (
              insight.evidence?.relatedTo === evidence.relatedTo &&
              (!status || insight.status === status)
            );
          },
        );

        return { data: data, count: data.length, skip: 0, limit: 10000 };
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

import AIInsightViewPage from "../../../../App/FeatureSet/Dashboard/src/Pages/AIInsights/View/Index";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import AIInsightHumanVerdict from "../../../Types/AI/AIInsightHumanVerdict";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../Types/AI/AIInsightType";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

const WAITS_BEHIND: RegExp =
  /OneUptime noted this and does not ask for your attention: it most likely has the same cause as checkout fails\. Reopen it if it is a problem of its own\./;
const CLOSED_WITH: RegExp =
  /OneUptime closed this together with checkout fails, which most likely has the same cause\. This insight is closed as Resolved\./;

function store(
  id: string,
  title: string,
  status: AIInsightStatus,
  more: Partial<AIInsight> = {},
): AIInsight {
  const insight: AIInsight = new AIInsight();
  insight.id = new ObjectID(id);
  insight.title = title;
  insight.insightType = AIInsightType.NewException;
  insight.severity = AIInsightSeverity.Medium;
  insight.status = status;
  insight.occurrenceCount = 1;
  Object.assign(insight, more);
  insights.set(id, insight);
  return insight;
}

async function open(id: string, title: string): Promise<void> {
  shownId = id;
  render(<AIInsightViewPage {...({} as any)} />);
  await waitFor(() => {
    expect(screen.getByTestId("ai-insight-title")).toHaveTextContent(title);
  });
  // The reads that a page starts once its insight is there.
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
}

beforeEach(() => {
  insights = new Map();
  relatedReads = [];
  readInsight = async (id: string): Promise<AIInsight | null> => {
    return insights.get(id) || null;
  };
  answerRelated = async (): Promise<void> => {};
  triageOf = (): JSONObject => {
    return { run: null, events: [] };
  };
  store(FIRST, "checkout fails", AIInsightStatus.ActionRequired);
  store(SECOND, "orders logs errors", AIInsightStatus.Detected, {
    insightType: AIInsightType.LogErrorPattern,
    serviceName: "orders",
    evidence: { relatedTo: FIRST },
  });
});

afterEach(() => {
  cleanup();
});

describe("an insight that waits behind another", () => {
  test("names it, links to it, and can be made to ask by itself", async () => {
    await open(SECOND, "orders logs errors");

    expect(screen.getByText("Same cause as another")).toBeInTheDocument();
    expect(document.body).toHaveTextContent(WAITS_BEHIND);
    expect(
      screen.getByRole("link", { name: "checkout fails" }),
    ).toHaveAttribute("href", expect.stringContaining(FIRST));
    expect(screen.getByRole("button", { name: "Reopen" })).toBeEnabled();
    expect(screen.queryByText("Related Insights")).toBeNull();
  });

  test("names no title it cannot read, and links to nothing", async () => {
    insights.delete(FIRST);
    await open(SECOND, "orders logs errors");

    expect(document.body).toHaveTextContent(
      "it most likely has the same cause as another insight. Reopen it",
    );
    expect(screen.queryByRole("link", { name: "another insight" })).toBeNull();

    cleanup();
    readInsight = async (id: string): Promise<AIInsight | null> => {
      if (id === FIRST) {
        throw new Error("down");
      }
      return insights.get(id) || null;
    };
    await open(SECOND, "orders logs errors");
    expect(document.body).toHaveTextContent(
      "the same cause as another insight",
    );
  });

  test("says that it was closed with it, unless a person closed it", async () => {
    insights.get(SECOND)!.status = AIInsightStatus.Resolved;
    await open(SECOND, "orders logs errors");

    expect(document.body).toHaveTextContent(CLOSED_WITH);
    expect(screen.queryByText("Same cause as another")).toBeNull();

    cleanup();
    insights.get(SECOND)!.humanVerdict = AIInsightHumanVerdict.Confirmed;
    await open(SECOND, "orders logs errors");
    expect(document.body).toHaveTextContent(
      "This insight is closed as Resolved",
    );
    expect(document.body).not.toHaveTextContent("closed this together");
  });
});

describe("an insight that others wait behind", () => {
  test("lists them, each with its kind, its severity, its service and a link", async () => {
    store(THIRD, "a refused sign-in", AIInsightStatus.Dismissed, {
      evidence: { relatedTo: FIRST },
    });
    await open(FIRST, "checkout fails");

    expect(screen.getByText("Related Insights")).toBeInTheDocument();
    // What a person closed for itself waits no more.
    const row: HTMLElement = screen.getByTestId("related-insight");
    expect(row).toHaveTextContent(
      /orders logs errors.*Medium.*Error Log.*orders/,
    );
    expect(row.querySelector("a")).toHaveAttribute(
      "href",
      expect.stringContaining(SECOND),
    );
    expect(relatedReads).toHaveLength(1);
    expect(relatedReads[0]!.query).toEqual({
      status: "Detected",
      evidence: { relatedTo: FIRST },
    });
    expect(Object.keys(relatedReads[0]!.sort)[0]).toBe("severity");
    expect(relatedReads[0]!.sort["severity"]).toBe(SortOrder.Descending);
    // Nothing in front of it to name.
    expect(document.body).not.toHaveTextContent("same cause as");
  });

  test("lists what was closed with it once it is closed", async () => {
    insights.get(FIRST)!.status = AIInsightStatus.Resolved;
    insights.get(SECOND)!.status = AIInsightStatus.Resolved;
    await open(FIRST, "checkout fails");

    expect(screen.getByTestId("related-insight")).toHaveTextContent(
      "orders logs errors",
    );
    expect(relatedReads[0]!.query).toEqual({ evidence: { relatedTo: FIRST } });
  });

  test("says when they cannot be read, and reads them again", async () => {
    answerRelated = async (): Promise<void> => {
      throw new Error("down");
    };
    await open(FIRST, "checkout fails");

    expect(screen.getByText("Related Insights")).toBeInTheDocument();
    expect(screen.getByText("The server did not answer.")).toBeInTheDocument();
    expect(screen.queryByTestId("related-insight")).toBeNull();

    answerRelated = async (): Promise<void> => {};
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /Refresh/ }));
    });
    expect(await screen.findByTestId("related-insight")).toBeInTheDocument();
    expect(screen.queryByText("The server did not answer.")).toBeNull();
  });
});

describe("an insight that OneUptime closed", () => {
  test.each([
    [
      "NotFound",
      "OneUptime closed this because it had not been found since 12 Mar 2026. This insight is closed as Resolved.",
    ],
    [
      "ExceptionClosed",
      "OneUptime closed this because its exception was resolved or archived. This insight is closed as Resolved.",
    ],
  ] as Array<["NotFound" | "ExceptionClosed", string]>)(
    "says why (%s), and can be reopened",
    async (
      closedBecause: "NotFound" | "ExceptionClosed",
      sentence: string,
    ): Promise<void> => {
      const closed: AIInsight = store(
        FIRST,
        "checkout fails",
        AIInsightStatus.Resolved,
        {
          evidence: { closedBecause },
          lastSeenAt: new Date("2026-03-12T10:00:00Z"),
        },
      );
      await open(FIRST, "checkout fails");

      expect(document.body).toHaveTextContent(sentence);
      expect(screen.getByRole("button", { name: "Reopen" })).toBeEnabled();

      // A person's answer says it from then on.
      cleanup();
      closed.humanVerdict = AIInsightHumanVerdict.Confirmed;
      await open(FIRST, "checkout fails");
      expect(document.body).toHaveTextContent(
        "This insight is closed as Resolved",
      );
      expect(document.body).not.toHaveTextContent("OneUptime closed this");
    },
  );
});

test("a link from one insight to another shows nothing of the one before", async () => {
  triageOf = (id: string): JSONObject => {
    return id === FIRST
      ? {
          run: { _id: THIRD, status: AIRunStatus.Error },
          events: [],
          mayTryAgain: true,
        }
      : { run: null, events: [] };
  };
  shownId = FIRST;
  const page: ReturnType<typeof render> = render(
    <AIInsightViewPage {...({} as any)} />,
  );
  expect(await screen.findByTestId("ai-triage-failure")).toBeInTheDocument();
  expect(screen.getByTestId("ai-insight-title")).toHaveTextContent(
    "checkout fails",
  );

  let letRead: () => void = (): void => {};
  const held: Promise<void> = new Promise<void>((resolve: () => void) => {
    letRead = resolve;
  });
  readInsight = async (id: string): Promise<AIInsight | null> => {
    await held;
    return insights.get(id) || null;
  };
  shownId = SECOND;
  page.rerender(<AIInsightViewPage {...({} as any)} />);
  expect(screen.queryByTestId("ai-insight-title")).toBeNull();

  await act(async () => {
    letRead();
  });
  expect(await screen.findByTestId("ai-insight-title")).toHaveTextContent(
    "orders logs errors",
  );
  expect(screen.queryByTestId("ai-triage-failure")).toBeNull();
});
