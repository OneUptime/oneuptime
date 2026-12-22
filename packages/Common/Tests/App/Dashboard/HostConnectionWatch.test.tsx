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
} from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import { Mock } from "jest-mock";
import fs from "fs";
import path from "path";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import HostConnectionWatch, {
  HOST_CONNECTION_CLOCK_MARGIN_MS,
  HOST_CONNECTION_POLL_INTERVAL_MS,
  HOST_CONNECTION_WAITING_TEXT,
  HOST_HAND_OVER_WAITING_TEXT,
} from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostConnectionWatch";
import {
  HOST_ANDROID_CONNECTION_HELP_TEXT,
  HOST_CONNECTION_HELP_AFTER_MS,
  HOST_CONNECTION_HELP_TEXT,
  HOST_CONNECTION_STAGE_SENTENCES,
  HOST_FIRST_DATA_HELP_AFTER_MS,
  HOST_FIRST_DATA_HELP_TEXT,
  HostConnectionStage,
} from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/HostConnectionProgress";
import AddHostGuide from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddHostGuide";
import { getConfiguredOneUptimeUrl } from "../../../../App/FeatureSet/Dashboard/src/Components/SetupGuide/ConfiguredOneUptimeUrl";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import Host from "../../../Models/DatabaseModels/Host";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  HostCollectorConfigStatus,
  HostCollectorOsType,
} from "../../../Types/HostCollector/HostCollector";
import ObjectID from "../../../Types/ObjectID";
import {
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

/*
 * The last step of adding a host, as the person sees it: waiting for the
 * host, then connected and waiting for its first data, then green once its
 * data is in - or, when its collector says why it may never report, that
 * reason and the way to its Collector page. A stage that should have moved
 * on says what to check, with the command that reads the collector's log
 * for the host's system. In every language the Dashboard ships.
 *
 * Only the data boundary is replaced: ModelAPI.getList answers from the
 * hosts a test puts on the "server", matching the step's query as the
 * server would (its _id, collectorRegisteredAt >= the start it asks for).
 */

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return React.createElement("div", {}, props.text);
    },
  };
});

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

const LANGUAGES: Array<string> = fs
  .readdirSync(LOCALES_DIR)
  .filter((file: string): boolean => {
    return file.endsWith(".json");
  })
  .map((file: string): string => {
    return file.replace(".json", "");
  })
  .sort();

const LOCALES: Record<string, Record<string, string>> = {};

