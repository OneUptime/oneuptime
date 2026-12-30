import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * SEEN FROM THE HOST, AND FROM THE CLUSTER, ON ONEUPTIME HEALTH (#12820).
 *
 * `npm run doctor -- --report` on the Docker Compose server and the Helm
 * chart's doctor CronJob post what they saw, and the card lists it under
 * each view's heading: when the last report came and how often the check
 * runs, and what it found, or that it found nothing. That the reports
 * stopped is listed there too. The verdict counts them with the server's own
 * findings, and no finding is listed twice.
 *
 * Then the checks the doctor could not make (#22232): how many, and a row of
 * each with what was not checked and why, in the report's own words, and the
 * fix behind How to fix. They were one line, "Could not check: access,
 * access.", under "Everything looks right." and above "Nothing to fix or to
 * look at.".
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  const actual: { getFriendlyMessage: (err: unknown) => string } =
    jest.requireActual<{
      default: { getFriendlyMessage: (err: unknown) => string };
    }>("../../../UI/Utils/API/API").default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

// A self-hosted server, whatever config.env says.
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

import InstallationHealthSummary from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { FINDING_ROW_COPY } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingFold";
import { splitHostChecksFindings } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/HostChecksGroup";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import HostChecksUtil, {
  HOST_CHECKS_EVERY,
  HOST_CHECKS_LINES,
  HOST_CHECKS_SKIPPED,
  HOST_CHECKS_TITLES,
  HostCheckFinding,
  HostCheckSkipped,
  HostChecksFact,
  HostChecksSource,
  InstallationHealthHostChecksLine,
} from "../../../Types/InstallationHealth/HostChecks";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_CHECK_TITLES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "../../../Types/JSON";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import User from "../../../UI/Utils/User";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function renderCard(language: string = "en"): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: language,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [language]: { translation: readLocale(language) },
    },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <InstallationHealthSummary />
      </MemoryRouter>
    </I18nextProvider>,
  );

  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

// A text as a reader reads it: without the isolates a sentence sets its values in.
function readText(element: HTMLElement): string {
  return withoutIsolateMarks(element.textContent || "").replace(/\u00a0/g, " ");
}

const RECEIVED: string = "2026-12-06T08:00:00.000Z";

// A server where all is right but what the scheduled doctor reported.
function facts(hostChecks?: Array<HostChecksFact>): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...(hostChecks ? { hostChecks: hostChecks } : {}),
  };
}

// A view's last report, as the server keeps it.
function factOf(data: {
  source: HostChecksSource;
  everyMinutes?: number | null | undefined;
  findings?: Array<HostCheckFinding> | undefined;
  skipped?: Array<HostCheckSkipped> | undefined;
  isOverdue?: boolean | undefined;
}): HostChecksFact {
  return {
    report: {
      source: data.source,
      receivedAt: RECEIVED,
      checkedAt: RECEIVED,
      everyMinutes: data.everyMinutes === undefined ? 15 : data.everyMinutes,
      findings: data.findings || [],
      skipped: data.skipped || [],
    },
    isOverdue: data.isOverdue === true,
  };
}

const RESTARTING: HostCheckFinding = {
  id: "container-restarting",
  level: "fix",
  component: "app",
  title: "app restarted 6 times in the last hour.",
  fix: "Run npm run logs -- app to see why.",
};

// What HelmChart/Public/diagnose.sh --scheduled says of a list Kubernetes refuses the doctor.
const REFUSED_EVENTS: HostCheckSkipped = {
  id: "access-events-refused",
  component: "access",
  title:
    "Kubernetes does not let the doctor list events in namespace oneuptime, so these were not checked: the namespace's recent warning events",
  fix: "Run helm upgrade: it puts back the Role and the RoleBinding the chart gives the doctor's ServiceAccount, oneuptime-doctor.",
};
const REFUSED_VOLUMES: HostCheckSkipped = {
  id: "access-volumes-refused",
  component: "access",
  title:
    "Kubernetes does not let the doctor list PersistentVolumeClaims in namespace oneuptime, so these were not checked: whether every PersistentVolumeClaim is bound",
  fix: null,
};

function answerWith(
  hostChecks?: Array<HostChecksFact>,
): InstallationHealthAnswer {
  return InstallationHealthUtil.getAnswer({
    facts: facts(hostChecks),
    addressProof: null,
    checkedAt: RECEIVED,
  });
}

function respondWith(hostChecks?: Array<HostChecksFact>): void {
  respondWithAnswer(
    JSON.parse(JSON.stringify(answerWith(hostChecks))) as JSONObject,
  );
}

function respondWithAnswer(answer: JSONObject): void {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, answer, {}));
}

