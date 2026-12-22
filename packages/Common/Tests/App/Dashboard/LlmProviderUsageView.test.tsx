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
import Metric from "../../../Models/AnalyticsModels/Metric";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import LlmObservabilityConnection from "../../../Models/DatabaseModels/LlmObservabilityConnection";
import AggregatedModel from "../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import LlmConnectionProvider from "../../../Types/LlmObservability/LlmConnectionProvider";
import OneUptimeDate from "../../../Types/Date";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import LlmProviderUsage, {
  LLM_PROVIDER_USAGE_EMPTY,
  LLM_PROVIDER_USAGE_EMPTY_WHILE_NOT_READ,
  LLM_PROVIDER_USAGE_NOT_READ,
  LLM_PROVIDER_USAGE_NOT_READ_ACTION,
} from "../../../../App/FeatureSet/Dashboard/src/Components/AI/LlmProviderUsage";

/*
 * Usage > Provider accounts, drawn with the network stubbed:
 *
 *   - with no provider account connected it says so, and its button opens
 *     Connect on the provider tiles (?way=providers), not on the snippet;
 *   - its totals are the tiles Your AI calls draws, in the same order -
 *     requests, input and output tokens, cost - written the way the AI
 *     pages write numbers;
 *   - a bill's rows set thousands apart and keep the cents;
 *   - it opens on the last month, the range picker's own "1 month";
 *   - accounts whose last read failed are named above the figures, with
 *     the way to Connect, and an empty table says it holds only the
 *     accounts that could be read (#12551).
 */

// A tile, and its value, as LlmTile draws them.
const TILE: RegExp = /^llm-provider-usage-total-[a-z]+$/;
const TILE_VALUE: RegExp = /^llm-provider-usage-total-[a-z]+-value$/;

let connectionsForTest: Array<LlmObservabilityConnection> = [];
let navigateSpy: jest.Spied<typeof Navigation.navigate>;
let aggregateSpy: jest.Spied<typeof AnalyticsModelAPI.aggregate>;
let getListSpy: jest.Spied<typeof ModelAPI.getList>;
let noUsage: boolean = false;

const HOUR: number = 60 * 60 * 1000;

type AccountState =
  | "works"
  | "fails"
  | "waits"
  | "is off"
  | "failed before it worked";

function account(provider: LlmConnectionProvider): LlmObservabilityConnection {
  const item: LlmObservabilityConnection = new LlmObservabilityConnection();
  item.provider = provider;
  return item;
}

// An account as its reads left it, by what the Connect page's list reads.
function accountThat(
  provider: LlmConnectionProvider,
  how: AccountState,
  name?: string,
): LlmObservabilityConnection {
  const item: LlmObservabilityConnection = account(provider);
  const now: number = Date.now();

  if (name) {
    item.name = name;
  }

  if (how === "works") {
    item.lastPulledAt = new Date(now - HOUR);
    item.lastSuccessfulPullAt = new Date(now - HOUR);
  }

  if (how === "fails") {
    item.lastError = "HTTP 403: AuthorizationFailed";
    item.lastPulledAt = new Date(now - HOUR);
    item.lastSuccessfulPullAt = new Date(now - 30 * HOUR);
  }

  if (how === "failed before it worked") {
    item.lastError = "HTTP 503: down";
    item.lastPulledAt = new Date(now - 30 * HOUR);
    item.lastSuccessfulPullAt = new Date(now - HOUR);
  }

  if (how === "is off") {
    item.isEnabled = false;
    item.lastError = "HTTP 401: invalid key";
    item.lastPulledAt = new Date(now - HOUR);
  }

  return item;
}