function readLocale(language: string): Record<string, string> {
  if (!LOCALES[language]) {
    LOCALES[language] = JSON.parse(
      fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
    ) as Record<string, string>;
  }
  return LOCALES[language]!;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const HOST_ID: string = "30000000-0000-4000-8000-000000000105";
const OPENED_AT: Date = new Date("2026-12-03T10:00:00.000Z");

// The marks a sentence read right to left sets its values apart with.
const DIRECTION_MARKS: Array<string> = [
  0x2066, 0x2067, 0x2068, 0x2069, 0x200e, 0x200f, 0x061c,
].map((code: number): string => {
  return String.fromCharCode(code);
});

// The spaces no line breaks at, which French sets before its marks.
const HELD_SPACES: Array<string> = [0x00a0, 0x202f].map(
  (code: number): string => {
    return String.fromCharCode(code);
  },
);

// What the step's words read as on screen, whatever sets them apart.
function readable(text: string | null | undefined): string {
  let result: string = text || "";
  for (const mark of DIRECTION_MARKS) {
    result = result.split(mark).join("");
  }
  for (const space of HELD_SPACES) {
    result = result.split(space).join(" ");
  }
  return result;
}

// A sentence of the step as the reader's language words it.
function worded(
  language: string,
  key: string,
  values: Record<string, string> = {},
): string {
  let text: string = readLocale(language)[key] as string;
  for (const name of Object.keys(values)) {
    text = text.split(`{{${name}}}`).join(values[name] as string);
  }
  return readable(text);
}

interface ServerHost {
  _id: string;
  name: string;
  hostIdentifier: string;
  osType?: string | undefined;
  createdAt?: Date | undefined;
  collectorRegisteredAt?: Date | undefined;
  lastSeenAt?: Date | undefined;
  collectorInstanceUid?: string | undefined;
  collectorLastContactAt?: Date | undefined;
  collectorConfigStatus?: string | undefined;
  collectorConfigError?: string | undefined;
  isCollectorHealthy?: boolean | undefined;
  collectorHealthError?: string | undefined;
}

interface ListRequest {
  modelType: unknown;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
}

let hosts: Array<ServerHost> = [];
let hostRequests: Array<ListRequest> = [];
let failingLooks: number = 0;

function toHost(record: ServerHost): Host {
  const host: Host = new Host();
  Object.assign(host, record);
  return host;
}

function matches(record: ServerHost, query: Record<string, unknown>): boolean {
  const id: unknown = query["_id"];
  if (id !== undefined && id !== null && id.toString() !== record._id) {
    return false;
  }

  const registeredAt: unknown = query["collectorRegisteredAt"];
  if (registeredAt instanceof GreaterThanOrEqual) {
    const start: Date = registeredAt.value as Date;
    if (
      !record.collectorRegisteredAt ||
      record.collectorRegisteredAt.getTime() < start.getTime()
    ) {
      return false;
    }
  }

  const osType: unknown = query["osType"];
  if (typeof osType === "string" && record.osType !== osType) {
    return false;
  }

  const createdAt: unknown = query["createdAt"];
  if (createdAt instanceof GreaterThanOrEqual) {
    const start: Date = createdAt.value as Date;
    if (!record.createdAt || record.createdAt.getTime() < start.getTime()) {
      return false;
    }
  }

  return true;
}

// A host's collector registers now, as the one command makes it do.
function register(fields: Partial<ServerHost> = {}): ServerHost {
  const record: ServerHost = {
    _id: HOST_ID,
    name: "web-09",
    hostIdentifier: "web-09",
    osType: "linux",
    collectorRegisteredAt: new Date(),
    collectorInstanceUid: "0190a1c2-77d4-7c11-8a3e-5b1f00000105",
    collectorLastContactAt: new Date(),
    collectorConfigStatus: HostCollectorConfigStatus.Waiting,
    ...fields,
  };
  hosts = [
    ...hosts.filter((host: ServerHost): boolean => {
      return host._id !== record._id;
    }),
    record,
  ];
  return record;
}

// What the server writes as the host's data arrives.
function sendData(record: ServerHost): void {
  record.lastSeenAt = new Date();
  record.collectorConfigStatus = HostCollectorConfigStatus.Applied;
  record.isCollectorHealthy = true;
}

async function flush(): Promise<void> {
  for (let i: number = 0; i < 5; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

// Let the step's polling run for `ms`.
async function advance(ms: number): Promise<void> {
  await act(async () => {
    jest.advanceTimersByTime(ms);
  });
  await flush();
}

// One more look: the next poll and its answer.
async function nextLook(): Promise<void> {
  await advance(HOST_CONNECTION_POLL_INTERVAL_MS);
}

let onHostConnected: Mock<(host: Host) => void>;
let onHostReporting: Mock<(host: Host) => void>;

async function renderWatch(
  props: Partial<React.ComponentProps<typeof HostConnectionWatch>> = {},
  language: string = "en",
): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });

  await act(async () => {
    render(
      <MemoryRouter>
        <HostConnectionWatch
          since={OPENED_AT}
          onHostConnected={onHostConnected}
          onHostReporting={onHostReporting}
          {...props}
        />
      </MemoryRouter>,
    );
  });
  await flush();
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};
  for (const language of LANGUAGES) {
    resources[language] = { translation: readLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  jest.useFakeTimers({ doNotFake: ["performance"] });
  jest.setSystemTime(OPENED_AT);
  // The step's checks come exactly on their interval.
  tickOnTheInterval();
  hosts = [];
  hostRequests = [];
  failingLooks = 0;
  onHostConnected = jest.fn<(host: Host) => void>();
  onHostReporting = jest.fn<(host: Host) => void>();

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(ModelAPI, "getList").mockImplementation(((
    request: ListRequest,
  ): Promise<unknown> => {
    if (request.modelType !== Host) {
      // The guide's key picker: no key yet.
      return Promise.resolve({ data: [], count: 0, skip: 0, limit: 50 });
    }

    hostRequests.push(request);

    if (failingLooks > 0) {
      failingLooks--;
      return Promise.reject(new Error("OneUptime could not be reached."));
    }

    const found: Array<Host> = hosts
      .filter((record: ServerHost): boolean => {
        return matches(record, request.query);
      })
      .sort((a: ServerHost, b: ServerHost): number => {
        return (
          (b.collectorRegisteredAt?.getTime() || 0) -
          (a.collectorRegisteredAt?.getTime() || 0)
        );
      })
      .slice(0, request.limit)
      .map(toHost);

    return Promise.resolve({
      data: found,
      count: found.length,
      skip: 0,
      limit: request.limit,
    });
  }) as never);
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
  resetTabVisibility();
  await act(async () => {
    await i18next.changeLanguage("en");
  });
});

