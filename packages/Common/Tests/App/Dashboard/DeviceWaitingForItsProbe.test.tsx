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
} from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";

/*
 * A DEVICE WAITING ITS TURN ON A PROBE THAT IS BEHIND, ON ITS PAGES (#12619).
 *
 * Since #12606 a device whose probe is connected and behind on its network
 * device polls may go as much longer without a poll as the probe is behind
 * (plus five minutes) before its monitors say it is unreachable: it waits in
 * the probe's queue, and its monitors keep the status of their last poll
 * (NetworkDeviceStalePoll, StalePollState.WaitingForProbe). The device list,
 * the device's Overview and a site's Devices tab drew such a device Stale -
 * right, nothing had polled it lately - with a tooltip that sent its owner to
 * check that the probe was online and keeping up, while the page could say
 * which probe it waits for, how far behind that probe is, and that its
 * monitors wait with it. The Stale pill says that now, decided by the stale
 * check's own rule, in every language the Dashboard speaks; any other Stale
 * device keeps the tooltip it had.
 *
 * Tooltips are tippy, portalled to document.body on mouseenter; the notes in
 * DisabledButtonTooltip.test.tsx on asserting them under jsdom apply here.
 */

let deviceRow: NetworkDevice | null = null;
let getItemRequests: Array<{
  select?: Record<string, unknown> | undefined;
}> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (request: {
        select?: Record<string, unknown> | undefined;
      }): Promise<unknown> => {
        getItemRequests.push(request);
        return Promise.resolve(deviceRow);
      },
      updateById: (): Promise<unknown> => {
        return Promise.resolve({});
      },
    },
  };
});

import DeviceStatusHero from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceStatusHero";
import {
  DEVICE_PROBE_WAIT_SELECT,
  DEVICE_STATUS_SELECT,
  DeviceProbeWait,
  DeviceProbeWaitRow,
  STALE_WAITING_FOR_PROBE_TOOLTIP,
  getDeviceProbeWait,
  getStaleQualifierTooltip,
  getStaleTooltip,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceStatusUtil";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import NetworkDeviceStalePoll, {
  PROBE_BACKLOG_ALLOWANCE_IN_MINUTES,
  StalePollState,
} from "../../../Server/Utils/Monitor/NetworkDeviceStalePoll";
import { JSONObject } from "../../../Types/JSON";
import {
  NARROW_NO_BREAK_SPACE,
  NO_BREAK_SPACE,
} from "../../../Types/NoBreakSpaces";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { ProbeBehindByUnit } from "../../../Types/Probe/ProbeBehind";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { getJestSpyOn } from "../../Spy";

/*
 * Below the imports on purpose: the jest.mock factory above is hoisted, and
 * constructing an ObjectID before the imports runs before the class exists.
 */
const DEVICE_ID: ObjectID = new ObjectID(
  "52222222-2222-4222-8222-222222222222",
);
const PROBE_ID: ObjectID = new ObjectID("54444444-4444-4444-8444-444444444444");
const PROBE_NAME: string = "Rack 3 probe";

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// A fixed clock for the rule's own cases; the hero reads the real one.
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

// A five-minute interval: a device is Stale after 15 minutes without a poll.
const INTERVAL_IN_MINUTES: number = 5;
const STALE_WINDOW_IN_MINUTES: number = 15;

/*
 * A probe that is connected and has been behind on its network device polls
 * for ten minutes, its longest-waiting device `behindBy` past its poll time
 * at its latest reading, a minute before `now`.
 */
function probeBehindBy(
  behindBy: number,
  now: Date,
  connectionStatus: ProbeConnectionStatus = ProbeConnectionStatus.Connected,
): Probe {
  const probe: Probe = new Probe();
  probe.name = PROBE_NAME;
  probe.connectionStatus = connectionStatus;
  probe.devicePollsLastLateAt = new Date(now.getTime() - MINUTE);
  probe.devicePollsLateSince = new Date(
    probe.devicePollsLastLateAt.getTime() - 10 * MINUTE,
  );
  probe.devicePollsLastLateDueAt = new Date(
    probe.devicePollsLastLateAt.getTime() - behindBy,
  );
  return probe;
}