// The rows of the checks a view's doctor could not make.
function skippedRowsOf(view: HTMLElement): Array<HTMLElement> {
  return within(view).queryAllByTestId(
    "installation-health-host-check-skipped",
  );
}

function skippedWordsOf(view: HTMLElement): Array<string> {
  return within(view)
    .queryAllByTestId("installation-health-host-check-skipped-words")
    .map(readText);
}

const HOST_ROW: string = `installation-health-host-check-${RESTARTING.id}`;

beforeEach(() => {
  mockGet.mockReset();
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the card's views of the host and the cluster", () => {
  test("lists what the host's doctor found under Seen from the host, with when it reported and how often it runs, once", async () => {
    respondWith([
      factOf({ source: HostChecksSource.Host, findings: [RESTARTING] }),
    ]);

    await renderCard();

    const host: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-host",
    );

    expect(within(host).getByRole("heading")).toHaveTextContent(
      "Seen from the host",
    );
    expect(
      readText(
        within(host).getByTestId("installation-health-host-checks-last-report"),
      ),
    ).toMatch(/^Last report .+, from a check that runs every 15 minutes\.$/);

    const row: HTMLElement = within(host).getByTestId(HOST_ROW);

    expect(row).toHaveAttribute("data-level", InstallationHealthLevel.Fix);
    expect(
      readText(within(row).getByTestId("installation-health-finding-words")),
    ).toBe(
      "On the server, npm run doctor found: app restarted 6 times in the last hour.",
    );
    expect(row).toHaveTextContent("Run npm run logs -- app to see why.");

    // Listed once, under its view, and counted by the verdict.
    expect(screen.getAllByTestId(HOST_ROW)).toHaveLength(1);
    expect(
      screen.getByTestId("installation-health-fix-count"),
    ).toHaveTextContent("1 needs fixing");
    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(
      screen.queryByTestId("installation-health-host-checks-cluster"),
    ).toBeNull();
  });

  test("a view that found nothing says so, beside a card that says everything looks right", async () => {
    respondWith([
      factOf({ source: HostChecksSource.Cluster, everyMinutes: 60 }),
    ]);

    await renderCard();

    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toBeInTheDocument();

    const cluster: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-cluster",
    );

    expect(within(cluster).getByRole("heading")).toHaveTextContent(
      "Seen from the cluster",
    );
    expect(
      readText(
        within(cluster).getByTestId(
          "installation-health-host-checks-last-report",
        ),
      ),
    ).toMatch(/^Last report .+, from a check that runs every 1 hour\.$/);
    expect(
      within(cluster).getByTestId(
        "installation-health-host-checks-nothing-found",
      ),
    ).toHaveTextContent("Nothing to fix or to look at.");
  });

  test("a report run by hand says so", async () => {
    respondWith([
      factOf({ source: HostChecksSource.Host, everyMinutes: null }),
    ]);

    await renderCard();

    expect(
      readText(
        within(
          screen.getByTestId("installation-health-host-checks-host"),
        ).getByTestId("installation-health-host-checks-last-report"),
      ),
    ).toMatch(/^Last report .+, from a check run by hand\.$/);
  });

  test("reports that stopped are said under their view, with since when", async () => {
    respondWith([
      factOf({ source: HostChecksSource.Cluster, isOverdue: true }),
    ]);

    await renderCard();

    const cluster: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-cluster",
    );
    const row: HTMLElement = within(cluster).getByTestId(
      `installation-health-${InstallationHealthFindingId.ClusterChecksOverdue}`,
    );

    expect(
      readText(within(row).getByTestId("installation-health-finding-words")),
    ).toMatch(
      /^The Helm chart's doctor CronJob runs every 15 minutes, but has not reported since .+, so what only the cluster sees is not checked: OneUptime's pods, its Jobs and its volumes\.$/,
    );
    expect(
      within(cluster).getByTestId(
        "installation-health-host-checks-last-report",
      ),
    ).toHaveClass("text-amber-700");
    expect(
      within(cluster).queryByTestId(
        "installation-health-host-checks-nothing-found",
      ),
    ).toBeNull();
  });

  test("a server no doctor reports to shows neither view", async () => {
    respondWith();

    await renderCard();

    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("installation-health-host-checks-host"),
    ).toBeNull();
    expect(
      screen.queryByTestId("installation-health-host-checks-cluster"),
    ).toBeNull();
  });
});