describe("waiting for the host", () => {
  test("says it waits, and updates by itself", async () => {
    await renderWatch();

    const waiting: HTMLElement = screen.getByTestId("host-connection-waiting");
    expect(waiting).toHaveTextContent(HOST_CONNECTION_WAITING_TEXT);
    expect(waiting).toHaveAttribute("role", "status");
    expect(waiting).toHaveAttribute("aria-live", "polite");
    expect(screen.queryByTestId("host-connection-help")).toBeNull();
  });

  test("asks for a host whose collector registered since the guide opened, with what it needs to follow it", async () => {
    await renderWatch();

    const first: ListRequest = hostRequests[0]!;
    const start: unknown = first.query["collectorRegisteredAt"];
    expect(start).toBeInstanceOf(GreaterThanOrEqual);
    // A browser clock a little ahead of the server's still counts the host.
    expect(((start as GreaterThanOrEqual<Date>).value as Date).getTime()).toBe(
      OPENED_AT.getTime() - HOST_CONNECTION_CLOCK_MARGIN_MS,
    );
    expect(first.query["_id"]).toBeUndefined();
    expect(first.sort).toEqual({
      collectorRegisteredAt: SortOrder.Descending,
    });
    expect(first.limit).toBe(1);
    // Its identifier too: the Host monitor form picks the new host by it.
    for (const column of [
      "_id",
      "name",
      "hostIdentifier",
      "osType",
      "collectorRegisteredAt",
      "lastSeenAt",
      "collectorInstanceUid",
      "collectorLastContactAt",
      "collectorConfigStatus",
      "collectorConfigError",
      "isCollectorHealthy",
      "collectorHealthError",
    ]) {
      expect({ column, selected: first.select[column] }).toEqual({
        column,
        selected: true,
      });
    }
  });

  test("a host that was already running is not the one being added", async () => {
    register({
      collectorRegisteredAt: new Date(
        OPENED_AT.getTime() - HOST_CONNECTION_CLOCK_MARGIN_MS - 60 * 1000,
      ),
      lastSeenAt: new Date(OPENED_AT.getTime() - 30 * 1000),
    });
    await renderWatch();
    await nextLook();

    expect(screen.getByTestId("host-connection-waiting")).toBeInTheDocument();
    expect(onHostConnected).not.toHaveBeenCalled();
  });

  test("a look that fails waits for the next one", async () => {
    failingLooks = 1;
    await renderWatch();

    expect(screen.getByTestId("host-connection-waiting")).toBeInTheDocument();

    register();
    await nextLook();

    expect(screen.getByTestId("host-connection-connected")).toBeInTheDocument();
  });

  test("on a host's own page, it waits for that host's new collector", async () => {
    await renderWatch({ hostId: new ObjectID(HOST_ID) });

    expect(screen.getByTestId("host-connection-waiting")).toHaveTextContent(
      HOST_HAND_OVER_WAITING_TEXT,
    );
    expect(hostRequests[0]!.query["_id"]?.toString()).toBe(HOST_ID);
  });
});

