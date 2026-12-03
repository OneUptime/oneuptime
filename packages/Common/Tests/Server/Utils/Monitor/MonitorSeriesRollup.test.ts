import MonitorSeriesRollup, {
  MAX_SERIES_RECORDS_PER_EVALUATION,
  ROLLED_UP_SERIES_NAMED,
} from "../../../../Server/Utils/Monitor/MonitorSeriesRollup";
import EvaluationEventSeries from "../../../../Server/Utils/Monitor/EvaluationEventSeries";
import MonitorEvaluationDetailsCapture from "../../../../Server/Utils/Monitor/MonitorEvaluationDetailsCapture";
import { MaxRecordTitleLength } from "../../../../Server/Utils/Monitor/MonitorRecordText";
import MonitorStoredCheck from "../../../../Server/Utils/Monitor/MonitorStoredCheck";
import PerSeriesResolutionRootCause from "../../../../Server/Utils/Monitor/PerSeriesResolutionRootCause";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import { PerSeriesCriteriaMatch } from "../../../../Types/Probe/ProbeApiIngestResponse";
import MetricSeriesFingerprint from "../../../../Utils/Metrics/MetricSeriesFingerprint";
import { describe, expect, test } from "@jest/globals";

/*
 * AT MOST SO MANY RECORDS ONE EVALUATION OPENS FOR A CRITERIA'S SERIES, AND
 * ONE MORE THAT STANDS FOR THE REST (#12327) - the pieces: which series of a
 * pass open their own record and which are held back, what the record that
 * stands for them is called and says, and how what reads a record's
 * fingerprint takes one that stands for many series.
 */

function series(index: number): PerSeriesCriteriaMatch {
  return {
    criteriaMetId: "criteria-pod-restarting",
    fingerprint: `fp-${index}`,
    labels: { "k8s.pod.name": `checkout-${index}` },
    rootCause: `checkout-${index} restarted 4 times`,
  };
}

function seriesOf(count: number): Array<PerSeriesCriteriaMatch> {
  return Array.from({ length: count }).map(
    (_item: unknown, index: number): PerSeriesCriteriaMatch => {
      return series(index);
    },
  );
}

// A pass as MonitorAlert and MonitorIncident run it: every series about to open a record asks.
function pass(input: {
  series: Array<PerSeriesCriteriaMatch | undefined>;
  maxRecords?: number | undefined;
}): {
  opened: Array<string>;
  summary: PerSeriesCriteriaMatch | null;
  rolledUp: ReadonlyArray<PerSeriesCriteriaMatch>;
} {
  const rollup: MonitorSeriesRollup = new MonitorSeriesRollup(input.maxRecords);
  const opened: Array<string> = [];
  let summary: PerSeriesCriteriaMatch | null = null;
  let rolledUp: ReadonlyArray<PerSeriesCriteriaMatch> = [];

  for (const match of rollup.over(input.series)) {
    const standsFor: ReadonlyArray<PerSeriesCriteriaMatch> | null =
      rollup.summaryOf(match);

    if (standsFor) {
      summary = match!;
      rolledUp = standsFor;
      continue;
    }

    if (rollup.holdsBack(match)) {
      continue;
    }

    opened.push(match?.fingerprint || "whole monitor");
  }

  return { opened, summary, rolledUp };
}

