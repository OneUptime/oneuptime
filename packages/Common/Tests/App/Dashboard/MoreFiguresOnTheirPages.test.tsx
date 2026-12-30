// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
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
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import DataObservabilityApi from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/DataObservabilityApi";
import WatchedTablesCost from "../../../../App/FeatureSet/Dashboard/src/Components/DataObservability/WatchedTablesCost";
import MonitorOverviewStatBar from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOverviewStatBar";
import MonitorUptimeHistoryCard from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorUptimeHistoryCard";
import { MonitorOpenWorkSide } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOverviewTypes";
import ReplayRailDetail, {
  ReplayRailLinks,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplayRailDetail";
import { ReplaySignal } from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/Rail/ReplaySignalTypes";
import HistoryChartBarColorPreview, {
  BAR_COLOR_PREVIEW_TEST_ID,
  BAR_COLOR_PREVIEW_WARNING_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/StatusPage/HistoryChartBarColorPreview";
import TraceWaterfall from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TraceDetail/TraceWaterfall";
import {
  OverviewSection,
  resolveSection,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/OverviewSection";
import {
  FULL_VIEWPORT,
  SpanTree,
  buildSpanTree,
  flattenVisibleRows,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/TraceWaterfall";
import { SpanKind } from "../../../Models/AnalyticsModels/Span";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { Green, Red, Yellow } from "../../../Types/BrandColors";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import {
  MonitorUptimeSummary,
  MonitorUptimeWindowKey,
  MonitorUptimeWindowTotal,
} from "../../../Types/Monitor/MonitorUptimeSummary";
import ObjectID from "../../../Types/ObjectID";
import Detail from "../../../UI/Components/Detail/Detail";
import Table from "../../../UI/Components/Table/Table";
import FieldType from "../../../UI/Components/Types/FieldType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * MORE FIGURES WHERE A PAGE DRAWS THEM (#22160).
 *
 * MoreFiguresInThePagesLanguage holds the helpers; this holds what a person
 * sees, on the real parts of the pages with the shipped locale files: a
 * table's percentages and amounts, a detail card's amount, a monitor's
 * uptime, the kinds of day of a status page, a replay's request and a
 * trace's time axis. Each read "99.93%", "12.5 USD", "1.2KB" and "0.2 s" in
 * every language.
 */

const ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const DAY: number = 86400;

type Language = "en" | "de" | "fa";

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
      fa: { translation: readDashboardLocale("fa") },
    },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  standInForGlobalConfig();
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  } as never);
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  setDateDisplayLanguage("en");
  await i18next.changeLanguage("en");
});

async function speak(language: Language): Promise<void> {
  setDateDisplayLanguage(language);
  await i18next.changeLanguage(language);
}