describe("connected, then sending data", () => {
  test("registered: connected and waiting for its first data, with the way to it; the page is told once", async () => {
    await renderWatch();
    register();
    await nextLook();

    const connected: HTMLElement = screen.getByTestId(
      "host-connection-connected",
    );
    expect(readable(connected.textContent)).toContain(
      "web-09 is connected. Waiting for its first data.",
    );
    expect(screen.getByTestId("connected-host-name")).toHaveTextContent(
      "web-09",
    );
    expect(screen.getByRole("link", { name: "View host" })).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/host/${HOST_ID}`,
    );
    expect(connected).toHaveAttribute("role", "status");

    await nextLook();
    await nextLook();

    expect(onHostConnected).toHaveBeenCalledTimes(1);
    const told: Host = onHostConnected.mock.calls[0]![0];
    expect(told._id?.toString()).toBe(HOST_ID);
    expect(told.hostIdentifier).toBe("web-09");
    expect(told.name).toBe("web-09");
    expect(onHostReporting).not.toHaveBeenCalled();

    // From then on it follows that host.
    const last: ListRequest = hostRequests[hostRequests.length - 1]!;
    expect(last.query["_id"]?.toString()).toBe(HOST_ID);
    expect(last.query["collectorRegisteredAt"]).toBeUndefined();
  });

  test("its first data: green, the page is told once, and the step stops looking", async () => {
    await renderWatch();
    const record: ServerHost = register();
    await nextLook();

    await advance(40 * 1000);
    sendData(record);
    await nextLook();

    const reporting: HTMLElement = screen.getByTestId(
      "host-connection-reporting",
    );
    expect(readable(reporting.textContent)).toContain(
      "web-09 is connected and sending data.",
    );
    expect(screen.getByRole("link", { name: "View host" })).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/host/${HOST_ID}`,
    );
    expect(screen.queryByTestId("host-connection-connected")).toBeNull();
    expect(onHostConnected).toHaveBeenCalledTimes(1);
    expect(onHostReporting).toHaveBeenCalledTimes(1);
    expect(onHostReporting.mock.calls[0]![0].hostIdentifier).toBe("web-09");

    const looks: number = hostRequests.length;
    await advance(10 * 60 * 1000);
    expect(hostRequests.length).toBe(looks);
    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
    expect(screen.queryByTestId("host-connection-help")).toBeNull();
  });

  test("a host whose data was in when it registered and connected in one look is green at once", async () => {
    await renderWatch();
    const record: ServerHost = register();
    sendData(record);
    await nextLook();

    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
    expect(onHostConnected).toHaveBeenCalledTimes(1);
    expect(onHostReporting).toHaveBeenCalledTimes(1);
  });

  test("handed over on its own page: the data its old collector sent does not count", async () => {
    // Reporting through a collector installed by hand, a minute ago.
    hosts = [
      {
        _id: HOST_ID,
        name: "legacy-01",
        hostIdentifier: "legacy-01",
        osType: "linux",
        lastSeenAt: new Date(OPENED_AT.getTime() - 60 * 1000),
      },
    ];
    await renderWatch({ hostId: new ObjectID(HOST_ID) });
    await nextLook();
    expect(screen.getByTestId("host-connection-waiting")).toBeInTheDocument();

    // The command ran: OneUptime's collector registered.
    await advance(60 * 1000);
    register({
      name: "legacy-01",
      hostIdentifier: "legacy-01",
      lastSeenAt: new Date(OPENED_AT.getTime() - 60 * 1000),
    });
    await nextLook();

    expect(
      readable(screen.getByTestId("host-connection-connected").textContent),
    ).toContain("legacy-01 is connected. Waiting for its first data.");
    expect(onHostReporting).not.toHaveBeenCalled();

    // Its new collector's first data.
    sendData(hosts[0]!);
    await nextLook();

    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
    expect(onHostReporting).toHaveBeenCalledTimes(1);
  });
});