// A connected probe that keeps up with its devices.
function probeOnTime(): Probe {
  const probe: Probe = new Probe();
  probe.name = PROBE_NAME;
  probe.connectionStatus = ProbeConnectionStatus.Connected;
  return probe;
}

/*
 * A probe-polled device on PROBE_ID, polling on, with an address, last polled
 * and last seen `polledAgo` before `now`, its probe as given.
 */
function deviceOnProbe(
  polledAgo: number,
  now: Date,
  probe: Probe | undefined,
): NetworkDevice {
  const row: NetworkDevice = new NetworkDevice();
  row.id = DEVICE_ID;
  row.name = "Lobby AP";
  row.hostname = "10.0.12.41";
  row.monitoringMethod = NetworkDeviceMonitoringMethod.Probe;
  row.probeId = PROBE_ID;
  row.isPollingEnabled = true;
  row.pollingIntervalInMinutes = INTERVAL_IN_MINUTES;
  row.isReachable = true;
  row.lastPolledAt = new Date(now.getTime() - polledAgo);
  row.lastSeenAt = row.lastPolledAt;

  if (probe) {
    row.probe = probe;
  }

  return row;
}

// The words of a sentence as a reader sees them: no isolates, plain spaces.
function asRead(text: string): string {
  return withoutIsolateMarks(text)
    .split(NO_BREAK_SPACE)
    .join(" ")
    .split(NARROW_NO_BREAK_SPACE)
    .join(" ");
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of ["en", ...DASHBOARD_LANGUAGES]) {
    resources[language] = { translation: readDashboardLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  await act(async () => {
    await i18next.changeLanguage("en");
  });
});