describe("the checks the doctor could not make (#22232)", () => {
  test("are counted under what it found, then said one by one: what was not checked and why, and how to let it run where the report has it", async () => {
    respondWith([
      factOf({
        source: HostChecksSource.Cluster,
        findings: [RESTARTING],
        skipped: [REFUSED_EVENTS, REFUSED_VOLUMES],
      }),
    ]);

    await renderCard();

    const cluster: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-cluster",
    );
    const line: HTMLElement = within(cluster).getByTestId(
      "installation-health-host-checks-skipped",
    );

    expect(readText(line)).toBe("2 checks could not run.");
    // The report's own words, to their full stop: never the one word "access".
    expect(skippedWordsOf(cluster)).toEqual([
      `${REFUSED_EVENTS.title}.`,
      `${REFUSED_VOLUMES.title}.`,
    ]);

    // What was found comes first, and the line is over its own rows.
    const inOrder: Array<HTMLElement> = [
      within(cluster).getByTestId(
        `installation-health-cluster-check-${RESTARTING.id}`,
      ),
      line,
      ...skippedRowsOf(cluster),
    ];

    for (let index: number = 1; index < inOrder.length; index++) {
      expect(
        inOrder[index - 1]!.compareDocumentPosition(inOrder[index]!) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }

    // The fix waits behind the control a finding's does, described by its row's sentence.
    const [events, volumes] = skippedRowsOf(cluster);
    const toggle: HTMLElement = within(events!).getByRole("button", {
      name: FINDING_ROW_COPY.howToFix,
      description: `${REFUSED_EVENTS.title}.`,
    });
    const fold: HTMLElement = within(events!).getByTestId(
      "installation-health-finding-fold",
    );

    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(fold).not.toBeVisible();
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(fold).toBeVisible();
    expect(readText(fold)).toBe(REFUSED_EVENTS.fix);

    // No fix in the report: no control that opens nothing.
    expect(within(volumes!).queryByRole("button")).toBeNull();
  });

  test("keep the card from saying that everything looks right, and their view that nothing is to look at", async () => {
    respondWith([
      factOf({
        source: HostChecksSource.Cluster,
        skipped: [REFUSED_EVENTS, REFUSED_VOLUMES],
      }),
    ]);

    await renderCard();

    const checked: number = answerWith([
      factOf({ source: HostChecksSource.Cluster }),
    ]).checked.length;

    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(
      readText(screen.getByTestId("installation-health-unchecked-summary")),
    ).toBe(
      `Nothing wrong found in ${checked} of ${checked + 2} checks; 2 could not run.`,
    );
    expect(screen.getByTestId("installation-health-verdict")).toHaveAttribute(
      "data-level",
      InstallationHealthLevel.Warn,
    );

    const cluster: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-cluster",
    );

    expect(
      within(cluster).queryByTestId(
        "installation-health-host-checks-nothing-found",
      ),
    ).toBeNull();
    expect(
      readText(
        within(cluster).getByTestId("installation-health-host-checks-skipped"),
      ),
    ).toBe("Nothing wrong found, but 2 checks could not run.");
    expect(skippedRowsOf(cluster)).toHaveLength(2);
  });

  test("one is said as one", async () => {
    respondWith([
      factOf({ source: HostChecksSource.Host, skipped: [REFUSED_EVENTS] }),
    ]);

    await renderCard();

    expect(
      readText(screen.getByTestId("installation-health-host-checks-skipped")),
    ).toBe("Nothing wrong found, but 1 check could not run.");
  });

  test("without a sentence in the report are said by their name", async () => {
    respondWith([
      factOf({
        source: HostChecksSource.Host,
        skipped: [
          { id: "containers", component: null, title: null, fix: null },
          {
            id: "certificate-unchecked",
            component: "certificate",
            title: null,
            fix: "Install openssl.",
          },
        ],
      }),
    ]);

    await renderCard();

    const host: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-host",
    );

    expect(skippedWordsOf(host)).toEqual(["containers", "certificate"]);
    expect(
      readText(
        within(skippedRowsOf(host)[1]!).getByTestId(
          "installation-health-finding-fold",
        ),
      ),
    ).toBe("Install openssl.");
  });

  test("of a server of before 19.1, which names them alone, are not lost while an upgrade rolls out", async () => {
    const answer: JSONObject = JSON.parse(
      JSON.stringify(
        answerWith([factOf({ source: HostChecksSource.Cluster })]),
      ),
    ) as JSONObject;
    const line: JSONObject = (answer["hostChecks"] as Array<JSONObject>)[0]!;

    delete line["skippedChecks"];
    line["skipped"] = ["access", "storage"];
    respondWithAnswer(answer);

    await renderCard();

    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(
      skippedWordsOf(
        screen.getByTestId("installation-health-host-checks-cluster"),
      ),
    ).toEqual(["access", "storage"]);
  });

  test("on a page read from the right, are counted in its language and read from the left in the report's English", async () => {
    respondWith([
      factOf({
        source: HostChecksSource.Cluster,
        findings: [RESTARTING],
        skipped: [REFUSED_EVENTS],
      }),
    ]);

    await renderCard("fa");

    const persian: Record<string, unknown> = readLocale("fa");
    const cluster: HTMLElement = screen.getByTestId(
      "installation-health-host-checks-cluster",
    );

    expect(
      readText(
        within(cluster).getByTestId("installation-health-host-checks-skipped"),
      ),
    ).toBe(
      String(persian[`${HOST_CHECKS_SKIPPED.afterFindings.other}_one`]).replace(
        "{{count}}",
        "۱",
      ),
    );

    const row: HTMLElement = skippedRowsOf(cluster)[0]!;

    expect(
      within(row).getByTestId("installation-health-host-check-skipped-words"),
    ).toHaveAttribute("dir", "ltr");
    expect(within(row).getByRole("button")).toHaveTextContent(
      String(persian[FINDING_ROW_COPY.howToFix]),
    );
    expect(within(row).getByText(REFUSED_EVENTS.fix!)).toHaveAttribute(
      "dir",
      "ltr",
    );
    // A finding's fix in the doctor's English too.
    expect(within(cluster).getByText(RESTARTING.fix!)).toHaveAttribute(
      "dir",
      "ltr",
    );
  });
});