describe("a pass over a template's series", () => {
  test(`opens a record for each of the first ${MAX_SERIES_RECORDS_PER_EVALUATION}, and one more stands for the rest`, () => {
    const result: ReturnType<typeof pass> = pass({ series: seriesOf(5000) });

    expect(result.opened).toEqual(
      seriesOf(MAX_SERIES_RECORDS_PER_EVALUATION).map(
        (match: PerSeriesCriteriaMatch): string => {
          return match.fingerprint;
        },
      ),
    );
    expect(result.rolledUp).toHaveLength(
      5000 - MAX_SERIES_RECORDS_PER_EVALUATION,
    );
    expect(result.rolledUp[0]!.fingerprint).toBe(
      `fp-${MAX_SERIES_RECORDS_PER_EVALUATION}`,
    );
    expect(result.rolledUp[result.rolledUp.length - 1]!.fingerprint).toBe(
      "fp-4999",
    );

    // The one that stands for them: a fingerprint no series has, no labels.
    expect(
      MetricSeriesFingerprint.isRollupFingerprint(result.summary!.fingerprint),
    ).toBe(true);
    expect(result.summary!.labels).toEqual({});
    expect(result.summary!.criteriaMetId).toBe("criteria-pod-restarting");
  });

  test("up to the limit, every series opens its own and nothing stands for them: as before", () => {
    for (const count of [0, 1, MAX_SERIES_RECORDS_PER_EVALUATION]) {
      const result: ReturnType<typeof pass> = pass({
        series: seriesOf(count),
      });

      expect(result.opened).toHaveLength(count);
      expect(result.summary).toBeNull();
    }
  });

  test("one past the limit: one more record, standing for one series", () => {
    const result: ReturnType<typeof pass> = pass({
      series: seriesOf(MAX_SERIES_RECORDS_PER_EVALUATION + 1),
    });

    expect(result.opened).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);
    expect(
      result.rolledUp.map((match: PerSeriesCriteriaMatch): string => {
        return match.fingerprint;
      }),
    ).toEqual([`fp-${MAX_SERIES_RECORDS_PER_EVALUATION}`]);
  });

  test("a series the pass skips before it asks - already open, under maintenance - does not count", () => {
    const rollup: MonitorSeriesRollup = new MonitorSeriesRollup(2);
    const opened: Array<string> = [];

    for (const match of rollup.over(seriesOf(6))) {
      if (rollup.summaryOf(match)) {
        continue;
      }

      // fp-0 and fp-2 already have a record open: they never ask.
      if (match?.fingerprint === "fp-0" || match?.fingerprint === "fp-2") {
        continue;
      }

      if (!rollup.holdsBack(match)) {
        opened.push(match!.fingerprint);
      }
    }

    expect(opened).toEqual(["fp-1", "fp-3"]);
  });

  test("a record for the whole monitor is never held back", () => {
    const result: ReturnType<typeof pass> = pass({
      series: [undefined],
      maxRecords: 0,
    });

    expect(result.opened).toEqual(["whole monitor"]);
    expect(result.summary).toBeNull();
  });

  test("each pass is its own: a new one for each template", () => {
    const first: ReturnType<typeof pass> = pass({ series: seriesOf(60) });
    const second: ReturnType<typeof pass> = pass({ series: seriesOf(60) });

    expect(first.opened).toEqual(second.opened);
    expect(first.summary!.fingerprint).not.toBe(second.summary!.fingerprint);
  });
});

describe("the series a record stands for", () => {
  test("read as written; nothing for a record about one series or the whole monitor", () => {
    expect(
      MonitorSeriesRollup.getRolledUpFingerprints({
        rolledUpSeriesFingerprints: ["fp-1", "fp-2"],
      }),
    ).toEqual(["fp-1", "fp-2"]);
    expect(MonitorSeriesRollup.getRolledUpFingerprints({})).toEqual([]);
  });

  test("a JSON column read with care: what is not a fingerprint is left out", () => {
    expect(
      MonitorSeriesRollup.getRolledUpFingerprints({
        rolledUpSeriesFingerprints: [
          "fp-1",
          "",
          7,
          null,
          "fp-2",
        ] as unknown as Array<string>,
      }),
    ).toEqual(["fp-1", "fp-2"]);
    expect(
      MonitorSeriesRollup.getRolledUpFingerprints({
        rolledUpSeriesFingerprints: {
          "fp-1": true,
        } as unknown as Array<string>,
      }),
    ).toEqual([]);
  });

  test("what a report of recoveries leaves: nothing changes when none of its series is among them", () => {
    const isRecovered: (fingerprint: string) => boolean = (
      fingerprint: string,
    ): boolean => {
      return fingerprint === "fp-2" || fingerprint === "fp-9";
    };

    expect(
      MonitorSeriesRollup.seriesLeftAfterRecoveries({
        rolledUpFingerprints: ["fp-1", "fp-3"],
        isRecovered,
      }),
    ).toBeNull();
    expect(
      MonitorSeriesRollup.seriesLeftAfterRecoveries({
        rolledUpFingerprints: ["fp-1", "fp-2", "fp-3"],
        isRecovered,
      }),
    ).toEqual(["fp-1", "fp-3"]);
    expect(
      MonitorSeriesRollup.seriesLeftAfterRecoveries({
        rolledUpFingerprints: ["fp-2", "fp-9"],
        isRecovered,
      }),
    ).toEqual([]);
    // A record about one series stands for none: it is never changed here.
    expect(
      MonitorSeriesRollup.seriesLeftAfterRecoveries({
        rolledUpFingerprints: [],
        isRecovered,
      }),
    ).toBeNull();
  });
});