describe("which devices wait their turn, by the stale check's own rule", () => {
  test("a Stale device whose probe is 30 minutes behind waits for it, by name", () => {
    const row: NetworkDevice = deviceOnProbe(
      20 * MINUTE,
      NOW,
      probeBehindBy(30 * MINUTE, NOW),
    );

    expect(getDeviceProbeWait(row, NOW)).toEqual({
      probeName: PROBE_NAME,
      behindBy: { unit: "minute", count: 30 },
    });
  });

  test("it agrees with the stale check about every device it is handed", () => {
    /*
     * The rule the monitors run, and the page's answer, for devices from
     * just inside their own window to well past their probe's backlog.
     */
    const probe: Probe = probeBehindBy(30 * MINUTE, NOW);
    const waitedUpTo: number =
      STALE_WINDOW_IN_MINUTES + 30 + PROBE_BACKLOG_ALLOWANCE_IN_MINUTES;
    let waiting: number = 0;

    for (let minutes: number = 0; minutes <= waitedUpTo + 10; minutes++) {
      const row: NetworkDevice = deviceOnProbe(minutes * MINUTE, NOW, probe);
      const state: StalePollState = NetworkDeviceStalePoll.getStalePoll({
        device: {
          lastPolledAt: row.lastPolledAt,
          pollingIntervalInMinutes: row.pollingIntervalInMinutes,
          isPollingEnabled: row.isPollingEnabled,
          probeId: row.probeId,
          hostname: row.hostname,
          monitoringMethod: row.monitoringMethod,
        },
        probe: probe,
        now: NOW,
      }).state;
      const wait: DeviceProbeWait | null = getDeviceProbeWait(row, NOW);

      expect({ minutes, waits: wait !== null }).toEqual({
        minutes,
        waits: state === StalePollState.WaitingForProbe,
      });

      if (wait) {
        waiting++;
      }
    }

    // From its own window to its window plus the backlog, and no further.
    expect(waiting).toBe(waitedUpTo - STALE_WINDOW_IN_MINUTES);
  });

  test.each([
    ["minute", 90 * 1000, 17 * MINUTE, 1],
    ["minute", 45 * MINUTE, 40 * MINUTE, 45],
    ["hour", 70 * MINUTE, 40 * MINUTE, 1],
    ["hour", 3 * HOUR, 2 * HOUR, 3],
    ["day", 51 * HOUR, DAY, 2],
  ])(
    "a probe behind by its %s: %d ms behind, a device unpolled for %d ms, says %d",
    (unit: string, behindBy: number, polledAgo: number, count: number) => {
      const row: NetworkDevice = deviceOnProbe(
        polledAgo,
        NOW,
        probeBehindBy(behindBy, NOW),
      );

      expect(getDeviceProbeWait(row, NOW)).toEqual({
        probeName: PROBE_NAME,
        behindBy: { unit: unit as ProbeBehindByUnit, count: count },
      });
    },
  );

  test("a device unpolled for longer than its probe's backlog explains does not wait: its monitors say it is unreachable", () => {
    const row: NetworkDevice = deviceOnProbe(
      2 * HOUR,
      NOW,
      probeBehindBy(30 * MINUTE, NOW),
    );

    expect(getDeviceProbeWait(row, NOW)).toBeNull();
  });

  test("nothing waits on a probe that keeps up, or that is disconnected", () => {
    expect(
      getDeviceProbeWait(deviceOnProbe(20 * MINUTE, NOW, probeOnTime()), NOW),
    ).toBeNull();
    expect(
      getDeviceProbeWait(
        deviceOnProbe(
          20 * MINUTE,
          NOW,
          probeBehindBy(30 * MINUTE, NOW, ProbeConnectionStatus.Disconnected),
        ),
        NOW,
      ),
    ).toBeNull();
  });

  test("nor does a device its probe cannot poll, one polled in time, or one nothing polls by design", () => {
    const behind: Probe = probeBehindBy(30 * MINUTE, NOW);

    const noAddress: NetworkDevice = deviceOnProbe(20 * MINUTE, NOW, behind);
    noAddress.hostname = "  ";

    const pollingOff: NetworkDevice = deviceOnProbe(20 * MINUTE, NOW, behind);
    pollingOff.isPollingEnabled = false;

    const monitorBacked: NetworkDevice = deviceOnProbe(
      20 * MINUTE,
      NOW,
      behind,
    );
    monitorBacked.monitoringMethod = NetworkDeviceMonitoringMethod.Monitor;

    const polledInTime: NetworkDevice = deviceOnProbe(5 * MINUTE, NOW, behind);

    for (const row of [noAddress, pollingOff, monitorBacked, polledInTime]) {
      expect(getDeviceProbeWait(row, NOW)).toBeNull();
    }
  });

  test("a page that did not read the probe's name cannot say which probe, so it says what it always said", () => {
    const behind: Probe = probeBehindBy(30 * MINUTE, NOW);
    const unnamed: NetworkDevice = deviceOnProbe(20 * MINUTE, NOW, behind);
    unnamed.probe!.name = " ";

    expect(getDeviceProbeWait(unnamed, NOW)).toBeNull();
    expect(
      getDeviceProbeWait(deviceOnProbe(20 * MINUTE, NOW, undefined), NOW),
    ).toBeNull();
    expect(
      getStaleQualifierTooltip(unnamed, STALE_WINDOW_IN_MINUTES, NOW),
    ).toBe(getStaleTooltip(STALE_WINDOW_IN_MINUTES));
  });

  test("a row as a list hands it - JSON, its times as ISO strings, its ids as text - waits as its model does", () => {
    const probe: Probe = probeBehindBy(30 * MINUTE, NOW);
    const row: DeviceProbeWaitRow = {
      monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
      probeId: PROBE_ID.toString(),
      isPollingEnabled: true,
      pollingIntervalInMinutes: INTERVAL_IN_MINUTES,
      hostname: "10.0.12.41",
      isReachable: true,
      lastPolledAt: new Date(NOW.getTime() - 20 * MINUTE).toISOString(),
      lastSeenAt: new Date(NOW.getTime() - 20 * MINUTE).toISOString(),
      probe: {
        name: PROBE_NAME,
        connectionStatus: "connected",
        devicePollsLateSince: probe.devicePollsLateSince!.toISOString(),
        devicePollsLastLateAt: probe.devicePollsLastLateAt!.toISOString(),
        devicePollsLastLateDueAt: probe.devicePollsLastLateDueAt!.toISOString(),
      },
    };

    expect(getDeviceProbeWait(row, NOW)).toEqual({
      probeName: PROBE_NAME,
      behindBy: { unit: "minute", count: 30 },
    });
  });
});

