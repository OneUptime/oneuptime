import { describe, expect, test } from "@jest/globals";
import { ProbeConnectionStatus } from "../../../../Models/DatabaseModels/Probe";
import NetworkDeviceStalePoll, {
  StalePollDevice,
  StalePollProbe,
} from "../../../../Server/Utils/Monitor/NetworkDeviceStalePoll";
import { CheckOn, FilterType } from "../../../../Types/Monitor/CriteriaFilter";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import ObjectID from "../../../../Types/ObjectID";
import DeviceReachabilityUtil from "../../../../Utils/NetworkDevice/DeviceReachabilityUtil";

/*
 * A Network Device monitor is evaluated on its device's polls, and on
 * nothing else: when they stopped, "Device unreachable" never fired. These
 * pin when a device counts as no longer polled, what its monitors then say,
 * and which monitors can say it.
 */

const NOW: Date = new Date("2026-10-30T12:00:00.000Z");

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * 60_000);
}

function polledDevice(overrides: Partial<StalePollDevice>): StalePollDevice {
  return {
    lastPolledAt: minutesAgo(1),
    pollingIntervalInMinutes: 5,
    isPollingEnabled: true,
    probeId: ObjectID.generate(),
    hostname: "10.0.0.1",
    monitoringMethod: undefined,
    createdAt: minutesAgo(60 * 24),
    ...overrides,
  };
}

function reason(
  device: StalePollDevice | null,
  monitorCreatedAt?: Date,
  probe?: StalePollProbe | null,
): string | undefined {
  return NetworkDeviceStalePoll.getStaleReason({
    device,
    probe,
    monitorCreatedAt,
    now: NOW,
  });
}

function stepWithFilters(
  filters: Array<{ checkOn: CheckOn; filterType: FilterType }>,
): MonitorStep {
  return MonitorStep.fromJSON({
    _type: "MonitorStep",
    value: {
      id: ObjectID.generate().toString(),
      monitorCriteria: {
        _type: "MonitorCriteria",
        value: {
          monitorCriteriaInstanceArray: [
            {
              _type: "MonitorCriteriaInstance",
              value: {
                id: ObjectID.generate().toString(),
                filterCondition: "Any",
                filters: filters.map(
                  (filter: { checkOn: CheckOn; filterType: FilterType }) => {
                    return { ...filter, value: undefined };
                  },
                ),
                incidents: [],
                alerts: [],
              },
            },
          ],
        },
      },
    },
  } as never);
}

describe("how long a device may go without a poll", () => {
  test("three polling intervals, at least ten minutes", () => {
    expect(NetworkDeviceStalePoll.getStaleAfterInMinutes(5)).toBe(15);
    expect(NetworkDeviceStalePoll.getStaleAfterInMinutes(60)).toBe(180);
    expect(NetworkDeviceStalePoll.getStaleAfterInMinutes(1)).toBe(10);
  });

  test("the default interval when none is set", () => {
    expect(NetworkDeviceStalePoll.getStaleAfterInMinutes(undefined)).toBe(15);
    expect(NetworkDeviceStalePoll.getStaleAfterInMinutes(0)).toBe(15);
  });

  /*
   * Issue #11880: the Devices list's amber "Stale" qualifier and the
   * stale-poll monitor sweep must switch on at the exact same window so a
   * device never reads plain green "Up" while its monitors have already been
   * evaluated Offline for missing polls.
   */
  test("matches DeviceReachabilityUtil's stale window for every interval", () => {
    for (const interval of [undefined, 0, 1, 5, 10, 15, 30, 60]) {
      expect(NetworkDeviceStalePoll.getStaleAfterInMinutes(interval)).toBe(
        DeviceReachabilityUtil.getStaleWindowInMinutes(interval),
      );
    }
  });
});

