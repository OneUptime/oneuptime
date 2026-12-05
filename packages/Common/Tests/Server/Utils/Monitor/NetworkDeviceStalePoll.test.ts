import { describe, expect, test } from "@jest/globals";
import { ProbeConnectionStatus } from "../../../../Models/DatabaseModels/Probe";
import NetworkDeviceStalePoll, {
  PROBE_BACKLOG_ALLOWANCE_IN_MINUTES,
  StalePoll,
  StalePollDevice,
  StalePollProbe,
  StalePollState,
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

/*
 * A probe that cannot keep up polls the longest-waiting device first and the
 * rest wait their turn: a five-minute device behind a probe twenty minutes
 * behind goes twenty-five minutes without a poll, and answers it. It used to
 * be called unreachable at fifteen - a customer's device, answering ping
 * from every probe replica, went offline 32 times a month. Now it waits as
 * long as its probe is behind, plus five minutes, and no longer.
 */
describe("while the device's probe is behind on its network device polls", () => {
  function behindProbe(
    input: {
      behindByMinutes?: number;
      lateSinceMinutesAgo?: number;
      lastLateMinutesAgo?: number;
      connectionStatus?: ProbeConnectionStatus;
      withDueTime?: boolean;
    } = {},
  ): StalePollProbe {
    const lastLateAt: Date = minutesAgo(input.lastLateMinutesAgo ?? 0);

    return {
      name: "DC-Core-Probe",
      connectionStatus:
        input.connectionStatus ?? ProbeConnectionStatus.Connected,
      lastAlive: minutesAgo(1),
      devicePollsLateSince: minutesAgo(input.lateSinceMinutesAgo ?? 30),
      devicePollsLastLateAt: lastLateAt,
      devicePollsLastLateDueAt:
        input.withDueTime === false
          ? undefined
          : new Date(
              lastLateAt.getTime() - (input.behindByMinutes ?? 20) * 60_000,
            ),
    };
  }

  function stalePoll(
    device: StalePollDevice | null,
    probe: StalePollProbe | null | undefined,
    monitorCreatedAt?: Date,
  ): StalePoll {
    return NetworkDeviceStalePoll.getStalePoll({
      device,
      probe,
      monitorCreatedAt,
      now: NOW,
    });
  }

  test("the customer's device: 21 minutes without a poll on a 5-minute interval, its probe 16 minutes behind, waits and is not called unreachable", () => {
    const device: StalePollDevice = polledDevice({
      lastPolledAt: minutesAgo(21),
    });
    const probe: StalePollProbe = behindProbe({ behindByMinutes: 16 });

    expect(stalePoll(device, probe)).toEqual({
      state: StalePollState.WaitingForProbe,
      staleAfterInMinutes: 15 + 16 + PROBE_BACKLOG_ALLOWANCE_IN_MINUTES,
    });
    expect(reason(device, undefined, probe)).toBe(undefined);
  });

  test("waits as long as the probe is behind plus five minutes, and no longer", () => {
    const probe: StalePollProbe = behindProbe({ behindByMinutes: 20 });

    expect(PROBE_BACKLOG_ALLOWANCE_IN_MINUTES).toBe(5);

    expect(
      stalePoll(polledDevice({ lastPolledAt: minutesAgo(39) }), probe).state,
    ).toBe(StalePollState.WaitingForProbe);

    const past: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(40) }),
      probe,
    );

    expect(past.state).toBe(StalePollState.Stale);
    expect(past.staleAfterInMinutes).toBe(40);
    expect(past.reason).toContain(
      "No poll of this device has arrived for 40 minutes",
    );
    expect(past.reason).toContain(
      'Assigned probe "DC-Core-Probe" is connected and 20 minutes behind on its network device polls',
    );
    expect(past.reason).toContain(`(since ${minutesAgo(30).toISOString()})`);
    expect(past.reason).toContain(
      "which does not explain a wait this long. Check that the probe can poll this device and that its polls reach OneUptime.",
    );
    // Raising the probe's concurrency would not bring this device's poll.
    expect(past.reason).not.toContain("PROBE_NETWORK_DEVICE_POLL_CONCURRENCY");
  });

  /*
   * The longest a device in the queue can go without a poll is its interval
   * (counted from half a minute before its last poll) plus how far behind
   * its probe is, plus the minute since that was read. Whatever the
   * interval and however far behind, that is never called unreachable - and
   * a wait the backlog does not explain always is.
   */
  test("a device in the probe's queue always waits, whatever its interval and however far behind the probe is", () => {
    for (const interval of [1, 2, 5, 10, 15, 30, 60]) {
      for (const behindBy of [1, 2, 5, 16, 20, 60, 240, 1440]) {
        const probe: StalePollProbe = behindProbe({
          behindByMinutes: behindBy,
          lateSinceMinutesAgo: behindBy + 5,
        });
        const queued: StalePoll = stalePoll(
          polledDevice({
            pollingIntervalInMinutes: interval,
            lastPolledAt: minutesAgo(interval + behindBy + 1),
          }),
          probe,
        );

        expect(queued.state).not.toBe(StalePollState.Stale);

        const longest: number =
          NetworkDeviceStalePoll.getStaleAfterInMinutes(interval) +
          behindBy +
          PROBE_BACKLOG_ALLOWANCE_IN_MINUTES;
        const unexplained: StalePoll = stalePoll(
          polledDevice({
            pollingIntervalInMinutes: interval,
            lastPolledAt: minutesAgo(longest),
          }),
          probe,
        );

        expect(unexplained.state).toBe(StalePollState.Stale);
        expect(unexplained.reason).toContain(
          "which does not explain a wait this long",
        );
      }
    }
  });

  test("a disconnected probe is not behind: its devices are unreachable after their own window, as before", () => {
    const why: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(16) }),
      behindProbe({ connectionStatus: ProbeConnectionStatus.Disconnected }),
    );

    expect(why.state).toBe(StalePollState.Stale);
    expect(why.staleAfterInMinutes).toBe(15);
    expect(why.reason).toContain(
      'Assigned probe "DC-Core-Probe" is disconnected',
    );
  });

  test("a probe that is connected and on time explains nothing", () => {
    const onTimeProbe: StalePollProbe = {
      name: "DC-Core-Probe",
      connectionStatus: ProbeConnectionStatus.Connected,
      lastAlive: minutesAgo(1),
    };

    const why: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(16) }),
      onTimeProbe,
    );

    expect(why.state).toBe(StalePollState.Stale);
    expect(why.reason).toContain(
      "Its probe may be down or disconnected, or unable to poll all of its devices on time.",
    );
  });

  test("one late reading is not behind yet: the device is unreachable, and the reason says the probe is falling behind", () => {
    const why: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(16) }),
      behindProbe({ lateSinceMinutesAgo: 0, lastLateMinutesAgo: 0 }),
    );

    expect(why.state).toBe(StalePollState.Stale);
    expect(why.staleAfterInMinutes).toBe(15);
    expect(why.reason).toContain(
      'Assigned probe "DC-Core-Probe" is connected but falling behind on its network device polls',
    );
  });

  test("behind with no due time kept yet, how far is not known, so the device does not wait", () => {
    const probe: StalePollProbe = behindProbe({ withDueTime: false });

    expect(NetworkDeviceStalePoll.getProbeBacklogInMinutes(probe)).toBe(null);

    const why: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(16) }),
      probe,
    );

    expect(why.state).toBe(StalePollState.Stale);
    expect(why.reason).toContain("is connected but falling behind");
    expect(why.reason).not.toContain("oldest waiting poll due at");
  });

  test("a device its probe cannot poll does not wait: no probe, or no address", () => {
    const probe: StalePollProbe = behindProbe();

    const noProbe: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(16), probeId: undefined }),
      probe,
    );
    expect(noProbe.state).toBe(StalePollState.Stale);
    expect(noProbe.reason).toContain("No probe is assigned to poll it.");

    const noAddress: StalePoll = stalePoll(
      polledDevice({ lastPolledAt: minutesAgo(16), hostname: "  " }),
      probe,
    );
    expect(noAddress.state).toBe(StalePollState.Stale);
    expect(noAddress.reason).toContain(
      "It has no hostname or IP address to poll.",
    );
  });

  test("a device never polled waits for its first poll like any other", () => {
    const probe: StalePollProbe = behindProbe({ behindByMinutes: 20 });
    const neverPolled: StalePollDevice = polledDevice({
      lastPolledAt: undefined,
      createdAt: minutesAgo(60 * 24),
    });

    expect(stalePoll(neverPolled, probe, minutesAgo(25)).state).toBe(
      StalePollState.WaitingForProbe,
    );

    const past: StalePoll = stalePoll(neverPolled, probe, minutesAgo(45));
    expect(past.state).toBe(StalePollState.Stale);
    expect(past.reason).toContain(
      "This device has not been polled in the 45 minutes since it was set up.",
    );
    expect(past.reason).toContain("which does not explain a wait this long");
  });

  test("a device polled in time, paused, or monitor-backed is on time whatever its probe", () => {
    const probe: StalePollProbe = behindProbe();

    for (const device of [
      polledDevice({ lastPolledAt: minutesAgo(14) }),
      polledDevice({ lastPolledAt: minutesAgo(600), isPollingEnabled: false }),
      polledDevice({
        lastPolledAt: minutesAgo(600),
        monitoringMethod: "Monitor",
      }),
    ]) {
      expect(stalePoll(device, probe).state).toBe(StalePollState.OnTime);
    }
  });

  test("a device that no longer exists is unreachable whatever its probe", () => {
    const gone: StalePoll = stalePoll(null, behindProbe());

    expect(gone.state).toBe(StalePollState.Stale);
    expect(gone.reason).toBe(
      "The network device this monitor watches no longer exists, so nothing polls it.",
    );
  });

  test("how much longer a probe's devices may wait: how far behind it is, rounded up, plus five minutes", () => {
    expect(NetworkDeviceStalePoll.getProbeBacklogInMinutes(undefined)).toBe(
      null,
    );
    expect(NetworkDeviceStalePoll.getProbeBacklogInMinutes(null)).toBe(null);
    expect(
      NetworkDeviceStalePoll.getProbeBacklogInMinutes(
        behindProbe({ connectionStatus: ProbeConnectionStatus.Disconnected }),
      ),
    ).toBe(null);
    expect(
      NetworkDeviceStalePoll.getProbeBacklogInMinutes({
        connectionStatus: ProbeConnectionStatus.Connected,
      }),
    ).toBe(null);

    expect(
      NetworkDeviceStalePoll.getProbeBacklogInMinutes(
        behindProbe({ behindByMinutes: 20 }),
      ),
    ).toBe(25);

    const lastLateAt: Date = minutesAgo(0);
    expect(
      NetworkDeviceStalePoll.getProbeBacklogInMinutes({
        connectionStatus: ProbeConnectionStatus.Connected,
        devicePollsLateSince: minutesAgo(10),
        devicePollsLastLateAt: lastLateAt,
        devicePollsLastLateDueAt: new Date(lastLateAt.getTime() - 61_000),
      }),
    ).toBe(2 + PROBE_BACKLOG_ALLOWANCE_IN_MINUTES);
  });

  test("how far behind reads as the probe lists say it", () => {
    expect(NetworkDeviceStalePoll.describeBehindBy(61_000)).toBe("1 minute");
    expect(NetworkDeviceStalePoll.describeBehindBy(20 * 60_000)).toBe(
      "20 minutes",
    );
    expect(
      NetworkDeviceStalePoll.describeBehindBy((11 * 60 + 50) * 60_000),
    ).toBe("11 hours");
    expect(NetworkDeviceStalePoll.describeBehindBy(50 * 60 * 60_000)).toBe(
      "2 days",
    );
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