describe("what the pages read is what the rule needs", () => {
  // The leaves of a select, as dotted paths: "hostname", "probe.name".
  function leavesOf(select: JSONObject, prefix: string = ""): Array<string> {
    const leaves: Array<string> = [];

    for (const [key, value] of Object.entries(select)) {
      if (value && typeof value === "object") {
        leaves.push(...leavesOf(value as JSONObject, `${prefix}${key}.`));
      } else if (value === true) {
        leaves.push(`${prefix}${key}`);
      }
    }

    return leaves;
  }

  // What a read with this select hands back of `row`, and nothing else.
  function selected(row: JSONObject, select: JSONObject): JSONObject {
    const read: JSONObject = {};

    for (const [key, value] of Object.entries(select)) {
      const column: unknown = row[key];

      if (column === undefined) {
        continue;
      }

      if (value && typeof value === "object") {
        read[key] = selected(column as JSONObject, value as JSONObject);
      } else if (value === true) {
        read[key] = column as JSONObject;
      }
    }

    return read;
  }

  // `row` without the column at `leaf`, as a read that did not select it.
  function without(row: JSONObject, leaf: string): JSONObject {
    const dot: number = leaf.indexOf(".");

    if (dot < 0) {
      const rest: JSONObject = { ...row };
      delete rest[leaf];
      return rest;
    }

    const relation: string = leaf.substring(0, dot);

    return {
      ...row,
      [relation]: without(row[relation] as JSONObject, leaf.substring(dot + 1)),
    };
  }

  // Every column of a waiting device a read could hand back, and more.
  function waitingDeviceAsJson(): JSONObject {
    const probe: Probe = probeBehindBy(30 * MINUTE, NOW);

    return {
      _id: DEVICE_ID.toString(),
      name: "Lobby AP",
      description: "The access point in the lobby",
      hostname: "10.0.12.41",
      vendor: "Ubiquiti",
      monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
      probeId: PROBE_ID.toString(),
      isPollingEnabled: true,
      pollingIntervalInMinutes: INTERVAL_IN_MINUTES,
      isReachable: true,
      isSnmpReachable: true,
      lastPolledAt: new Date(NOW.getTime() - 20 * MINUTE).toISOString(),
      lastSeenAt: new Date(NOW.getTime() - 20 * MINUTE).toISOString(),
      lastSnmpSeenAt: new Date(NOW.getTime() - 20 * MINUTE).toISOString(),
      probe: {
        _id: PROBE_ID.toString(),
        name: PROBE_NAME,
        description: "In rack 3",
        connectionStatus: ProbeConnectionStatus.Connected,
        lastAlive: new Date(NOW.getTime() - MINUTE).toISOString(),
        devicePollsLateSince: probe.devicePollsLateSince!.toISOString(),
        devicePollsLastLateAt: probe.devicePollsLastLateAt!.toISOString(),
        devicePollsLastLateDueAt: probe.devicePollsLastLateDueAt!.toISOString(),
      },
    };
  }

  const SELECT: JSONObject = {
    ...(DEVICE_STATUS_SELECT as unknown as JSONObject),
    ...(DEVICE_PROBE_WAIT_SELECT as unknown as JSONObject),
  };

  test("a device read with the shared selects is found waiting", () => {
    const read: JSONObject = selected(waitingDeviceAsJson(), SELECT);

    expect(read["description"]).toBeUndefined();
    expect((read["probe"] as JSONObject)["lastAlive"]).toBeUndefined();
    expect(getDeviceProbeWait(read as DeviceProbeWaitRow, NOW)).toEqual({
      probeName: PROBE_NAME,
      behindBy: { unit: "minute", count: 30 },
    });
  });

  test.each(
    leavesOf(DEVICE_PROBE_WAIT_SELECT as unknown as JSONObject).map(
      (leaf: string): [string] => {
        return [leaf];
      },
    ),
  )(
    "without %s it cannot tell: the select reads nothing it does not need",
    (leaf: string) => {
      const read: JSONObject = without(
        selected(waitingDeviceAsJson(), SELECT),
        leaf,
      );

      expect(getDeviceProbeWait(read as DeviceProbeWaitRow, NOW)).toBeNull();
    },
  );

  test("the select reads the device's address and the five things the rule reads of its probe", () => {
    expect(
      leavesOf(DEVICE_PROBE_WAIT_SELECT as unknown as JSONObject).sort(),
    ).toEqual(
      [
        "hostname",
        "probe.connectionStatus",
        "probe.devicePollsLastLateAt",
        "probe.devicePollsLastLateDueAt",
        "probe.devicePollsLateSince",
        "probe.name",
      ].sort(),
    );
  });

  test("whoever may read a network device may read what the select reads of it and of its probe", () => {
    const device: NetworkDevice = new NetworkDevice();
    const probe: Probe = new Probe();

    for (const column of ["hostname", "probe"]) {
      expect({
        column,
        read: device
          .getColumnAccessControlFor(column)
          ?.read?.includes(Permission.ReadNetworkDevice),
      }).toEqual({ column, read: true });
    }

    for (const column of Object.keys(DEVICE_PROBE_WAIT_SELECT.probe)) {
      expect({
        column,
        read: probe
          .getColumnAccessControlFor(column)
          ?.read?.includes(Permission.ReadNetworkDevice),
      }).toEqual({ column, read: true });
    }
  });
});

