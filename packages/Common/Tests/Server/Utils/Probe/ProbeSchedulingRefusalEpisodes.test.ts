import {
  ProbeSchedulingOutcome,
  ProbeSchedulingRefusalAlarm,
  REFUSAL_EPISODE_MAX_PROBES,
  REFUSING_NOW_WITHIN_MS,
  RefusalAlarmEpisode,
  RefusalAlarmNotice,
  RefusalAlarmNoticeKind,
} from "../../../../Server/Utils/Probe/ProbeSchedulingRefusalAlarm";
import ProbeSchedulingLane from "../../../../Server/Utils/Probe/ProbeSchedulingLane";
import { REFUSAL_EPISODE_QUIET_MS } from "../../../../Types/Probe/ProbeWorkRefusals";
import { describe, expect, test } from "@jest/globals";

/*
 * AN APP REPLICA'S EPISODE OF REFUSING THE PROBES THEIR WORK (OneUptime
 * issues #11322 and #11323).
 *
 * The refusal alarm (#11321) is a log line. What reaches a probe's page,
 * the master admins and OneUptime Health is the alarm's episode, written
 * into the replica's view in Valkey:
 *
 *   - it begins when a run raises the alarm, from the run's first refused
 *     request, and a burst that raises nothing begins none;
 *   - it counts the requests asked and refused, and each probe refused
 *     once, up to REFUSAL_EPISODE_MAX_PROBES;
 *   - a run that raises the alarm again within REFUSAL_EPISODE_QUIET_MS of
 *     the last one's end is the same episode: a replica that flaps for
 *     hours is one episode;
 *   - it refuses now while a raised run goes on and probes keep asking,
 *     and is forgotten once its quiet time has passed;
 *   - each lane has its own, the work lane's first.
 */

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

// 2026-11-27T04:09:00Z, the minute the outage began in.
const START: number = Date.parse("2026-11-27T04:09:00.000Z");

class Clock {
  public at: number = START;

  public read: () => number = (): number => {
    return this.at;
  };
}

interface Run {
  alarm: ProbeSchedulingRefusalAlarm;
  clock: Clock;
  notices: Array<RefusalAlarmNotice>;
}

function newRun(): Run {
  const clock: Clock = new Clock();

  return {
    alarm: new ProbeSchedulingRefusalAlarm(clock.read),
    clock: clock,
    notices: [],
  };
}

const probeKey: (index: number) => string = (index: number): string => {
  return `probe-${index}`;
};

/*
 * One minute of requests from `at`, spread across it: `refused` answered
 * busy and `granted` given a slot, in the lane, the probes taking turns.
 */
function minute(
  run: Run,
  data: {
    at: number;
    refused: number;
    granted?: number | undefined;
    probes?: number | undefined;
    lane?: ProbeSchedulingLane | undefined;
  },
): void {
  const lane: ProbeSchedulingLane = data.lane || ProbeSchedulingLane.Work;
  const probes: number = data.probes ?? 5;
  const outcomes: Array<ProbeSchedulingOutcome> = [
    ...Array(data.refused).fill(ProbeSchedulingOutcome.Refused),
    ...Array(data.granted || 0).fill(ProbeSchedulingOutcome.Granted),
  ];

  outcomes.forEach((outcome: ProbeSchedulingOutcome, index: number) => {
    run.clock.at = data.at + Math.floor((index * MINUTE) / outcomes.length);
    run.notices.push(
      ...run.alarm.record(lane, outcome, probeKey(index % probes)),
    );
  });
}

// `count` minutes in a row from `from`, each refusing every request.
function refusingMinutes(
  run: Run,
  data: {
    from: number;
    count: number;
    refused?: number | undefined;
    probes?: number | undefined;
    lane?: ProbeSchedulingLane | undefined;
  },
): void {
  for (let index: number = 0; index < data.count; index++) {
    minute(run, {
      at: data.from + index * MINUTE,
      refused: data.refused ?? 40,
      probes: data.probes,
      lane: data.lane,
    });
  }
}

// `count` minutes in a row from `from`, each handing out every request.
function grantingMinutes(
  run: Run,
  data: { from: number; count: number },
): void {
  for (let index: number = 0; index < data.count; index++) {
    minute(run, { at: data.from + index * MINUTE, refused: 0, granted: 40 });
  }
}

function episodes(run: Run, at?: number): Array<RefusalAlarmEpisode> {
  return run.alarm.getEpisodes(at ?? run.clock.at);
}

