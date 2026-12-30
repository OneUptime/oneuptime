import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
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
import i18next from "i18next";
import React, { FunctionComponent, ReactElement, useEffect } from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import LogRecordingRule from "../../../Models/DatabaseModels/LogRecordingRule";
import MetricRecordingRule from "../../../Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "../../../Models/DatabaseModels/TraceRecordingRule";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { ComponentProps as ModelTableProps } from "../../../UI/Components/ModelTable/ModelTable";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * Settings > Recording Rules of Logs, Metrics and Traces say above the list
 * which rules share an output metric name (#18721): such rules keep running,
 * and no chart can say that the numbers of two of them mix in it. The pages
 * are drawn as they are; only the table, the network and the project are
 * stubbed.
 */

const mockProjectId: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

interface Rule {
  name: string;
  outputMetricName: string;
}

interface Read {
  modelType: { new (): BaseModel };
  query: JSONObject;
}

// The rules of each kind the project has, or that its reader may not read them.
let mockRules: Map<unknown, Array<Rule> | Error> = new Map();
let mockReads: Array<Read> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (read: Read): Promise<unknown> => {
        mockReads.push(read);

        const rules: Array<Rule> | Error = mockRules.get(read.modelType) || [];

        return rules instanceof Error
          ? Promise.reject(rules)
          : Promise.resolve({ data: rules, count: rules.length });
      },
      getCommonHeaders: (): JSONObject => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): ObjectID => {
        return mockProjectId;
      },
    },
  };
});

// The table: what the page puts above the rows, and a read of its own.
jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  const MockTable: FunctionComponent<ModelTableProps<BaseModel>> = (
    props: ModelTableProps<BaseModel>,
  ): ReactElement => {
    useEffect(() => {
      props.onFetchSuccess?.([], 0);
    }, []);

    return (
      <div>
        {props.topContent}
        <button
          onClick={() => {
            props.onFetchSuccess?.([], 0);
          }}
        >
          Refresh
        </button>
      </div>
    );
  };

  return { __esModule: true, default: MockTable };
});

import LogRecordingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Logs/Settings/RecordingRules";
import MetricRecordingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Metrics/Settings/RecordingRules";
import TraceRecordingRulesPage from "../../../../App/FeatureSet/Dashboard/src/Pages/Traces/Settings/RecordingRules";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import {
  getRecordingRulesRoute,
  LOG_RECORDING_RULES,
  METRIC_RECORDING_RULES,
  RecordingRulesList,
  TRACE_RECORDING_RULES,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/RecordingRule/RecordingRulesRoute";
import { SHARED_OUTPUT_METRIC_NAMES_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/RecordingRule/UseSharedOutputMetricNames";

interface RulesPage {
  label: string;
  page: FunctionComponent<PageComponentProps>;
  modelType: { new (): BaseModel };
  list: RecordingRulesList;
}

const METRICS: RulesPage = {
  label: "Metrics",
  page: MetricRecordingRulesPage,
  modelType: MetricRecordingRule,
  list: METRIC_RECORDING_RULES,
};
const LOGS: RulesPage = {
  label: "Logs",
  page: LogRecordingRulesPage,
  modelType: LogRecordingRule,
  list: LOG_RECORDING_RULES,
};
const TRACES: RulesPage = {
  label: "Traces",
  page: TraceRecordingRulesPage,
  modelType: TraceRecordingRule,
  list: TRACE_RECORDING_RULES,
};
const PAGES: Array<RulesPage> = [METRICS, LOGS, TRACES];

async function open(page: RulesPage): Promise<void> {
  await act(async (): Promise<void> => {
    render(
      <MemoryRouter>
        <page.page
          pageRoute={new Route("/dashboard/project/settings")}
          currentProject={null}
          hasPaymentMethod={true}
        />
      </MemoryRouter>,
    );
  });
}

// The notice's lines, as a reader sees them.
function lines(): Array<string> {
  const notice: HTMLElement | null = screen.queryByTestId(
    SHARED_OUTPUT_METRIC_NAMES_TEST_ID,
  );

  return Array.from(notice?.querySelectorAll("p") || []).map(
    (line: Element): string => {
      return withoutIsolateMarks(line.textContent || "");
    },
  );
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  mockReads = [];
  mockRules = new Map();
});

afterEach(async () => {
  cleanup();
  await i18next.changeLanguage("en");
});

describe.each(PAGES)(
  "$label > Settings > Recording Rules",
  (own: RulesPage) => {
    test("says which rules write one metric, and leads to those of another kind", async () => {
      mockRules.set(MetricRecordingRule, [
        { name: "Error rate", outputMetricName: "http.errors" },
      ]);
      mockRules.set(LogRecordingRule, [
        { name: "Errors in logs", outputMetricName: " http.errors " },
      ]);
      mockRules.set(TraceRecordingRule, [
        { name: "Failed spans", outputMetricName: "http.errors" },
      ]);

      await open(own);

      expect(lines()).toEqual([
        "Several recording rules write http.errors, so their numbers mix in every chart: Error rate (metric recording rule), Errors in logs (log recording rule), Failed spans (trace recording rule). Give each one an output metric name of its own.",
      ]);

      // The page's own rules are in the list under the notice.
      const links: Array<string | null> = within(
        screen.getByTestId(SHARED_OUTPUT_METRIC_NAMES_TEST_ID),
      )
        .getAllByRole("link")
        .map((link: HTMLElement): string | null => {
          return link.getAttribute("href");
        });

      expect(links).toEqual(
        PAGES.filter((page: RulesPage): boolean => {
          return page !== own;
        }).map((page: RulesPage): string => {
          return getRecordingRulesRoute(page.list, "http.errors").toString();
        }),
      );
    });

    test("says nothing while each of its rules writes a metric of its own", async () => {
      const [another, third] = PAGES.filter((page: RulesPage): boolean => {
        return page !== own;
      });

      mockRules.set(own.modelType, [
        { name: "Orders", outputMetricName: "orders" },
        { name: "Orders in capitals", outputMetricName: "Orders" },
      ]);
      // Two rules of other kinds that share a name are said on their own pages.
      for (const page of [another!, third!]) {
        mockRules.set(page.modelType, [
          { name: "Latency", outputMetricName: "latency" },
        ]);
      }

      await open(own);
      await waitFor(() => {
        expect(mockReads).toHaveLength(3);
      });

      expect(lines()).toEqual([]);
      // Only rules that are on: one that is off writes nothing.
      for (const read of mockReads) {
        expect(read.query).toEqual({
          projectId: mockProjectId,
          isEnabled: true,
        });
      }
    });

    test("leaves out a kind its reader may not read, and still says the rest", async () => {
      mockRules.set(own.modelType, [
        { name: "Orders", outputMetricName: "orders" },
        { name: "Orders again", outputMetricName: "orders" },
      ]);
      for (const page of PAGES) {
        if (page !== own) {
          mockRules.set(page.modelType, new Error("You may not read these."));
        }
      }

      await open(own);

      const kind: string = `${own.label.slice(0, -1).toLowerCase()} recording rule`;

      expect(lines()).toEqual([
        `Several recording rules write orders, so their numbers mix in every chart: Orders (${kind}), Orders again (${kind}). Give each one an output metric name of its own.`,
      ]);
    });
  },
);

test("the notice goes once the list is read again and every rule has a name of its own", async () => {
  mockRules.set(LogRecordingRule, [
    { name: "Latency", outputMetricName: "latency" },
  ]);
  mockRules.set(TraceRecordingRule, [
    { name: "Duration", outputMetricName: "latency" },
  ]);

  await open(LOGS);
  expect(lines()).toHaveLength(1);

  mockRules.set(LogRecordingRule, [
    { name: "Latency", outputMetricName: "gateway_latency" },
  ]);
  fireEvent.click(screen.getByText("Refresh"));

  await waitFor(() => {
    expect(lines()).toEqual([]);
  });
});

test("in German, the kinds of the rules too", async () => {
  await i18next.changeLanguage("de");
  mockRules.set(LogRecordingRule, [
    { name: "Latency", outputMetricName: "latency" },
  ]);
  mockRules.set(TraceRecordingRule, [
    { name: "Duration", outputMetricName: "latency" },
  ]);

  await open(TRACES);

  expect(lines()).toEqual([
    "Mehrere Aufzeichnungsregeln schreiben latency, deshalb vermischen sich ihre Werte in jedem Diagramm: Latency (Aufzeichnungsregel für Protokolle), Duration (Aufzeichnungsregel für Traces). Geben Sie der Ausgabemetrik jeder Regel einen eigenen Namen.",
  ]);
});