describe("the words of the record that stands for the rest", () => {
  test("its title: the template's, and how many series", () => {
    expect(
      MonitorSeriesRollup.buildTitle({
        title: "Pod restarting",
        seriesCount: 4950,
      }),
    ).toBe("Pod restarting - 4950 more series");
  });

  test("a title too long for both: the template's is cut, the count kept, within what a title holds", () => {
    const title: string = MonitorSeriesRollup.buildTitle({
      title: "x".repeat(MaxRecordTitleLength),
      seriesCount: 4950,
    });

    expect(title.length).toBeLessThanOrEqual(MaxRecordTitleLength);
    expect(title.endsWith("... - 4950 more series")).toBe(true);
  });

  test("its description: the template's, how many and why, the first of them by name, and how many more", () => {
    const description: string = MonitorSeriesRollup.buildDescription({
      description: "A pod keeps restarting.",
      rolledUpSeries: seriesOf(4950),
      recordKind: "alert",
    });

    expect(description.startsWith("A pod keeps restarting.\n\n")).toBe(true);
    expect(description).toContain("**4950 more series**");
    expect(description).toContain(
      `An evaluation opens at most ${MAX_SERIES_RECORDS_PER_EVALUATION} alerts of this criteria at once, one for each series that meets it. This alert stands for the 4950 more series that met it, and resolves once none of them meets it any more.`,
    );

    const bullets: Array<string> = description
      .split("\n")
      .filter((line: string): boolean => {
        return line.startsWith("- ");
      });

    expect(bullets).toHaveLength(ROLLED_UP_SERIES_NAMED + 1);
    expect(bullets[0]).toContain("checkout-0");
    expect(bullets[ROLLED_UP_SERIES_NAMED - 1]).toContain(
      `checkout-${ROLLED_UP_SERIES_NAMED - 1}`,
    );
    expect(bullets[ROLLED_UP_SERIES_NAMED]).toBe(
      `- and ${4950 - ROLLED_UP_SERIES_NAMED} more`,
    );
  });

  test("an incident's says incident; a template with no description has the block alone", () => {
    const description: string = MonitorSeriesRollup.buildDescription({
      description: "  ",
      rolledUpSeries: seriesOf(3),
      recordKind: "incident",
    });

    expect(description.startsWith("**3 more series**")).toBe(true);
    expect(description).toContain("This incident stands for the 3 more");
    expect(description).not.toContain("and 0 more");
  });

  test("a name from the telemetry is placed as text; a series with no name is named by its fingerprint", () => {
    const description: string = MonitorSeriesRollup.buildDescription({
      description: "",
      rolledUpSeries: [
        {
          criteriaMetId: "c",
          fingerprint: "fp-a",
          labels: { "k8s.pod.name": "*bold* [link](https://evil.example)" },
          rootCause: "",
        },
        {
          criteriaMetId: "c",
          fingerprint: "fp-unnamed",
          labels: {},
          rootCause: "",
        },
      ],
      recordKind: "alert",
    });

    expect(description).not.toContain("[link](https://evil.example)");
    expect(description).not.toContain("- *bold*");
    expect(description).toContain("`fp-unnamed`");
  });

  test("its root cause: how many, and the first of them with its own", () => {
    expect(
      MonitorSeriesRollup.buildRootCause({
        rolledUpSeries: seriesOf(3),
        rootCause: "The evaluation's root cause",
      }),
    ).toBe(
      "3 more series met this criteria. The first of them, Pod: checkout-0:\n\ncheckout-0 restarted 4 times",
    );
  });

  test("the evaluation's root cause when the first has none of its own", () => {
    expect(
      MonitorSeriesRollup.buildRootCause({
        rolledUpSeries: [{ ...series(0), rootCause: "" }],
        rootCause: "Restarts above 3",
      }),
    ).toBe("1 more series met this criteria.\n\nRestarts above 3");
  });
});

