import MonitorMetricType from "../../../Types/Monitor/MonitorMetricType";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import MonitorOverviewFamilyUtil, {
  MonitorOverviewFamily,
  MonitorOverviewLayout,
  MonitorOverviewSetupKind,
} from "../../../Utils/Monitor/MonitorOverviewFamily";
import MonitorTypeFamily, {
  MonitorOverviewFamily as FamilyOfItsOwn,
} from "../../../Utils/Monitor/MonitorTypeFamily";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The monitor overview decides everything type-specific through the family
 * a type belongs to. These pin the mapping against the helpers the rest of
 * the product already uses, so a type cannot quietly land in the wrong
 * family (and, say, lose its Probes card).
 */

const ALL_TYPES: Array<MonitorType> = Object.values(MonitorType);

const typesInFamily: (family: MonitorOverviewFamily) => Array<MonitorType> = (
  family: MonitorOverviewFamily,
): Array<MonitorType> => {
  return ALL_TYPES.filter((type: MonitorType) => {
    return MonitorOverviewFamilyUtil.getFamily(type) === family;
  });
};

describe("MonitorOverviewFamilyUtil.getFamily", () => {
  it.each(ALL_TYPES)("%s maps to a family", (type: MonitorType) => {
    expect(Object.values(MonitorOverviewFamily)).toContain(
      MonitorOverviewFamilyUtil.getFamily(type),
    );
  });

  it("covers all 41 monitor types", () => {
    expect(ALL_TYPES).toHaveLength(41);
  });

  it("ProbeCheck matches isProbableMonitor exactly", () => {
    const probeCheck: Array<MonitorType> = typesInFamily(
      MonitorOverviewFamily.ProbeCheck,
    );
    const probable: Array<MonitorType> = ALL_TYPES.filter(
      (type: MonitorType) => {
        return MonitorTypeHelper.isProbableMonitor(type);
      },
    );

    expect([...probeCheck].sort()).toEqual([...probable].sort());
  });

  it("TelemetrySignal plus Infrastructure match isTelemetryMonitor exactly", () => {
    const evaluated: Array<MonitorType> = [
      ...typesInFamily(MonitorOverviewFamily.TelemetrySignal),
      ...typesInFamily(MonitorOverviewFamily.Infrastructure),
    ];
    const telemetry: Array<MonitorType> = ALL_TYPES.filter(
      (type: MonitorType) => {
        return MonitorTypeHelper.isTelemetryMonitor(type);
      },
    );

    expect([...evaluated].sort()).toEqual([...telemetry].sort());
  });

  it("Manual matches isManualMonitor", () => {
    expect(typesInFamily(MonitorOverviewFamily.Manual)).toEqual(
      ALL_TYPES.filter((type: MonitorType) => {
        return MonitorTypeHelper.isManualMonitor(type);
      }),
    );
  });

  it("family sizes are 15/3/1/7/12/1/1/1", () => {
    expect({
      probeCheck: typesInFamily(MonitorOverviewFamily.ProbeCheck).length,
      heartbeat: typesInFamily(MonitorOverviewFamily.Heartbeat).length,
      agent: typesInFamily(MonitorOverviewFamily.Agent).length,
      telemetry: typesInFamily(MonitorOverviewFamily.TelemetrySignal).length,
      infrastructure: typesInFamily(MonitorOverviewFamily.Infrastructure)
        .length,
      networkDevice: typesInFamily(MonitorOverviewFamily.NetworkDevice).length,
      probeStatus: typesInFamily(MonitorOverviewFamily.ProbeStatus).length,
      manual: typesInFamily(MonitorOverviewFamily.Manual).length,
    }).toEqual({
      probeCheck: 15,
      heartbeat: 3,
      agent: 1,
      telemetry: 7,
      infrastructure: 12,
      networkDevice: 1,
      probeStatus: 1,
      manual: 1,
    });
  });

  /*
   * A Probe Status monitor watches probes but is not run by one: it is
   * judged by the server from the probes' connection status, so it is
   * neither a probe check (no probes to run on, no Probes card) nor a
   * telemetry monitor (it reads no telemetry).
   */
  it("Probe Status has a family of its own", () => {
    expect(typesInFamily(MonitorOverviewFamily.ProbeStatus)).toEqual([
      MonitorType.ProbeStatus,
    ]);
    expect(MonitorTypeHelper.isProbableMonitor(MonitorType.ProbeStatus)).toBe(
      false,
    );
    expect(MonitorTypeHelper.isTelemetryMonitor(MonitorType.ProbeStatus)).toBe(
      false,
    );
  });

  it("puts the push types, the agent and network devices in their own families", () => {
    expect(typesInFamily(MonitorOverviewFamily.Heartbeat).sort()).toEqual(
      [
        MonitorType.IncomingEmail,
        MonitorType.IncomingRequest,
        MonitorType.CronJob,
      ].sort(),
    );
    expect(typesInFamily(MonitorOverviewFamily.Agent)).toEqual([
      MonitorType.Server,
    ]);
    expect(typesInFamily(MonitorOverviewFamily.NetworkDevice)).toEqual([
      MonitorType.NetworkDevice,
    ]);
    expect(typesInFamily(MonitorOverviewFamily.TelemetrySignal).sort()).toEqual(
      [
        MonitorType.Logs,
        MonitorType.Metrics,
        MonitorType.Traces,
        MonitorType.Exceptions,
        MonitorType.Profiles,
        MonitorType.SecurityEvents,
        MonitorType.Llm,
      ].sort(),
    );
  });

  it("an AI / LLM monitor gets the telemetry overview, with no signal preview", () => {
    expect(MonitorOverviewFamilyUtil.getFamily(MonitorType.Llm)).toBe(
      MonitorOverviewFamily.TelemetrySignal,
    );
  });

  it("XCP-ng pools get the infrastructure overview, like Proxmox clusters", () => {
    expect(MonitorOverviewFamilyUtil.getFamily(MonitorType.XcpNg)).toBe(
      MonitorOverviewFamily.Infrastructure,
    );
    expect(MonitorOverviewFamilyUtil.getFamily(MonitorType.XcpNg)).toBe(
      MonitorOverviewFamilyUtil.getFamily(MonitorType.Proxmox),
    );
  });

  it("storage arrays get the infrastructure overview, like Ceph clusters", () => {
    expect(MonitorOverviewFamilyUtil.getFamily(MonitorType.StorageArray)).toBe(
      MonitorOverviewFamily.Infrastructure,
    );
    expect(MonitorOverviewFamilyUtil.getFamily(MonitorType.StorageArray)).toBe(
      MonitorOverviewFamilyUtil.getFamily(MonitorType.Ceph),
    );
  });

  it("refuses a value that is not a monitor type", () => {
    expect(() => {
      MonitorOverviewFamilyUtil.getFamily("Carrier Pigeon" as MonitorType);
    }).toThrow("has no overview family");
  });
});