describe("splitHostChecksFindings", () => {
  const finding: (id: string) => InstallationHealthFinding = (
    id: string,
  ): InstallationHealthFinding => {
    return { id: id } as InstallationHealthFinding;
  };
  const line: (source: HostChecksSource) => InstallationHealthHostChecksLine = (
    source: HostChecksSource,
  ): InstallationHealthHostChecksLine => {
    return {
      source: source,
      receivedAt: RECEIVED,
      everyMinutes: 15,
      isOverdue: false,
      skippedChecks: [],
    };
  };

  test("sets apart the findings of the views the answer has a line of, and leaves every other where it was", () => {
    const split: ReturnType<typeof splitHostChecksFindings> =
      splitHostChecksFindings({
        findings: [
          finding("valkey"),
          finding("host-check-container-restarting"),
          finding("cluster-checks-overdue"),
          finding("host-checks-overdue"),
        ],
        lines: [line(HostChecksSource.Host)],
      });

    expect(
      split.own.map((each: InstallationHealthFinding): string => {
        return each.id;
      }),
    ).toEqual(["valkey", "cluster-checks-overdue"]);
    expect(
      (split.bySource[HostChecksSource.Host] || []).map(
        (each: InstallationHealthFinding): string => {
          return each.id;
        },
      ),
    ).toEqual(["host-check-container-restarting", "host-checks-overdue"]);
    expect(split.bySource[HostChecksSource.Cluster]).toBeUndefined();
  });
});

describe("the words, in every language the Admin Dashboard speaks", () => {
  const ids: Array<InstallationHealthFindingId> = [
    InstallationHealthFindingId.HostCheck,
    InstallationHealthFindingId.ClusterCheck,
    InstallationHealthFindingId.HostChecksOverdue,
    InstallationHealthFindingId.ClusterChecksOverdue,
  ];
  const sentences: Array<string> = [
    INSTALLATION_HEALTH_CHECK_TITLES[InstallationHealthCheck.HostChecks],
    ...Object.values(HOST_CHECKS_TITLES),
    ...Object.values(HOST_CHECKS_LINES),
    ...ids.flatMap((id: InstallationHealthFindingId): Array<string> => {
      return [
        INSTALLATION_HEALTH_WORDS[id].title,
        INSTALLATION_HEALTH_WORDS[id].words,
        INSTALLATION_HEALTH_WORDS[id].fix,
      ];
    }),
  ];
  const plurals: Array<{ one: string; other: string }> = [
    ...Object.values(HOST_CHECKS_EVERY),
    ...Object.values(HOST_CHECKS_SKIPPED),
  ];

  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has each, with its placeholders",
    (locale: string) => {
      const words: Record<string, unknown> = readLocale(locale);

      for (const key of sentences) {
        expect({ locale, key, has: typeof words[key] }).toEqual({
          locale,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
          getTemplatePlaceholders(key).sort(),
        );
      }

      for (const plural of plurals) {
        expect(typeof words[plural.other]).toBe("string");
        expect(typeof words[`${plural.other}_one`]).toBe("string");
      }
    },
  );

  test("English says each as written", () => {
    const english: Record<string, unknown> = readLocale("en");

    for (const key of sentences) {
      expect(english[key]).toBe(key);
    }

    for (const plural of plurals) {
      expect(english[plural.other]).toBe(plural.other);
      expect(english[`${plural.other}_one`]).toBe(plural.one);
    }
  });

  test("a view's line says how often in the plural of its count", () => {
    expect(HostChecksUtil.getEvery(15)).toEqual({
      ...HOST_CHECKS_EVERY.minute,
      count: 15,
    });
    expect(HostChecksUtil.getEvery(60)).toEqual({
      ...HOST_CHECKS_EVERY.hour,
      count: 1,
    });
  });
});