describe("what reads a record's fingerprint takes one that stands for many series as about no one series", () => {
  const rollupFingerprint: string = MonitorSeriesRollup.newFingerprint();

  test("its fingerprint: the prefix, and an id of its own", () => {
    expect(
      rollupFingerprint.startsWith(
        MetricSeriesFingerprint.RollupFingerprintPrefix,
      ),
    ).toBe(true);
    expect(MonitorSeriesRollup.newFingerprint()).not.toBe(rollupFingerprint);
    expect(
      MetricSeriesFingerprint.isRollupFingerprint(
        MetricSeriesFingerprint.computeFingerprint({ host: "a" }),
      ),
    ).toBe(false);
    expect(
      MetricSeriesFingerprint.isRollupFingerprint(
        MetricSeriesFingerprint.WholeMonitorFingerprint,
      ),
    ).toBe(false);
    expect(MetricSeriesFingerprint.isRollupFingerprint(undefined)).toBe(false);
  });

  test("an evaluation's events about it are the whole monitor's", () => {
    expect(EvaluationEventSeries.of(rollupFingerprint)).toEqual({});
    expect(EvaluationEventSeries.of("fp-1")).toEqual({
      seriesFingerprint: "fp-1",
    });
  });

  test("it keeps the whole check, never one series' share of it", () => {
    const check: DataToProcess = {
      seriesBreakdown: [
        { fingerprint: "fp-1", labels: { host: "a" } },
        { fingerprint: "fp-2", labels: { host: "b" } },
      ],
    } as unknown as DataToProcess;

    expect(
      MonitorStoredCheck.scopeToSeries({
        check,
        seriesFingerprint: rollupFingerprint,
      }),
    ).toBe(check);
  });

  test("it keeps the evaluation's details, as a record of the whole monitor does", () => {
    expect(
      MonitorEvaluationDetailsCapture.describesRecord({
        monitorType: MonitorType.Metrics,
        seriesFingerprint: rollupFingerprint,
      }),
    ).toBe(true);
    expect(
      MonitorEvaluationDetailsCapture.describesRecord({
        monitorType: MonitorType.Metrics,
        seriesFingerprint: "fp-1",
      }),
    ).toBe(false);
  });

  test("resolved per series, it says none of the series it stood for meets its criteria any more", () => {
    const criteria: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    criteria.data!.id = "criteria-pod-restarting";
    criteria.data!.name = "Pod restarting";

    expect(
      PerSeriesResolutionRootCause.build({
        seriesLabels: undefined,
        createdCriteriaId: "criteria-pod-restarting",
        criteriaInstancesById: { "criteria-pod-restarting": criteria },
        seriesFingerprint: rollupFingerprint,
        rolledUpSeriesCount: 4950,
      }),
    ).toBe(
      'None of the 4950 series it stood for satisfies criteria "Pod restarting" any more.',
    );
  });
});