// What an element says, without the marks around a value or a sign.
function read(element: Element | null): string {
  return withoutIsolateMarks(element?.textContent || "")
    .replace(/[\u200E\u200F]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

type MoneyRow = { _id: string; coverage: number; budget: number };

describe("a table's percentages and amounts", () => {
  test.each<[Language, string, string]>([
    ["en", "99.93%", "12.5 USD"],
    ["de", "99,93 %", "12,5 USD"],
    ["fa", "۹۹٫۹۳٪", "۱۲٫۵ USD"],
  ])("in %s", async (language: Language, share: string, amount: string) => {
    await speak(language);

    const { container } = render(
      <MemoryRouter>
        <Table<MoneyRow>
          id="figures"
          data={[{ _id: "1", coverage: 99.93, budget: 1250 }]}
          columns={[
            { title: "Coverage", type: FieldType.Percent, key: "coverage" },
            { title: "Budget", type: FieldType.USDCents, key: "budget" },
          ]}
          currentPageNumber={1}
          totalItemsCount={1}
          itemsOnPage={10}
          error=""
          isLoading={false}
          singularLabel="Row"
          pluralLabel="Rows"
          sortOrder={SortOrder.Ascending}
          sortBy={null}
          onSortChanged={() => {}}
          onNavigateToPage={() => {}}
        />
      </MemoryRouter>,
    );

    const cells: Array<string> = Array.from(
      container.querySelectorAll("tbody td"),
    ).map((cell: Element): string => {
      return read(cell);
    });

    expect(cells).toContain(share);
    expect(cells).toContain(amount);
  });
});

describe("a detail card's amount", () => {
  test.each<[Language, string]>([
    ["en", "$1,250.50USD"],
    ["de", "1.250,50USD"],
    ["fa", "۱٬۲۵۰٫۵۰USD"],
  ])("in %s", async (language: Language, amount: string) => {
    await speak(language);

    render(
      <Detail<{ balance: number }>
        item={{ balance: 125_050 }}
        fields={[
          { key: "balance", title: "Balance", fieldType: FieldType.USDCents },
        ]}
      />,
    );

    expect(read(screen.getByTestId("detail-usd-value"))).toBe(amount);
  });
});

const UP: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const DOWN: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

// A window with half an hour and more down, out of its whole length.
function windowOf(
  key: MonitorUptimeWindowKey,
  days: number,
  downSeconds: number,
): MonitorUptimeWindowTotal {
  return {
    key: key,
    startDate: new Date(NOW.getTime() - days * DAY * 1000),
    endDate: NOW,
    windowSeconds: days * DAY,
    coveredSeconds: days * DAY,
    statusDurations: [
      { monitorStatusId: UP, seconds: days * DAY - downSeconds },
      { monitorStatusId: DOWN, seconds: downSeconds },
    ],
  };
}

function uptimeSummary(): OverviewSection<MonitorUptimeSummary> {
  return resolveSection<MonitorUptimeSummary>({
    value: {
      monitorId: ID,
      timezone: "UTC",
      generatedAt: NOW,
      startDate: new Date(NOW.getTime() - 90 * DAY * 1000),
      endDate: NOW,
      buckets: [],
      windows: [
        windowOf(MonitorUptimeWindowKey.Last24Hours, 1, 864),
        windowOf(MonitorUptimeWindowKey.Last7Days, 7, 6048),
        windowOf(MonitorUptimeWindowKey.Last30Days, 30, 6480),
        windowOf(MonitorUptimeWindowKey.Last90Days, 90, 7776),
      ],
      isComplete: true,
      completeFrom: null,
      statuses: [
        {
          id: UP,
          name: "Operational",
          color: "#10B981",
          isOperationalState: true,
          isOfflineState: false,
          priority: 1,
        },
        {
          id: DOWN,
          name: "Offline",
          color: "#EF4444",
          isOperationalState: false,
          isOfflineState: true,
          priority: 3,
        },
      ],
    },
    subjectId: ID.toString(),
  });
}

describe("a monitor's uptime", () => {
  test.each<[Language, Array<string>, string]>([
    ["en", ["99%", "99%", "99.75%"], "99.9%"],
    ["de", ["99 %", "99 %", "99,75 %"], "99,9 %"],
    ["fa", ["۹۹٪", "۹۹٪", "۹۹٫۷۵٪"], "۹۹٫۹٪"],
  ])(
    "in %s, on its tiles and over its history",
    async (language: Language, tiles: Array<string>, history: string) => {
      const nothingOpen: OverviewSection<MonitorOpenWorkSide> =
        resolveSection<MonitorOpenWorkSide>({
          value: { count: 0, rows: [] },
          subjectId: ID.toString(),
        });
      await speak(language);

      render(
        <MemoryRouter>
          <MonitorOverviewStatBar
            monitorId={ID}
            summary={uptimeSummary()}
            caveat={null}
            openWork={{ incidents: nothingOpen, alerts: nothingOpen }}
          />
          <MonitorUptimeHistoryCard
            summary={uptimeSummary()}
            incidents={resolveSection({ value: [], subjectId: ID.toString() })}
            monitorCreatedAt={new Date("2025-01-01T00:00:00.000Z")}
            onRetry={() => {}}
          />
        </MemoryRouter>,
      );

      expect(
        ["24h", "7d", "30d"].map((name: string): string => {
          return read(document.getElementById(`monitor-uptime-${name}`));
        }),
      ).toEqual(
        tiles.map((tile: string): string => {
          return expect.stringContaining(tile) as unknown as string;
        }),
      );
      expect(read(document.body)).toContain(history);
    },
  );
});

describe("the kinds of day of a status page", () => {
  test.each<[Language, Array<string>, string]>([
    [
      "en",
      ["100%", "99.9306% or more", "95.5% or more"],
      "The 99.95% rule never colors a day",
    ],
    [
      "de",
      ["100 %", "99,9306 % oder mehr", "95,5 % oder mehr"],
      "Die Regel für 99,95 % färbt nie einen Tag",
    ],
    [
      "fa",
      ["۱۰۰٪", "۹۹٫۹۳۰۶٪ یا بیشتر", "۹۵٫۵٪ یا بیشتر"],
      "قانون ۹۹٫۹۵٪ هرگز روزی را رنگ نمی‌کند",
    ],
  ])(
    "in %s",
    async (language: Language, names: Array<string>, warning: string) => {
      await speak(language);

      render(
        <HistoryChartBarColorPreview
          projectId={ID}
          rules={[
            { uptimePercentGreaterThanOrEqualTo: 100, barColor: Green },
            {
              uptimePercentGreaterThanOrEqualTo: 100 * (1 - 1 / 1440),
              barColor: Yellow,
            },
            { uptimePercentGreaterThanOrEqualTo: 99.95, barColor: Yellow },
            { uptimePercentGreaterThanOrEqualTo: 95.5, barColor: Red },
          ]}
          fallbackColor={Green}
        />,
      );

      const preview: HTMLElement = await screen.findByTestId(
        BAR_COLOR_PREVIEW_TEST_ID,
      );
      const headers: string = within(preview)
        .getAllByRole("columnheader")
        .map((header: HTMLElement): string => {
          return read(header);
        })
        .join(" | ");

      for (const name of names) {
        expect(headers).toContain(name);
      }

      expect(
        screen
          .getAllByTestId(BAR_COLOR_PREVIEW_WARNING_TEST_ID)
          .map((element: HTMLElement): string => {
            return read(element);
          })
          .join(" "),
      ).toContain(warning);
    },
  );
});

const NO_LINKS: ReplayRailLinks = {
  traceView: () => {
    return null;
  },
  spanView: () => {
    return null;
  },
  exceptionGroup: () => {
    return null;
  },
  logsAtMoment: () => {
    return null;
  },
};

function drawReplayDetail(signal: Partial<ReplaySignal>): void {
  const whole: ReplaySignal = {
    id: "rec:0:1",
    source: "recording",
    offsetMs: 9000,
    severity: "info",
    links: {},
    alignment: "exact",
    ...signal,
  } as ReplaySignal;

  render(
    <MemoryRouter>
      <ReplayRailDetail
        signal={whole}
        signals={[whole]}
        links={NO_LINKS}
        spanSlot={null}
        onLoadBackend={() => {}}
        onSeek={() => {}}
        onSelectSignal={() => {}}
        onClose={() => {}}
        startTimeUnixMs={NOW.getTime()}
      />
    </MemoryRouter>,
  );
}

describe("a session replay's details", () => {
  test.each<[Language, string, string]>([
    ["en", "2.4s", "1.2KB"],
    ["de", "2,4s", "1,2KB"],
    ["fa", "۲٫۴s", "۱٫۲KB"],
  ])(
    "a request, in %s",
    async (language: Language, time: string, size: string) => {
      await speak(language);

      drawReplayDetail({
        kind: "network",
        title: "GET 200 /api/orders",
        detail: {
          method: "GET",
          url: "https://api.example.com/api/orders",
          origin: "https://api.example.com",
          path: "/api/orders",
          status: 200,
          durationMs: 2400,
          responseBytes: 1229,
          requestBytes: null,
          initiator: "fetch",
          traceId: null,
          isError: false,
          failedBeforeResponse: false,
          aborted: false,
          isCapMarker: false,
          isSlow: false,
          atUnixMs: null,
        },
      } as unknown as Partial<ReplaySignal>);

      const detail: string = read(screen.getByTestId("rail-detail"));

      expect(detail).toContain(time);
      expect(detail).toContain(size);
    },
  );

  test.each<[Language, string]>([
    ["en", "0.105"],
    ["de", "0,105"],
    ["fa", "۰٫۱۰۵"],
  ])("a layout shift, in %s", async (language: Language, shift: string) => {
    await speak(language);

    drawReplayDetail({
      kind: "performance",
      title: "CLS 0.105",
      detail: {
        kind: "web-vital",
        metric: "CLS",
        value: 0.105,
        rating: "needs-improvement",
        durationMs: null,
        budgetMs: null,
        isOverBudget: true,
        navigationType: null,
        atUnixMs: null,
      },
    } as unknown as Partial<ReplaySignal>);

    expect(read(screen.getByTestId("rail-detail"))).toContain(shift);
  });
});

/*
 * The label of a bar holds a time and its share of the trace. The time axis
 * reads left to right in every language, and there a Persian share was
 * drawn between the time's figure and its unit: the label takes the
 * direction of its own words.
 */
describe("a trace's time axis, and the label of a bar", () => {
  test.each<[Language, string, string]>([
    ["en", "0.2 s", "1 s(100%)"],
    ["de", "0,2 s", "1 Sek.(100 %)"],
    ["fa", "۰٫۲ s", "۱ ثانیه(۱۰۰٪)"],
  ])("in %s", async (language: Language, tick: string, label: string) => {
    const tree: SpanTree = buildSpanTree([
      {
        spanId: "root",
        parentSpanId: "",
        name: "GET /checkout",
        serviceId: "svc",
        startTimeUnixNano: 0,
        endTimeUnixNano: 1e9,
        durationUnixNano: 1e9,
        isError: false,
        kind: SpanKind.Server,
      },
    ]);
    await speak(language);

    render(
      <TraceWaterfall
        tree={tree}
        rows={flattenVisibleRows(tree, new Set<string>(), null)}
        serviceInfoById={new Map()}
        selectedSpanId={null}
        onSelectSpan={() => {}}
        onSetCollapsed={() => {}}
        onExpandAll={() => {}}
        onCollapseAll={() => {}}
        linkedSpanIds={new Set<string>()}
        criticalPathSpanIds={null}
        searchText=""
        viewport={FULL_VIEWPORT}
        onViewportChange={() => {}}
        revealRequest={0}
        emptyMessage="No spans match the current filters."
      />,
    );

    expect(
      screen
        .getAllByTestId("trace-axis-tick")
        .map((element: HTMLElement): string => {
          return read(element);
        }),
    ).toContain(tick);

    const bar: HTMLElement | null = screen.getByTestId(
      "trace-waterfall-bar-percent",
    ).parentElement;

    expect(read(bar)).toBe(label);
    expect(bar).toHaveAttribute("dir", "auto");
  });
});

// What the tables of Data Observability cost, and the prices that make it.
describe("the cost of the tables a project watches", () => {
  test.each<[Language, string, string]>([
    [
      "en",
      "Tables watched: 1,275, about $1,250 a month.",
      "The first 25 tables are free, then $1 a table a month, and $0.50 above 5,000. Views are free.",
    ],
    [
      "de",
      "Überwachte Tabellen: 1.275, etwa 1.250 $ im Monat.",
      "Die ersten 25 Tabellen sind kostenlos, danach 1 $ pro Tabelle im Monat und 0,50 $ ab 5.000. Views sind kostenlos.",
    ],
    [
      "fa",
      "جدول‌های پایش‌شده: ۱٬۲۷۵، حدود $۱٬۲۵۰ در ماه.",
      "۲۵ جدول نخست رایگان است، سپس $۱ برای هر جدول در ماه و بالای ۵٬۰۰۰، $۰٫۵۰. نماها رایگان هستند.",
    ],
  ])("in %s", async (language: Language, cost: string, prices: string) => {
    jest.spyOn(DataObservabilityApi, "getWatchedTables").mockResolvedValue({
      isBilled: true,
      isCharging: true,
      tableCount: 1275,
      monthlyCostInUSD: 1250,
      pricing: {
        includedTables: 25,
        pricePerTableInUSD: 1,
        volumePricePerTableInUSD: 0.5,
        volumeThresholdInTables: 5000,
      },
      canAddTables: true,
    });
    await speak(language);

    const { container } = render(<WatchedTablesCost />);

    await waitFor(() => {
      expect(container.querySelectorAll("p")).toHaveLength(2);
    });

    const [total, rate] = Array.from(container.querySelectorAll("p"));
    expect(read(total!)).toBe(cost);
    expect(read(rate!)).toBe(prices);
  });
});