/*
 * The rule for a first check that is overdue reads a monitor's family, and
 * a public dashboard's Monitor List widget draws its rows by that rule
 * before the page draws. Read from this module, the family brought the
 * layout's every monitor type's metrics and the database metric catalog
 * into that first load (packages/Common/Scripts/first-load-budgets.js,
 * PublicDashboardFirstLoadBuild.test.ts), so it is a module of its own.
 */
describe("the family, a module of its own (MonitorTypeFamily)", () => {
  it("is the family the overview lays out by, for every monitor type", () => {
    expect(MonitorOverviewFamily).toBe(FamilyOfItsOwn);

    for (const type of ALL_TYPES) {
      expect({ type, family: MonitorTypeFamily.getFamily(type) }).toEqual({
        type,
        family: MonitorOverviewFamilyUtil.getFamily(type),
      });
    }
  });

  it("refuses a value that is not a monitor type", () => {
    expect(() => {
      MonitorTypeFamily.getFamily("Carrier Pigeon" as MonitorType);
    }).toThrow("has no overview family");
  });

  it("imports the monitor types alone, not their metrics or the database metric catalog", () => {
    const source: string = fs.readFileSync(
      path.resolve(__dirname, "../../../Utils/Monitor/MonitorTypeFamily.ts"),
      "utf8",
    );

    // `from "x"`, a bare `import "x"`, `import("x")` and `require("x")`.
    expect(
      Array.from(
        source.matchAll(
          /(?:\bfrom\s+|\bimport\s*\(?\s*|\brequire\(\s*)"([^"]+)"/g,
        ),
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ).sort(),
    ).toEqual([
      "../../Types/Exception/BadDataException",
      "../../Types/Monitor/MonitorType",
    ]);
  });
});