function rows(metricName: string): Array<AggregatedModel> {
  if (noUsage) {
    return [];
  }

  if (metricName === "oneuptime.llm.provider.cost") {
    return [
      {
        value: 12_345.678,
        attributes: {
          "gen_ai.request.model": "gpt-4o",
          "oneuptime.llm.cost.estimated": "false",
        },
      },
    ] as unknown as Array<AggregatedModel>;
  }

  if (metricName === "oneuptime.llm.provider.tokens") {
    return [
      {
        value: 1_400_000,
        attributes: {
          "gen_ai.request.model": "gpt-4o",
          "gen_ai.token.type": "input",
        },
      },
      {
        value: 280_000,
        attributes: {
          "gen_ai.request.model": "gpt-4o",
          "gen_ai.token.type": "output",
        },
      },
    ] as unknown as Array<AggregatedModel>;
  }

  return [
    { value: 5_400, attributes: { "gen_ai.request.model": "gpt-4o" } },
  ] as unknown as Array<AggregatedModel>;
}

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/llm/usage?source=providers`);
  connectionsForTest = [account(LlmConnectionProvider.OpenAI)];
  noUsage = false;

  getListSpy = jest
    .spyOn(ModelAPI, "getList")
    .mockImplementation(async (): Promise<ListResult<BaseModel>> => {
      return {
        data: connectionsForTest,
        count: connectionsForTest.length,
        skip: 0,
        limit: 100,
      };
    });

  aggregateSpy = jest
    .spyOn(AnalyticsModelAPI, "aggregate")
    .mockImplementation(async (args: unknown): Promise<AggregatedResult> => {
      const query: { name: string } = (
        args as { aggregateBy: { query: { name: string } } }
      ).aggregateBy.query;
      return { data: rows(query.name) };
    });

  navigateSpy = jest
    .spyOn(Navigation, "navigate")
    .mockImplementation((): void => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function open(): Promise<void> {
  await act(async () => {
    render(<LlmProviderUsage />);
  });
}

describe("with no provider account connected", () => {
  test("it says so, and opens Connect on the provider tiles", async () => {
    connectionsForTest = [account(LlmConnectionProvider.ClaudeEnterprise)];

    await open();

    const empty: HTMLElement = await screen.findByTestId(
      "llm-provider-usage-not-connected",
    );

    expect(empty).toHaveTextContent("No provider account connected");

    await act(async () => {
      within(empty).getByTestId("llm-provider-usage-connect").click();
    });

    expect(String(navigateSpy.mock.calls[0]![0])).toBe(
      `/dashboard/${PROJECT_ID}/llm/connect?way=providers`,
    );
  });
});

describe("with a provider account", () => {
  test("the totals are Your AI calls' tiles, in its order, written its way", async () => {
    await open();

    const totals: HTMLElement = await screen.findByTestId(
      "llm-provider-usage-totals",
    );
    const values: Array<string> = within(totals)
      .getAllByTestId(TILE_VALUE)
      .map((value: HTMLElement): string => {
        return value.textContent || "";
      });

    expect(values).toEqual(["5,400", "1.4M", "280k", "$12,345.68"]);
    expect(
      within(totals)
        .getAllByTestId(TILE)
        .map((tile: HTMLElement): string => {
          return tile.getAttribute("data-testid") || "";
        }),
    ).toEqual([
      "llm-provider-usage-total-requests",
      "llm-provider-usage-total-input",
      "llm-provider-usage-total-output",
      "llm-provider-usage-total-cost",
    ]);
  });

  test("a bill's row sets thousands apart and keeps the cents", async () => {
    await open();

    const row: HTMLElement = (
      await screen.findAllByTestId("llm-provider-usage-row")
    )[0]!;

    expect(row).toHaveTextContent("gpt-4o");
    expect(row).toHaveTextContent("$12,345.68");
    expect(row).toHaveTextContent("1,400,000");
  });

  test("it reads the last month: the range picker's own 1 month", async () => {
    await open();

    await screen.findByTestId("llm-provider-usage-totals");

    const request: {
      aggregateBy: { startTimestamp: Date; endTimestamp: Date };
      modelType: unknown;
    } = aggregateSpy.mock.calls[0]![0] as never;

    expect(request.modelType).toBe(Metric);
    expect(
      OneUptimeDate.getDifferenceInMonths(
        request.aggregateBy.startTimestamp,
        request.aggregateBy.endTimestamp,
      ),
    ).toBe(1);
  });
});

/*
 * #12551: an account whose reads fail brings in nothing, and Usage showed
 * the rest - or an empty table - as if it were all there was. The accounts
 * not read are named above the figures, the way to Connect beside them,
 * where each says why and what to do.
 */
describe("with an account that could not be read", () => {
  test("it is named above the figures, with the way to Connect", async () => {
    connectionsForTest = [
      accountThat(LlmConnectionProvider.OpenAI, "works", "Production"),
      accountThat(LlmConnectionProvider.AzureOpenAI, "fails", "Azure prod"),
    ];

    await open();

    const notice: HTMLElement = await screen.findByTestId(
      "llm-provider-usage-not-read",
    );

    expect(notice).toHaveTextContent(
      "Azure prod could not be read, so its usage may be missing here.",
    );
    expect(notice).not.toHaveTextContent("Production");
    expect(within(notice).getByTestId("alert-text-on-right")).toHaveTextContent(
      "Open Connect",
    );
    // Above the range picker and the figures: the first thing read.
    expect(screen.getByTestId("llm-provider-usage").firstElementChild).toBe(
      notice,
    );

    await act(async () => {
      within(notice).getByRole("button").click();
    });

    expect(String(navigateSpy.mock.calls[0]![0])).toBe(
      `/dashboard/${PROJECT_ID}/llm/connect?way=providers`,
    );
  });

  test("the figures of the accounts that were read are still shown", async () => {
    connectionsForTest = [
      accountThat(LlmConnectionProvider.OpenAI, "works", "Production"),
      accountThat(LlmConnectionProvider.AzureOpenAI, "fails", "Azure prod"),
    ];

    await open();

    await screen.findByTestId("llm-provider-usage-not-read");

    expect(
      (await screen.findAllByTestId("llm-provider-usage-row"))[0],
    ).toHaveTextContent("gpt-4o");
  });

  test("several are named in one sentence, in the plural", async () => {
    connectionsForTest = [
      accountThat(LlmConnectionProvider.OpenAI, "fails", "Production"),
      accountThat(LlmConnectionProvider.AzureOpenAI, "fails", "Azure prod"),
      accountThat(LlmConnectionProvider.Anthropic, "fails", "Research"),
    ];

    await open();

    expect(
      await screen.findByTestId("llm-provider-usage-not-read"),
    ).toHaveTextContent(
      "Production, Azure prod and Research could not be read, so their usage may be missing here.",
    );
    expect(screen.getAllByTestId("llm-provider-usage-not-read")).toHaveLength(
      1,
    );
  });

  test("an account with no name of its own is named by its provider", async () => {
    connectionsForTest = [
      accountThat(LlmConnectionProvider.AzureOpenAI, "fails"),
    ];

    await open();

    expect(
      await screen.findByTestId("llm-provider-usage-not-read"),
    ).toHaveTextContent(
      "Azure OpenAI and Microsoft Foundry could not be read, so its usage may be missing here.",
    );
  });

  test.each([
    ["working", "works"],
    ["waiting for its first read", "waits"],
    ["turned off, whatever its last error", "is off"],
    ["working again after an error", "failed before it worked"],
  ] as Array<[string, AccountState]>)(
    "an account %s is not named",
    async (_name: string, how: AccountState) => {
      connectionsForTest = [
        accountThat(LlmConnectionProvider.OpenAI, how, "Production"),
      ];

      await open();

      await screen.findByTestId("llm-provider-usage-totals");

      expect(screen.queryByTestId("llm-provider-usage-not-read")).toBeNull();
    },
  );

  test("a company AI tool that fails is not named: this page does not show its usage", async () => {
    connectionsForTest = [
      accountThat(LlmConnectionProvider.OpenAI, "works", "Production"),
      accountThat(
        LlmConnectionProvider.ClaudeEnterprise,
        "fails",
        "Claude for Work",
      ),
    ];

    await open();

    await screen.findByTestId("llm-provider-usage-totals");

    expect(screen.queryByTestId("llm-provider-usage-not-read")).toBeNull();
  });

  test("the accounts are read with what says whether their last read failed, never their credentials", async () => {
    await open();

    await screen.findByTestId("llm-provider-usage-totals");

    const select: Record<string, boolean> = (
      getListSpy.mock.calls[0]![0] as { select: Record<string, boolean> }
    ).select;

    expect(select).toMatchObject({
      name: true,
      provider: true,
      isEnabled: true,
      lastPulledAt: true,
      lastSuccessfulPullAt: true,
      lastError: true,
    });
    expect(Object.keys(select)).not.toContain("secrets");
  });
});

describe("a table with nothing in it", () => {
  test("with every account read: no usage, and how soon a new connection brings it in", async () => {
    noUsage = true;
    connectionsForTest = [
      accountThat(LlmConnectionProvider.OpenAI, "works", "Production"),
    ];

    await open();

    expect(
      await screen.findByTestId("llm-provider-usage-empty"),
    ).toHaveTextContent(LLM_PROVIDER_USAGE_EMPTY);
  });

  test("with an account not read: no usage from the accounts that could be", async () => {
    noUsage = true;
    connectionsForTest = [
      accountThat(LlmConnectionProvider.AzureOpenAI, "fails", "Azure prod"),
    ];

    await open();

    const empty: HTMLElement = await screen.findByTestId(
      "llm-provider-usage-empty",
    );

    expect(empty).toHaveTextContent(
      "No usage in this time range from the accounts that could be read.",
    );
    expect(empty).not.toHaveTextContent("A new connection");
  });

  test("the words are the ones the translations are made from", () => {
    expect(LLM_PROVIDER_USAGE_NOT_READ).toEqual({
      one: "{{names}} could not be read, so its usage may be missing here.",
      other: "{{names}} could not be read, so their usage may be missing here.",
    });
    expect(LLM_PROVIDER_USAGE_NOT_READ_ACTION).toBe("Open Connect");
    expect(LLM_PROVIDER_USAGE_EMPTY_WHILE_NOT_READ).toBe(
      "No usage in this time range from the accounts that could be read.",
    );
  });
});