function workEpisode(run: Run, at?: number): RefusalAlarmEpisode | undefined {
  return episodes(run, at).find((episode: RefusalAlarmEpisode): boolean => {
    return episode.lane === ProbeSchedulingLane.Work;
  });
}

describe("ProbeSchedulingRefusalAlarm's episodes", () => {
  test("the rules: half an hour of quiet ends one, it counts 10,000 probes at most, and refuses now while a minute in two has a refused request", () => {
    expect(REFUSAL_EPISODE_QUIET_MS).toBe(30 * MINUTE);
    expect(REFUSAL_EPISODE_MAX_PROBES).toBe(10000);
    expect(REFUSING_NOW_WITHIN_MS).toBe(2 * MINUTE);
  });

  test("a replica that hands out its work, and a burst of two refusing minutes, have no episode", () => {
    const run: Run = newRun();

    grantingMinutes(run, { from: START, count: 10 });
    refusingMinutes(run, { from: START + 10 * MINUTE, count: 2 });
    grantingMinutes(run, { from: START + 12 * MINUTE, count: 2 });

    expect(episodes(run)).toEqual([]);
  });

  test("three refusing minutes raise the alarm and begin an episode: from the first refused request, refusing now, with its requests and its probes", () => {
    const run: Run = newRun();

    refusingMinutes(run, { from: START, count: 3, refused: 40, probes: 7 });
    // The request that closes the third minute: the alarm is raised.
    minute(run, { at: START + 3 * MINUTE, refused: 1, probes: 7 });

    expect(
      run.notices.filter((notice: RefusalAlarmNotice): boolean => {
        return notice.kind === RefusalAlarmNoticeKind.Raised;
      }),
    ).toHaveLength(1);

    expect(workEpisode(run)).toEqual({
      lane: ProbeSchedulingLane.Work,
      since: new Date(START),
      lastRefusingAt: new Date(START + 3 * MINUTE),
      isRefusingNow: true,
      asked: 120,
      refused: 120,
      probes: 7,
    });
  });

  test("it goes on counting each minute it refuses, and each probe once", () => {
    const run: Run = newRun();

    refusingMinutes(run, { from: START, count: 12, refused: 30, probes: 4 });
    // A probe that starts asking later is counted too.
    minute(run, { at: START + 12 * MINUTE, refused: 30, probes: 6 });
    minute(run, { at: START + 13 * MINUTE, refused: 30, probes: 6 });
    minute(run, { at: START + 14 * MINUTE, refused: 1 });

    const episode: RefusalAlarmEpisode = workEpisode(run)!;

    expect(episode.since).toEqual(new Date(START));
    expect(episode.lastRefusingAt).toEqual(new Date(START + 14 * MINUTE));
    expect(episode.asked).toBe(14 * 30);
    expect(episode.refused).toBe(14 * 30);
    expect(episode.probes).toBe(6);
    expect(episode.isRefusingNow).toBe(true);
  });

  test("a minute that also hands out work counts both: what was asked and what was refused", () => {
    const run: Run = newRun();

    for (let index: number = 0; index < 4; index++) {
      minute(run, { at: START + index * MINUTE, refused: 30, granted: 10 });
    }

    minute(run, { at: START + 4 * MINUTE, refused: 1 });

    expect(workEpisode(run)).toMatchObject({ asked: 160, refused: 120 });
  });

  test("it counts at most REFUSAL_EPISODE_MAX_PROBES probes, however many it refused", () => {
    const run: Run = newRun();
    const probes: number = REFUSAL_EPISODE_MAX_PROBES + 50;

    refusingMinutes(run, {
      from: START,
      count: 3,
      refused: probes,
      probes: probes,
    });
    minute(run, { at: START + 3 * MINUTE, refused: 1 });

    expect(workEpisode(run)!.probes).toBe(REFUSAL_EPISODE_MAX_PROBES);
  });

  test("once the replica hands out work again it refuses no more, and the episode is kept for half an hour after its last refusing minute, then forgotten", () => {
    const run: Run = newRun();

    refusingMinutes(run, { from: START, count: 20 });
    grantingMinutes(run, { from: START + 20 * MINUTE, count: 2 });

    const lastRefusingAt: number = START + 20 * MINUTE;

    expect(workEpisode(run)).toMatchObject({
      isRefusingNow: false,
      lastRefusingAt: new Date(lastRefusingAt),
    });
    expect(
      workEpisode(run, lastRefusingAt + REFUSAL_EPISODE_QUIET_MS - 1),
    ).toMatchObject({ isRefusingNow: false });
    expect(
      workEpisode(run, lastRefusingAt + REFUSAL_EPISODE_QUIET_MS),
    ).toBeUndefined();
    // Forgotten for good.
    expect(episodes(run, lastRefusingAt + 1)).toEqual([]);
  });

  test("a replica that flaps for three hours - refusing four minutes, handing out two - is one episode, from its first refused request", () => {
    const run: Run = newRun();
    let at: number = START;
    let runs: number = 0;

    while (at < START + 3 * HOUR) {
      refusingMinutes(run, { from: at, count: 4, probes: 9 });
      at += 4 * MINUTE;

      expect(workEpisode(run)).toMatchObject({
        since: new Date(START),
        isRefusingNow: true,
      });

      grantingMinutes(run, { from: at, count: 2 });
      at += 2 * MINUTE;
      runs++;

      expect(workEpisode(run)).toMatchObject({
        since: new Date(START),
        isRefusingNow: false,
      });
    }

    const episode: RefusalAlarmEpisode = workEpisode(run)!;

    expect(runs).toBe(30);
    expect(episode.probes).toBe(9);
    // Every refusing run raised it again, so each run's minutes count.
    expect(episode.refused).toBe(runs * 4 * 40);
    expect(episode.asked).toBe(runs * 4 * 40);
  });

  test("a run that refuses again only after half an hour of quiet begins an episode of its own", () => {
    const run: Run = newRun();

    refusingMinutes(run, { from: START, count: 5 });
    grantingMinutes(run, { from: START + 5 * MINUTE, count: 31 });

    const second: number = START + 36 * MINUTE;

    refusingMinutes(run, { from: second, count: 4, probes: 2 });
    minute(run, { at: second + 4 * MINUTE, refused: 1, probes: 2 });

    expect(workEpisode(run)).toMatchObject({
      since: new Date(second),
      isRefusingNow: true,
      refused: 4 * 40,
      probes: 2,
    });
  });

  test("a raised run that nobody has asked since for two minutes refuses no more: no request was refused then", () => {
    const run: Run = newRun();

    refusingMinutes(run, { from: START, count: 5 });

    // The fifth minute is not closed yet: the fourth's end is the last refusing minute.
    const lastClosed: number = START + 4 * MINUTE;

    expect(workEpisode(run, lastClosed + 30 * 1000)!.isRefusingNow).toBe(true);
    expect(
      workEpisode(run, lastClosed + REFUSING_NOW_WITHIN_MS - 1)!.isRefusingNow,
    ).toBe(true);
    expect(
      workEpisode(run, lastClosed + REFUSING_NOW_WITHIN_MS)!.isRefusingNow,
    ).toBe(false);
  });

  test("each lane has its own episode, the work lane's first", () => {
    const run: Run = newRun();

    refusingMinutes(run, {
      from: START,
      count: 4,
      lane: ProbeSchedulingLane.MonitorTests,
    });
    refusingMinutes(run, { from: START + MINUTE, count: 4 });
    minute(run, { at: START + 5 * MINUTE, refused: 1 });
    minute(run, {
      at: START + 5 * MINUTE,
      refused: 1,
      lane: ProbeSchedulingLane.MonitorTests,
    });

    expect(
      episodes(run).map((episode: RefusalAlarmEpisode): string => {
        return `${episode.lane} since ${episode.since.toISOString()}`;
      }),
    ).toEqual([
      `${ProbeSchedulingLane.Work} since 2026-11-27T04:10:00.000Z`,
      `${ProbeSchedulingLane.MonitorTests} since 2026-11-27T04:09:00.000Z`,
    ]);
  });

  test("a request with no probe named counts as before, and names no probe", () => {
    const run: Run = newRun();

    for (let index: number = 0; index < 4; index++) {
      for (let request: number = 0; request < 10; request++) {
        run.clock.at = START + index * MINUTE + request * 1000;
        run.alarm.record(
          ProbeSchedulingLane.Work,
          ProbeSchedulingOutcome.Refused,
        );
      }
    }

    run.clock.at = START + 4 * MINUTE;
    run.alarm.record(ProbeSchedulingLane.Work, ProbeSchedulingOutcome.Refused);

    expect(workEpisode(run)).toMatchObject({ refused: 40, probes: 0 });
  });
});