describe("when its collector says why it may never report", () => {
  test("the config OneUptime sent did not start: red, the reason in one line, and the way to its Collector page", async () => {
    await renderWatch();
    const record: ServerHost = register();
    await nextLook();

    record.collectorConfigStatus = HostCollectorConfigStatus.Failed;
    record.collectorConfigError =
      'collector exited\nError: cannot start pipelines: failed to start "journald" receiver: permission denied\n';
    await nextLook();

    const problem: HTMLElement = screen.getByTestId("host-connection-problem");
    expect(problem).toHaveAttribute(
      "data-stage",
      HostConnectionStage.ConfigFailed,
    );
    expect(problem).toHaveAttribute("data-tone", "danger");
    expect(problem).toHaveAttribute("role", "status");
    expect(readable(problem.textContent)).toContain(
      "web-09 is connected, but the config OneUptime sent did not start.",
    );
    expect(screen.getByTestId("host-connection-error")).toHaveTextContent(
      'cannot start pipelines: failed to start "journald" receiver: permission denied',
    );
    expect(
      screen.getByRole("link", { name: "Open the Collector page" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID.toString()}/host/${HOST_ID}/documentation`,
    );
    expect(screen.queryByTestId("host-connection-help")).toBeNull();

    // Long after: still the reason, never the generic help.
    await advance(HOST_FIRST_DATA_HELP_AFTER_MS + 60 * 1000);
    expect(screen.getByTestId("host-connection-problem")).toBeInTheDocument();
    expect(screen.queryByTestId("host-connection-help")).toBeNull();
    expect(onHostReporting).not.toHaveBeenCalled();

    // Try again on the Collector page worked: the step keeps following it.
    record.collectorConfigStatus = HostCollectorConfigStatus.Applied;
    record.collectorConfigError = undefined;
    sendData(record);
    await nextLook();

    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
    expect(onHostReporting).toHaveBeenCalledTimes(1);
  });

  test("the collector reports an error: amber, and what it reports", async () => {
    await renderWatch();
    const record: ServerHost = register();
    record.collectorConfigStatus = HostCollectorConfigStatus.Applied;
    record.isCollectorHealthy = false;
    record.collectorHealthError =
      'Post "https://oneuptime.example.com/otlp/v1/metrics": dial tcp: i/o timeout';
    await nextLook();

    const problem: HTMLElement = screen.getByTestId("host-connection-problem");
    expect(problem).toHaveAttribute(
      "data-stage",
      HostConnectionStage.CollectorError,
    );
    expect(problem).toHaveAttribute("data-tone", "warning");
    expect(readable(problem.textContent)).toContain(
      "web-09 is connected, but its collector reports an error.",
    );
    expect(screen.getByTestId("host-connection-error")).toHaveTextContent(
      'Post "https://oneuptime.example.com/otlp/v1/metrics": dial tcp: i/o timeout',
    );
  });

  test("its data arriving while the collector reports an error still tells the page", async () => {
    await renderWatch();
    const record: ServerHost = register();
    sendData(record);
    record.isCollectorHealthy = false;
    record.collectorHealthError = "a receiver could not read /var/log/syslog";
    await nextLook();

    expect(screen.getByTestId("host-connection-problem")).toBeInTheDocument();
    expect(onHostReporting).toHaveBeenCalledTimes(1);
  });
});

describe("what to check, when a stage should have moved on", () => {
  test.each([
    [undefined, "sudo journalctl -u oneuptime-collector -n 50"],
    [HostCollectorOsType.Linux, "sudo journalctl -u oneuptime-collector -n 50"],
    [
      HostCollectorOsType.Windows,
      "Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message",
    ],
    [
      HostCollectorOsType.MacOS,
      "sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log",
    ],
  ])(
    "no host after five minutes (%s): the command's last lines, and the collector's log for the system the guide was told",
    async (osType: HostCollectorOsType | undefined, command: string) => {
      await renderWatch({ osType: osType });

      await advance(
        HOST_CONNECTION_HELP_AFTER_MS - HOST_CONNECTION_POLL_INTERVAL_MS,
      );
      expect(screen.queryByTestId("host-connection-help")).toBeNull();

      await nextLook();
      const help: HTMLElement = screen.getByTestId("host-connection-help");
      expect(help).toHaveTextContent(HOST_CONNECTION_HELP_TEXT);
      expect(
        screen.getByTestId("host-connection-log-command"),
      ).toHaveTextContent(command);
      // Inside the waiting box: the step still waits, and says so.
      expect(screen.getByTestId("host-connection-waiting")).toContainElement(
        help,
      );
    },
  );

  test("connected, no data three minutes later: the address to let through, and the log command for the host's own system", async () => {
    // The guide was told Linux; the host says it runs Windows.
    await renderWatch({ osType: HostCollectorOsType.Linux });
    await advance(60 * 1000);
    register({ osType: "windows" });
    await nextLook();

    await advance(
      HOST_FIRST_DATA_HELP_AFTER_MS - 2 * HOST_CONNECTION_POLL_INTERVAL_MS,
    );
    expect(screen.queryByTestId("host-connection-help")).toBeNull();

    await advance(2 * HOST_CONNECTION_POLL_INTERVAL_MS);
    const help: HTMLElement = screen.getByTestId("host-connection-help");
    const address: string = `${getConfiguredOneUptimeUrl().replace(/\/+$/, "")}/otlp`;
    expect(
      screen.getByTestId("host-connection-otlp-address"),
    ).toHaveTextContent(address);
    expect(readable(help.textContent)).toContain(
      worded("en", HOST_FIRST_DATA_HELP_TEXT, { address: address }),
    );
    expect(screen.getByTestId("host-connection-log-command")).toHaveTextContent(
      "Get-WinEvent -FilterHashtable",
    );
    expect(screen.getByTestId("host-connection-connected")).toContainElement(
      help,
    );

    // The data arrives: the help gives way to the green line.
    sendData(hosts[0]!);
    await nextLook();
    expect(screen.queryByTestId("host-connection-help")).toBeNull();
    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
  });

  test("the three minutes count from when the step saw the host connect, not from when the guide opened", async () => {
    await renderWatch();
    // Four minutes in: no host yet, no help yet either.
    await advance(4 * 60 * 1000);
    expect(screen.queryByTestId("host-connection-help")).toBeNull();

    register();
    await nextLook();
    await advance(60 * 1000);

    expect(screen.getByTestId("host-connection-connected")).toBeInTheDocument();
    expect(screen.queryByTestId("host-connection-help")).toBeNull();
  });
});

/*
 * #12692: the step checks every five seconds only while its tab is shown -
 * none while it is hidden, one on coming back - and never starts a check
 * on top of one still running.
 */
describe("its checks, while the tab is hidden", () => {
  test("hidden for an hour it checks nothing; shown again, once at once, and again five seconds later", async () => {
    await renderWatch();
    const looks: number = hostRequests.length;

    await setTabVisibility("hidden");
    await advance(60 * 60 * 1000);
    expect(hostRequests.length).toBe(looks);

    // The command ran while nobody looked: the first check back sees it.
    register();
    await setTabVisibility("visible");
    expect(hostRequests.length).toBe(looks + 1);
    expect(screen.getByTestId("host-connection-connected")).toBeInTheDocument();

    await advance(HOST_CONNECTION_POLL_INTERVAL_MS - 1);
    expect(hostRequests.length).toBe(looks + 1);
    await advance(1);
    expect(hostRequests.length).toBe(looks + 2);
  });

  test("a check that outlasts five seconds is left to land: no check starts on top of it", async () => {
    await renderWatch();

    // From now on a check waits until the test lets the server answer.
    let checks: number = 0;
    const answers: Array<() => void> = [];
    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation(((): Promise<unknown> => {
        checks++;

        return new Promise((resolve: (value: unknown) => void) => {
          answers.push(() => {
            resolve({ data: [], count: 0, skip: 0, limit: 1 });
          });
        });
      }) as never);

    await nextLook();
    expect(checks).toBe(1);

    // Half a minute goes by while it runs: not a check among them.
    await advance(6 * HOST_CONNECTION_POLL_INTERVAL_MS);
    expect(checks).toBe(1);

    await act(async () => {
      for (const answer of answers.splice(0)) {
        answer();
      }
    });
    await flush();

    // The next check comes on the next tick, not the six it skipped.
    await nextLook();
    expect(checks).toBe(2);
  });
});

describe("in every language", () => {
  test("ships for every Dashboard language", () => {
    expect(LANGUAGES).toHaveLength(18);
  });

  test.each(
    LANGUAGES.filter((language: string): boolean => {
      return language !== "en";
    }),
  )("%s: no sentence of the step is left in English", (language: string) => {
    const english: Record<string, string> = readLocale("en");
    const locale: Record<string, string> = readLocale(language);

    for (const key of [
      ...Object.values(HOST_CONNECTION_STAGE_SENTENCES),
      HOST_CONNECTION_HELP_TEXT,
      HOST_FIRST_DATA_HELP_TEXT,
      HOST_CONNECTION_WAITING_TEXT,
      "View host",
      "Open the Collector page",
    ]) {
      expect({ key, translated: locale[key] !== english[key] }).toEqual({
        key,
        translated: true,
      });
    }
  });

  test.each(LANGUAGES)(
    "%s: each stage says it in the reader's words, with the host's name where the language puts it",
    async (language: string) => {
      await renderWatch({}, language);

      await advance(
        HOST_CONNECTION_HELP_AFTER_MS - HOST_CONNECTION_POLL_INTERVAL_MS,
      );
      await nextLook();
      expect(
        readable(screen.getByTestId("host-connection-help").textContent),
      ).toContain(worded(language, HOST_CONNECTION_HELP_TEXT));

      const record: ServerHost = register();
      await nextLook();
      expect(
        readable(screen.getByTestId("host-connection-connected").textContent),
      ).toContain(
        worded(language, HOST_CONNECTION_STAGE_SENTENCES.connected, {
          host: "web-09",
        }),
      );
      expect(
        screen.getByRole("link", { name: worded(language, "View host") }),
      ).toBeInTheDocument();

      await advance(HOST_FIRST_DATA_HELP_AFTER_MS);
      const address: string = `${getConfiguredOneUptimeUrl().replace(/\/+$/, "")}/otlp`;
      expect(
        readable(screen.getByTestId("host-connection-help").textContent),
      ).toContain(
        worded(language, HOST_FIRST_DATA_HELP_TEXT, { address: address }),
      );

      record.collectorConfigStatus = HostCollectorConfigStatus.Applied;
      record.isCollectorHealthy = false;
      record.collectorHealthError = "exporter failed";
      await nextLook();
      expect(
        readable(screen.getByTestId("host-connection-problem").textContent),
      ).toContain(
        worded(language, HOST_CONNECTION_STAGE_SENTENCES["collector-error"], {
          host: "web-09",
        }),
      );

      record.collectorConfigStatus = HostCollectorConfigStatus.Failed;
      record.collectorConfigError = "Error: the config did not load";
      await nextLook();
      expect(
        readable(screen.getByTestId("host-connection-problem").textContent),
      ).toContain(
        worded(language, HOST_CONNECTION_STAGE_SENTENCES["config-failed"], {
          host: "web-09",
        }),
      );
      expect(
        screen.getByRole("link", {
          name: worded(language, "Open the Collector page"),
        }),
      ).toBeInTheDocument();

      record.collectorConfigStatus = HostCollectorConfigStatus.Applied;
      record.collectorConfigError = undefined;
      sendData(record);
      await nextLook();
      expect(
        readable(screen.getByTestId("host-connection-reporting").textContent),
      ).toContain(
        worded(language, HOST_CONNECTION_STAGE_SENTENCES.reporting, {
          host: "web-09",
        }),
      );
    },
  );
});

describe("in the Add Host guide", () => {
  test("the last step is told the system picked above, and hands on both moments", async () => {
    await act(async () => {
      render(
        <MemoryRouter>
          <AddHostGuide
            onHostConnected={onHostConnected}
            onHostReporting={onHostReporting}
          />
        </MemoryRouter>,
      );
    });
    await flush();

    fireEvent.click(screen.getByRole("radio", { name: /macOS/ }));
    await advance(HOST_CONNECTION_HELP_AFTER_MS);

    expect(screen.getByTestId("host-connection-log-command")).toHaveTextContent(
      "sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log",
    );

    const record: ServerHost = register({ osType: "darwin" });
    await nextLook();
    expect(onHostConnected).toHaveBeenCalledTimes(1);

    sendData(record);
    await nextLook();
    expect(onHostReporting).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
  });

  test("picking Android watches newly created Android devices over OTLP instead of collectorRegisteredAt", async () => {
    await act(async () => {
      render(
        <MemoryRouter>
          <AddHostGuide
            onHostConnected={onHostConnected}
            onHostReporting={onHostReporting}
          />
        </MemoryRouter>,
      );
    });
    await flush();

    fireEvent.click(screen.getByRole("radio", { name: /Android/ }));
    await flush();

    // After waiting long enough, Android help names the OTLP address and shows no shell log command.
    await advance(HOST_CONNECTION_HELP_AFTER_MS);
    const address: string = `${getConfiguredOneUptimeUrl().replace(/\/+$/, "")}/otlp`;
    expect(
      readable(screen.getByTestId("host-connection-help").textContent),
    ).toContain(
      worded("en", HOST_ANDROID_CONNECTION_HELP_TEXT, { address: address }),
    );
    expect(screen.queryByTestId("host-connection-log-command")).toBeNull();

    // An Android device reporting for the first time has osType=android, createdAt and lastSeenAt (no OpAMP collector).
    hosts.push({
      _id: "30000000-0000-4000-8000-000000000209",
      name: "ESP-ID-KIOSK1",
      hostIdentifier: "esp-id-kiosk1",
      osType: "android",
      createdAt: new Date(),
      lastSeenAt: new Date(),
    });
    await nextLook();

    expect(onHostConnected).toHaveBeenCalledTimes(1);
    expect(onHostReporting).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("host-connection-reporting")).toBeInTheDocument();
    expect(screen.getByTestId("connected-host-name")).toHaveTextContent(
      "ESP-ID-KIOSK1",
    );
  });
});