describe("when a device's monitors say it stopped being polled", () => {
  test("a device polled on time is not stale", () => {
    expect(reason(polledDevice({ lastPolledAt: minutesAgo(14) }))).toBe(
      undefined,
    );
  });

  test("three missed polls are, and the reason says when the last one ran and why none came", () => {
    const why: string | undefined = reason(
      polledDevice({ lastPolledAt: minutesAgo(16) }),
    );

    expect(why).toContain("No poll of this device has arrived for 16 minutes");
    expect(why).toContain(minutesAgo(16).toISOString());
    expect(why).toContain("Its probe may be down or disconnected");
  });

  test("a device with no probe, or nothing to poll at, says so", () => {
    expect(
      reason(
        polledDevice({ lastPolledAt: minutesAgo(30), probeId: undefined }),
      ),
    ).toContain("No probe is assigned to poll it.");
    expect(
      reason(polledDevice({ lastPolledAt: minutesAgo(30), hostname: " " })),
    ).toContain("It has no hostname or IP address to poll.");
  });

  test("a device never polled is stale once the newer of it and the monitor is old enough", () => {
    expect(
      reason(
        polledDevice({ lastPolledAt: undefined, createdAt: minutesAgo(60) }),
        minutesAgo(5),
      ),
    ).toBe(undefined);

    expect(
      reason(
        polledDevice({ lastPolledAt: undefined, createdAt: minutesAgo(60) }),
        minutesAgo(20),
      ),
    ).toContain("This device has not been polled in the 20 minutes");
  });

  test("a deleted device is", () => {
    expect(reason(null)).toBe(
      "The network device this monitor watches no longer exists, so nothing polls it.",
    );
  });

  test("a device with polling turned off, or a monitor-backed one, is left alone", () => {
    expect(
      reason(
        polledDevice({
          lastPolledAt: minutesAgo(600),
          isPollingEnabled: false,
        }),
      ),
    ).toBe(undefined);
    expect(
      reason(
        polledDevice({
          lastPolledAt: minutesAgo(600),
          monitoringMethod: "Monitor",
        }),
      ),
    ).toBe(undefined);
  });

  test("attributes stale polls specifically to a Disconnected probe with its name and last check-in (#11880)", () => {
    const lastAlive: Date = minutesAgo(22);
    const why: string | undefined = reason(
      polledDevice({ lastPolledAt: minutesAgo(25) }),
      undefined,
      {
        name: "Branch-HQ-Probe",
        connectionStatus: ProbeConnectionStatus.Disconnected,
        lastAlive,
      },
    );

    expect(why).toContain('Assigned probe "Branch-HQ-Probe" is disconnected');
    expect(why).toContain(lastAlive.toISOString());
    expect(why).toContain(
      "Check that the probe is running and able to reach OneUptime.",
    );

    // Disconnected probe with no lastAlive / no name still gives clear attribution.
    const neverCheckedIn: string | undefined = reason(
      polledDevice({ lastPolledAt: minutesAgo(25) }),
      undefined,
      {
        connectionStatus: ProbeConnectionStatus.Disconnected,
      },
    );
    expect(neverCheckedIn).toContain(
      "Its assigned probe is disconnected (it has not checked in yet).",
    );
  });

  test("attributes stale polls specifically to a Connected probe falling behind on network device polls (#11880)", () => {
    const lateSince: Date = minutesAgo(30);
    const oldestDue: Date = minutesAgo(20);
    const why: string | undefined = reason(
      polledDevice({ lastPolledAt: minutesAgo(25) }),
      undefined,
      {
        name: "DC-Core-Probe",
        connectionStatus: ProbeConnectionStatus.Connected,
        lastAlive: minutesAgo(1),
        devicePollsLateSince: lateSince,
        devicePollsLastLateDueAt: oldestDue,
      },
    );

    expect(why).toContain(
      'Assigned probe "DC-Core-Probe" is connected but falling behind on its network device polls',
    );
    expect(why).toContain(lateSince.toISOString());
    expect(why).toContain(oldestDue.toISOString());
    expect(why).toContain("PROBE_NETWORK_DEVICE_POLL_CONCURRENCY");
    expect(why).toContain("add probe replicas");

    // Without devicePollsLastLateDueAt omits the due-at clause cleanly.
    const withoutDueAt: string | undefined = reason(
      polledDevice({ lastPolledAt: minutesAgo(25) }),
      undefined,
      {
        name: "DC-Core-Probe",
        connectionStatus: ProbeConnectionStatus.Connected,
        devicePollsLateSince: lateSince,
      },
    );
    expect(withoutDueAt).toContain(`since ${lateSince.toISOString()})`);
    expect(withoutDueAt).not.toContain("oldest waiting poll due at");
  });

  test("keeps existing fallback wording when the assigned probe is Connected and not behind (#11880)", () => {
    const why: string | undefined = reason(
      polledDevice({ lastPolledAt: minutesAgo(25) }),
      undefined,
      {
        name: "Healthy-Probe",
        connectionStatus: ProbeConnectionStatus.Connected,
        lastAlive: minutesAgo(1),
      },
    );

    expect(why).toContain(
      "Its probe may be down or disconnected, or unable to poll all of its devices on time.",
    );
  });

  test("missing probeId or hostname still takes precedence over probe status", () => {
    const disconnectedProbe: StalePollProbe = {
      name: "Branch-Probe",
      connectionStatus: ProbeConnectionStatus.Disconnected,
      lastAlive: minutesAgo(30),
    };

    expect(
      reason(
        polledDevice({ lastPolledAt: minutesAgo(25), probeId: undefined }),
        undefined,
        disconnectedProbe,
      ),
    ).toContain("No probe is assigned to poll it.");

    expect(
      reason(
        polledDevice({ lastPolledAt: minutesAgo(25), hostname: "" }),
        undefined,
        disconnectedProbe,
      ),
    ).toContain("It has no hostname or IP address to poll.");
  });
});

describe("which monitors can say a device is unreachable", () => {
  test("one with a Device Is Online = False criteria", () => {
    expect(
      NetworkDeviceStalePoll.canSayUnreachable(
        stepWithFilters([
          { checkOn: CheckOn.SnmpIsOnline, filterType: FilterType.False },
        ]),
      ),
    ).toBe(true);
  });

  test("not one judged on walk data alone, or only on being online", () => {
    expect(
      NetworkDeviceStalePoll.canSayUnreachable(
        stepWithFilters([
          { checkOn: CheckOn.SnmpIsOnline, filterType: FilterType.True },
        ]),
      ),
    ).toBe(false);
    expect(
      NetworkDeviceStalePoll.canSayUnreachable(
        stepWithFilters([
          {
            checkOn: CheckOn.SnmpWalkIsSucceeding,
            filterType: FilterType.False,
          },
        ]),
      ),
    ).toBe(false);
    expect(NetworkDeviceStalePoll.canSayUnreachable(new MonitorStep())).toBe(
      false,
    );
  });

  /*
   * Issue #11071. A monitor whose Offline is "no answer to ping" says so
   * when no poll comes too: a device no poll reaches answers no ping.
   */
  test("one whose Offline is Device Is Reachable (ICMP) = False", () => {
    expect(
      NetworkDeviceStalePoll.canSayUnreachable(
        stepWithFilters([
          { checkOn: CheckOn.IcmpIsReachable, filterType: FilterType.False },
        ]),
      ),
    ).toBe(true);
    expect(
      NetworkDeviceStalePoll.canSayUnreachable(
        stepWithFilters([
          { checkOn: CheckOn.IcmpIsReachable, filterType: FilterType.True },
        ]),
      ),
    ).toBe(false);
  });
});