describe("the Stale pill's tooltip", () => {
  test("for a device waiting its turn: which probe, how far behind, and that its monitors wait with it", () => {
    const tooltip: string = getStaleQualifierTooltip(
      deviceOnProbe(20 * MINUTE, NOW, probeBehindBy(30 * MINUTE, NOW)),
      STALE_WINDOW_IN_MINUTES,
      NOW,
    );

    expect(asRead(tooltip)).toBe(
      "Its probe, Rack 3 probe, is 30 minutes behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
    );
    // The figure is held to its word.
    expect(withoutIsolateMarks(tooltip)).toContain(
      `30${NO_BREAK_SPACE}minutes`,
    );
  });

  test.each([
    [90 * 1000, 17 * MINUTE, "1 minute behind"],
    [70 * MINUTE, 40 * MINUTE, "1 hour behind"],
    [3 * HOUR, 2 * HOUR, "3 hours behind"],
    [25 * HOUR, 20 * HOUR, "25 hours behind"],
    [51 * HOUR, DAY, "2 days behind"],
  ])(
    "a probe %d ms behind, a device unpolled for %d ms: %s",
    (behindBy: number, polledAgo: number, says: string) => {
      const tooltip: string = getStaleQualifierTooltip(
        deviceOnProbe(polledAgo, NOW, probeBehindBy(behindBy, NOW)),
        STALE_WINDOW_IN_MINUTES,
        NOW,
      );

      expect(asRead(tooltip)).toContain(`Its probe, Rack 3 probe, is ${says}`);
    },
  );

  test("for any other Stale device: that nothing polled it lately, as before", () => {
    const pastTheBacklog: NetworkDevice = deviceOnProbe(
      2 * HOUR,
      NOW,
      probeBehindBy(30 * MINUTE, NOW),
    );
    const onAProbeThatKeepsUp: NetworkDevice = deviceOnProbe(
      20 * MINUTE,
      NOW,
      probeOnTime(),
    );

    for (const row of [pastTheBacklog, onAProbeThatKeepsUp]) {
      expect(getStaleQualifierTooltip(row, STALE_WINDOW_IN_MINUTES, NOW)).toBe(
        getStaleTooltip(STALE_WINDOW_IN_MINUTES),
      );
    }
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "%s: words it for each unit and count, its probe's name as written",
    async (language: string) => {
      await act(async () => {
        await i18next.changeLanguage(language);
      });

      const cases: Array<{
        unit: ProbeBehindByUnit;
        behindBy: number;
        polledAgo: number;
        count: number;
      }> = [
        {
          unit: "minute",
          behindBy: 90 * 1000,
          polledAgo: 17 * MINUTE,
          count: 1,
        },
        {
          unit: "minute",
          behindBy: 30 * MINUTE,
          polledAgo: 20 * MINUTE,
          count: 30,
        },
        {
          unit: "hour",
          behindBy: 70 * MINUTE,
          polledAgo: 40 * MINUTE,
          count: 1,
        },
        { unit: "hour", behindBy: 3 * HOUR, polledAgo: 2 * HOUR, count: 3 },
        { unit: "day", behindBy: 51 * HOUR, polledAgo: DAY, count: 2 },
      ];

      for (const { unit, behindBy, polledAgo, count } of cases) {
        const tooltip: string = getStaleQualifierTooltip(
          deviceOnProbe(polledAgo, NOW, probeBehindBy(behindBy, NOW)),
          STALE_WINDOW_IN_MINUTES,
          NOW,
        );

        // As the Dashboard draws the language's own words for it.
        expect({ unit, count, tooltip }).toEqual({
          unit,
          count,
          tooltip: dashboardTranslator(language).translatePlural(
            STALE_WAITING_FOR_PROBE_TOOLTIP[unit],
            count,
            { probe: PROBE_NAME },
          ),
        });
        expect(asRead(tooltip)).toContain(PROBE_NAME);
        expect(asRead(tooltip)).not.toContain("network device polls");
      }
    },
  );
});

describe("in every language the Dashboard speaks", () => {
  const ENGLISH: Record<string, string> = readDashboardLocale("en");
  const KEYS: Array<string> = Object.values(
    STALE_WAITING_FOR_PROBE_TOOLTIP,
  ).flatMap((template: { one: string; other: string }): Array<string> => {
    return [template.other, `${template.other}_one`];
  });

  test("English's keys are the tooltip's words, its one forms under their own key", () => {
    for (const template of Object.values(STALE_WAITING_FOR_PROBE_TOOLTIP)) {
      expect(ENGLISH[template.other]).toBe(template.other);
      expect(ENGLISH[`${template.other}_one`]).toBe(template.one);
    }
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "%s words the tooltip for every unit, with its placeholders, and its own wording of each",
    (language: string) => {
      const locale: Record<string, string> = readDashboardLocale(language);

      for (const key of KEYS) {
        const words: string | undefined = locale[key];

        expect({ language, key, has: typeof words }).toEqual({
          language,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(words!).sort()).toEqual(
          ["count", "probe"].sort(),
        );
        expect({ language, key, same: words === ENGLISH[key] }).toEqual({
          language,
          key,
          same: false,
        });
      }
    },
  );
});

describe("on the device's Overview", () => {
  // Whether the reader may turn a monitor's monitoring on (its column's gate).
  const columnGate: PermissionGateResult = { isAllowed: true };

  beforeEach(() => {
    deviceRow = null;
    getItemRequests = [];
    getJestSpyOn(PermissionGate, "checkColumnUpdate").mockImplementation(
      (): PermissionGateResult => {
        return columnGate;
      },
    );
  });

  async function renderHero(row: NetworkDevice): Promise<void> {
    deviceRow = row;

    render(
      <MemoryRouter>
        <DeviceStatusHero modelId={DEVICE_ID} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.queryByTestId("device-status-hero-skeleton")).toBeNull();
    });

    expect(screen.getByTestId("device-status-hero")).toBeInTheDocument();
  }

  function pillNamed(pillText: string): HTMLElement {
    const pill: HTMLElement | undefined = Array.from(
      screen
        .getByTestId("device-status-hero")
        .querySelectorAll<HTMLElement>('[data-testid="pill"]'),
    ).find((candidate: HTMLElement): boolean => {
      return (candidate.textContent || "").trim() === pillText;
    });

    if (!pill) {
      throw new Error(`No pill reading "${pillText}" was rendered.`);
    }

    return pill;
  }

  function tooltipsAfterHovering(pillText: string): Array<string> {
    fireEvent.mouseEnter(pillNamed(pillText));

    return screen
      .getAllByRole("tooltip")
      .map((tooltip: HTMLElement): string => {
        return tooltip.textContent || "";
      });
  }

  test("the hero reads the device's address and what says its probe is behind, with the probe's name", async () => {
    const now: Date = new Date();

    await renderHero(
      deviceOnProbe(20 * MINUTE, now, probeBehindBy(30 * MINUTE, now)),
    );

    const select: Record<string, unknown> | undefined =
      getItemRequests[0]?.select;

    expect(select?.["hostname"]).toBe(true);
    expect(select?.["probe"]).toEqual(DEVICE_PROBE_WAIT_SELECT.probe);
  });

  test("a device waiting its turn is Stale, and its tooltip names the probe and how far behind it is", async () => {
    const now: Date = new Date();

    await renderHero(
      deviceOnProbe(20 * MINUTE, now, probeBehindBy(30 * MINUTE, now)),
    );

    const tooltips: Array<string> = tooltipsAfterHovering("Stale").map(asRead);

    expect(tooltips).toContain(
      "Its probe, Rack 3 probe, is 30 minutes behind on its network device polls, so this device waits its turn. Its monitors keep the status of their last poll until it is polled.",
    );
  });

  test("a device Stale past its probe's backlog keeps the tooltip it had", async () => {
    const now: Date = new Date();

    await renderHero(
      deviceOnProbe(2 * HOUR, now, probeBehindBy(30 * MINUTE, now)),
    );

    const tooltips: Array<string> = tooltipsAfterHovering("Stale");

    expect(tooltips).toContain(getStaleTooltip(STALE_WINDOW_IN_MINUTES));
    expect(tooltips.map(asRead).join(" ")).not.toContain(PROBE_NAME);
  });

  test.each(["de", "ar", "ja"])(
    "%s: the tooltip is in the reader's language, with the probe's name",
    async (language: string) => {
      await act(async () => {
        await i18next.changeLanguage(language);
      });

      const now: Date = new Date();
      const row: NetworkDevice = deviceOnProbe(
        3 * HOUR,
        now,
        probeBehindBy(4 * HOUR, now),
      );

      await renderHero(row);

      const stale: string = readDashboardLocale(language)["Stale"] as string;
      const tooltips: Array<string> = tooltipsAfterHovering(stale);

      expect(tooltips).toContain(
        dashboardTranslator(language).translatePlural(
          STALE_WAITING_FOR_PROBE_TOOLTIP.hour,
          4,
          { probe: PROBE_NAME },
        ),
      );
      expect(tooltips.map(asRead).join(" ")).toContain(PROBE_NAME);
    },
  );
});
