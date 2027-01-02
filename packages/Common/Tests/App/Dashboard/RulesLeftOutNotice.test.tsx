import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { getJestSpyOn } from "../../Spy";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import LlmLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Llm/Layout";
import LogsSettingsLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Logs/Settings/Layout";
import MetricsSettingsLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Metrics/Settings/Layout";
import TracesSettingsLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Traces/Settings/Layout";
import { goTo, PROJECT_ID } from "./SideMenuHarness";
import {
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * A project with more rules on than OneUptime reads has its newest left
 * out: its pages say how many, and that no telemetry is stored where they
 * are scrub rules, until enough of them are off.
 */

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Logs/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Metrics/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Traces/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AI/LlmNavTabs",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ProductOnboarding/ProductAboutButton",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <></>;
      },
    };
  },
);

const DROPPED: string =
  "12 of these are on but not used. This project has more of them on than OneUptime can use, so the newest are left out. Turn off or delete the ones you no longer need.";

// What the server answers, by table; a table not here is refused.
let leftOut: Record<string, number> = {};
let post: ReturnType<typeof getJestSpyOn>;

function show(layout: ReactElement, path: string): void {
  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/" element={layout}>
          <Route path="*" element={<p>The list</p>} />
        </Route>
      </Routes>
    </MemoryRouter>,
  );
}

async function wait(milliseconds: number): Promise<void> {
  await act(async () => {
    await jest.advanceTimersByTimeAsync(milliseconds);
  });
}

describe("Rules that are on and left out", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    // Every half minute exactly: the hook's spread of up to 10% pinned.
    tickOnTheInterval();
    leftOut = {};
    post = getJestSpyOn(API, "post").mockImplementation(
      async (...args: Array<any>): Promise<any> => {
        const { url, data } = args[0];

        expect(String(url)).toContain("/telemetry/rules-left-out");

        const count: number | undefined = leftOut[data.table];

        return count === undefined
          ? new HTTPErrorResponse(422, { error: "Not for you." }, {})
          : new HTTPResponse<JSONObject>(200, { leftOut: count }, {});
      },
    );
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    jest.useRealTimers();
    resetTabVisibility();
  });

  test("are counted above the lists of a signal, until they are off", async () => {
    leftOut = { LogPipeline: 0, LogDropFilter: 12, LogScrubRule: 1 };
    show(<LogsSettingsLayout />, "/logs/settings/drop-filters");
    await wait(0);

    expect(screen.getByText("The list")).toBeInTheDocument();
    expect(
      screen.getByTestId("rules-left-out-LogDropFilter"),
    ).toHaveTextContent(`Drop Filters${DROPPED}`);
    expect(screen.getByTestId("rules-left-out-LogScrubRule")).toHaveTextContent(
      "1 of these is on but cannot be read, because this project has more of them on than OneUptime can read. Until you turn off or delete some, OneUptime does not accept the telemetry they are for, so that none is stored unscrubbed.",
    );
    expect(screen.queryByTestId("rules-left-out-LogPipeline")).toBeNull();

    leftOut = { LogPipeline: 0, LogDropFilter: 12, LogScrubRule: 0 };
    await wait(30 * 1000);

    expect(screen.queryByTestId("rules-left-out-LogScrubRule")).toBeNull();
    expect(
      screen.getByTestId("rules-left-out-LogDropFilter"),
    ).toBeInTheDocument();
  });

  test("are not read again while the tab is hidden, and once on coming back", async () => {
    leftOut = { MetricPipelineRule: 12 };
    show(<MetricsSettingsLayout />, "/metrics/settings/pipeline-rules");
    await wait(0);
    await setTabVisibility("hidden");
    await wait(10 * 60 * 1000);

    expect(post).toHaveBeenCalledTimes(1);

    leftOut = { MetricPipelineRule: 0 };
    await setTabVisibility("visible");
    await wait(0);

    expect(post).toHaveBeenCalledTimes(2);
    expect(
      screen.queryByTestId("rules-left-out-MetricPipelineRule"),
    ).toBeNull();
  });

  test("are counted for traces as for logs", async () => {
    leftOut = { TracePipeline: 12, TraceDropFilter: 12, TraceScrubRule: 2 };
    show(<TracesSettingsLayout />, "/traces/settings/pipelines");
    await wait(0);

    expect(
      screen.getByTestId("rules-left-out-TracePipeline"),
    ).toHaveTextContent(`Pipelines${DROPPED}`);
    expect(
      screen.getByTestId("rules-left-out-TraceDropFilter"),
    ).toHaveTextContent(`Drop Filters${DROPPED}`);
    expect(
      screen.getByTestId("rules-left-out-TraceScrubRule"),
    ).toHaveTextContent("2 of these are on but cannot be read");
  });

  test("are not said of a list the reader may not see, nor asked for again", async () => {
    show(<MetricsSettingsLayout />, "/metrics/settings/pipeline-rules");
    await wait(0);

    expect(
      screen.queryByTestId("rules-left-out-MetricPipelineRule"),
    ).toBeNull();

    await wait(60 * 1000);

    expect(post).toHaveBeenCalledTimes(1);
  });

  test("are said of model prices on the pricing page alone", async () => {
    leftOut = { LlmModelPrice: 12 };
    goTo(`/dashboard/${PROJECT_ID}/llm/usage`);
    show(<LlmLayout {...({} as any)} />, "/llm/usage");
    await wait(0);

    expect(post).not.toHaveBeenCalled();

    cleanup();
    goTo(`/dashboard/${PROJECT_ID}/llm/pricing`);
    show(<LlmLayout {...({} as any)} />, "/llm/pricing");
    await wait(0);

    expect(
      screen.getByTestId("rules-left-out-LlmModelPrice"),
    ).toHaveTextContent(DROPPED);
  });
});