describe("MonitorOverviewFamilyUtil.getLayout", () => {
  it("response metric is ResponseTime for API and ExecutionTime for SyntheticMonitor and CustomJavaScriptCode and null outside ProbeCheck", () => {
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.API).responseTimeMetric,
    ).toBe(MonitorMetricType.ResponseTime);
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.Ping).responseTimeMetric,
    ).toBe(MonitorMetricType.ResponseTime);
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.SyntheticMonitor)
        .responseTimeMetric,
    ).toBe(MonitorMetricType.ExecutionTime);
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.CustomJavaScriptCode)
        .responseTimeMetric,
    ).toBe(MonitorMetricType.ExecutionTime);

    for (const type of ALL_TYPES) {
      const layout: MonitorOverviewLayout =
        MonitorOverviewFamilyUtil.getLayout(type);

      if (layout.family === MonitorOverviewFamily.ProbeCheck) {
        // Every probe check writes a response or run time series.
        expect(layout.responseTimeMetric).not.toBeNull();
      } else {
        /*
         * The Server agent and network devices write ResponseTime too, but
         * the overview's chart is for probe checks only.
         */
        expect(layout.responseTimeMetric).toBeNull();
      }
    }
  });

  it("previews only for Logs, Traces, SecurityEvents", () => {
    const withPreview: Array<[MonitorType, string | null]> = ALL_TYPES.map(
      (type: MonitorType): [MonitorType, string | null] => {
        return [
          type,
          MonitorOverviewFamilyUtil.getLayout(type).telemetryPreview,
        ];
      },
    ).filter((entry: [MonitorType, string | null]) => {
      return entry[1] !== null;
    });

    expect(withPreview.sort()).toEqual(
      [
        [MonitorType.Logs, "Logs"],
        [MonitorType.Traces, "Traces"],
        [MonitorType.SecurityEvents, "SecurityEvents"],
      ].sort(),
    );
  });

  /*
   * Issue #5759: a Proxmox monitor's overview charted nothing at all, and a
   * Metrics monitor's had a preview below its summary. Every metric-backed
   * monitor charts what it checks, first.
   */
  it("charts the metrics of every metric-backed monitor, and only theirs", () => {
    const withCharts: Array<MonitorType> = ALL_TYPES.filter(
      (type: MonitorType): boolean => {
        return MonitorOverviewFamilyUtil.getLayout(type).metricCharts;
      },
    );

    expect(withCharts.sort()).toEqual(
      MonitorTypeHelper.getMetricBackedMonitorTypes().sort(),
    );
    expect(MonitorOverviewFamilyUtil.getLayout(MonitorType.Proxmox)).toEqual(
      expect.objectContaining({
        family: MonitorOverviewFamily.Infrastructure,
        metricCharts: true,
        telemetryPreview: null,
      }),
    );
    expect(MonitorOverviewFamilyUtil.getLayout(MonitorType.Metrics)).toEqual(
      expect.objectContaining({ metricCharts: true, telemetryPreview: null }),
    );
  });

  it("Manual has no summary and no evaluation", () => {
    const layout: MonitorOverviewLayout = MonitorOverviewFamilyUtil.getLayout(
      MonitorType.Manual,
    );

    expect(layout.summaryDescription).toBeNull();
    expect(layout.evaluationPolicy).toBe("None");
  });

  it("evaluation policy is per probe for probe checks and latest for the rest", () => {
    for (const type of ALL_TYPES) {
      const layout: MonitorOverviewLayout =
        MonitorOverviewFamilyUtil.getLayout(type);

      if (layout.family === MonitorOverviewFamily.ProbeCheck) {
        expect(layout.evaluationPolicy).toBe("PerProbe");
      } else if (layout.family === MonitorOverviewFamily.Manual) {
        expect(layout.evaluationPolicy).toBe("None");
      } else {
        expect(layout.evaluationPolicy).toBe("Latest");
      }
    }
  });

  it("setup kind per push type", () => {
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.IncomingRequest)
        .setupKind,
    ).toBe(MonitorOverviewSetupKind.HeartbeatUrl);
    // A Cron Job pings the same heartbeat URL, with /start, /success or /fail.
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.CronJob).setupKind,
    ).toBe(MonitorOverviewSetupKind.HeartbeatUrl);
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.IncomingEmail).setupKind,
    ).toBe(MonitorOverviewSetupKind.InboundEmail);
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.Server).setupKind,
    ).toBe(MonitorOverviewSetupKind.ServerAgent);

    const withSetup: Array<MonitorType> = ALL_TYPES.filter(
      (type: MonitorType) => {
        return MonitorOverviewFamilyUtil.getLayout(type).setupKind !== null;
      },
    );

    expect(withSetup).toHaveLength(4);
  });

  it("side card per family", () => {
    const expected: Record<MonitorOverviewFamily, string | null> = {
      [MonitorOverviewFamily.ProbeCheck]: "probes",
      [MonitorOverviewFamily.Heartbeat]: "connection",
      [MonitorOverviewFamily.Agent]: "connection",
      [MonitorOverviewFamily.TelemetrySignal]: null,
      [MonitorOverviewFamily.Infrastructure]: null,
      [MonitorOverviewFamily.NetworkDevice]: null,
      [MonitorOverviewFamily.ProbeStatus]: null,
      [MonitorOverviewFamily.Manual]: "manual",
    };

    for (const type of ALL_TYPES) {
      const layout: MonitorOverviewLayout =
        MonitorOverviewFamilyUtil.getLayout(type);

      expect(layout.sideCard).toBe(expected[layout.family]);
    }
  });

  it("summary copy per family", () => {
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.Website)
        .summaryDescription,
    ).toBe("What each probe saw on its most recent check.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.IncomingRequest)
        .summaryDescription,
    ).toBe("The most recent request and how the criteria judged it.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.IncomingEmail)
        .summaryDescription,
    ).toBe("The most recent email and how the criteria judged it.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.Server)
        .summaryDescription,
    ).toBe("What the agent sent in its most recent report.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.Logs).summaryDescription,
    ).toBe("How the criteria judged the data on the most recent evaluation.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.Kubernetes)
        .summaryDescription,
    ).toBe("How the criteria judged the data on the most recent evaluation.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.NetworkDevice)
        .summaryDescription,
    ).toBe("How this monitor is evaluated.");
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.ProbeStatus)
        .summaryDescription,
    ).toBe(
      "Each probe this monitor watches, as the latest evaluation found it.",
    );
  });

  it("Probe Status: the latest evaluation, no chart, no preview, no setup", () => {
    expect(
      MonitorOverviewFamilyUtil.getLayout(MonitorType.ProbeStatus),
    ).toEqual(
      expect.objectContaining({
        family: MonitorOverviewFamily.ProbeStatus,
        responseTimeMetric: null,
        telemetryPreview: null,
        evaluationPolicy: "Latest",
        setupKind: null,
        sideCard: null,
      }),
    );
  });
});
