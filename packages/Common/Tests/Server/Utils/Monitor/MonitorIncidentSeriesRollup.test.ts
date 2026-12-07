/*
 * The incident creation path pulls the native isolated-vm addon through its
 * template renderer. Nothing under test here touches the sandbox, and the
 * prebuilt binary cannot always dlopen in the test environment.
 */
jest.mock("isolated-vm", () => {
  return {};
});

jest.mock("../../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import NetworkDeviceOwnerUserService from "../../../../Server/Services/NetworkDeviceOwnerUserService";
import ProjectScopedReferenceValidator from "../../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import logger from "../../../../Server/Utils/Logger";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import { MONITOR_EVALUATION_LOCK_TIMEOUT_MS } from "../../../../Server/Utils/Monitor/MonitorEvaluationLock";
import MonitorIncident from "../../../../Server/Utils/Monitor/MonitorIncident";
import MonitorResourceContextUtil from "../../../../Server/Utils/Monitor/MonitorResourceContext";
import { MAX_SERIES_RECORDS_PER_EVALUATION } from "../../../../Server/Utils/Monitor/MonitorSeriesRollup";
import { SeriesResourcesOfEvaluation } from "../../../../Server/Utils/Monitor/SeriesResourceLinker";
import OwnerRuleAssignment from "../../../../Server/Utils/Rules/OwnerRuleAssignment";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorEvaluationSummary from "../../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import { PerSeriesCriteriaMatch } from "../../../../Types/Probe/ProbeApiIngestResponse";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import MetricSeriesFingerprint from "../../../../Utils/Metrics/MetricSeriesFingerprint";
import SeriesLabelDisplay from "../../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import { mockProjectStates } from "../../TestingUtils/Services/ProjectStatesHelper";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * AT MOST SO MANY INCIDENTS ONE EVALUATION OPENS FOR A CRITERIA'S SERIES,
 * AND ONE MORE THAT STANDS FOR THE REST (issue #12327).
 *
 * As for alerts (MonitorAlertSeriesRollup), for each incident template of a
 * criteria: the first MAX_SERIES_RECORDS_PER_EVALUATION series of an
 * evaluation that template opens an incident for open their own, and one
 * more incident from the template stands for the rest - until none of them
 * breaches any more.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SEVERITY_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

const CRITERIA_ID: string = "criteria-node-not-ready";
const CRITERIA_NAME: string = "Node not ready";
const PAGE_TEMPLATE_ID: string = "template-page";
const TICKET_TEMPLATE_ID: string = "template-ticket";

// What a create costs here: far less than the 20 to 30 statements of a real one.
const CREATE_LATENCY_MS: number = 2;

const dataToProcess: ProbeMonitorResponse = {
  projectId: PROJECT_ID,
  monitorId: MONITOR_ID,
  monitoredAt: new Date("2026-12-03T10:04:00.000Z"),
} as unknown as ProbeMonitorResponse;

function monitor(): Monitor {
  const model: Monitor = new Monitor();
  model._id = MONITOR_ID.toString();
  model.projectId = PROJECT_ID;
  model.monitorType = MonitorType.Metrics;
  model.name = "Nodes by name";
  return model;
}

// Two templates: each opens its own incidents, and its own one for the rest.
function criteriaInstance(): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data!.id = CRITERIA_ID;
  instance.data!.name = CRITERIA_NAME;
  instance.data!.createIncidents = true;
  instance.data!.incidents = [
    {
      id: PAGE_TEMPLATE_ID,
      title: "Node not ready",
      description: "A node stopped reporting ready.",
      incidentSeverityId: SEVERITY_ID,
      autoResolveIncident: true,
    },
    {
      id: TICKET_TEMPLATE_ID,
      title: "Node not ready (ticket)",
      description: "",
      incidentSeverityId: SEVERITY_ID,
      autoResolveIncident: true,
    },
  ];
  return instance;
}

function seriesMatch(index: number): PerSeriesCriteriaMatch {
  return {
    criteriaMetId: CRITERIA_ID,
    fingerprint: `fp-${index}`,
    labels: { "k8s.node.name": `node-${index}` },
    rootCause: `node-${index} is not ready`,
  };
}

function seriesOf(from: number, to: number): Array<PerSeriesCriteriaMatch> {
  const series: Array<PerSeriesCriteriaMatch> = [];

  for (let index: number = from; index < to; index++) {
    series.push(seriesMatch(index));
  }

  return series;
}

function fingerprintsOf(from: number, to: number): Array<string> {
  return seriesOf(from, to).map((match: PerSeriesCriteriaMatch): string => {
    return match.fingerprint;
  });
}

function isRollup(incident: Incident): boolean {
  return MetricSeriesFingerprint.isRollupFingerprint(
    incident.seriesFingerprint,
  );
}

function ofTemplate(
  incidents: Array<Incident>,
  templateId: string,
): Array<Incident> {
  return incidents.filter((incident: Incident): boolean => {
    return incident.createdIncidentTemplateId === templateId;
  });
}

function fingerprintsOfIncidents(incidents: Array<Incident>): Array<string> {
  return incidents
    .filter((incident: Incident): boolean => {
      return !isRollup(incident);
    })
    .map((incident: Incident): string => {
      return String(incident.seriesFingerprint);
    });
}

let created: Array<Incident>;
// The labels of the series whose resources were read before the pass.
let labelsReadBefore: Array<JSONObject>;

beforeEach(() => {
  mockProjectStates();
  created = [];
  labelsReadBefore = [];

  jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);
  jest
    .spyOn(ProjectScopedReferenceValidator, "isUsableInProject")
    .mockResolvedValue(true);
  jest
    .spyOn(MonitorResourceContextUtil, "resolveResourceContextForMonitor")
    .mockResolvedValue(MonitorResourceContextUtil.emptyContext());
  jest
    .spyOn(MonitorResourceContextUtil, "resolveLinkedResourcesForMonitor")
    .mockResolvedValue(MonitorResourceContextUtil.emptyContext());
  jest
    .spyOn(SeriesResourcesOfEvaluation.prototype, "resolve")
    .mockImplementation(
      async (seriesLabels: ReadonlyArray<JSONObject>): Promise<void> => {
        labelsReadBefore.push(...seriesLabels);
      },
    );
  jest
    .spyOn(SeriesResourcesOfEvaluation.prototype, "linkSeriesResourcesToModel")
    .mockResolvedValue(undefined);
  jest
    .spyOn(NetworkDeviceOwnerUserService, "getDeviceOwnersForMonitor")
    .mockResolvedValue({ ownerUserIds: [], ownerTeamIds: [] });
  jest
    .spyOn(IncidentService, "create")
    .mockImplementation(async (createBy: unknown): Promise<Incident> => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, CREATE_LATENCY_MS);
      });

      const incident: Incident = (createBy as { data: Incident }).data;
      incident._id = ObjectID.generate().toString();
      created.push(incident);
      return incident;
    });
  jest
    .spyOn(IncidentService, "addOwners")
    .mockResolvedValue(OwnerRuleAssignment.noOwnersAdded());
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function createPass(input: {
  series: Array<PerSeriesCriteriaMatch>;
  openIncidents?: Array<Incident> | undefined;
  summary?: MonitorEvaluationSummary | undefined;
  instance?: MonitorCriteriaInstance | undefined;
}): Promise<void> {
  await MonitorIncident.criteriaMetCreateIncidentsAndUpdateMonitorStatus({
    criteriaInstance: input.instance || criteriaInstance(),
    monitor: monitor(),
    dataToProcess: dataToProcess,
    rootCause: "Nodes are not ready",
    autoResolveCriteriaInstanceIdIncidentIdsDictionary: {},
    evaluationSummary: input.summary,
    openIncidents: input.openIncidents || [],
    matchesPerSeries: input.series,
    props: {},
  });
}

function openIncident(input: {
  templateId: string;
  fingerprint: string;
}): Incident {
  const incident: Incident = new Incident();
  incident._id = ObjectID.generate().toString();
  incident.createdCriteriaId = CRITERIA_ID;
  incident.createdIncidentTemplateId = input.templateId;
  incident.seriesFingerprint = input.fingerprint;
  return incident;
}

/*
 * A TEMPLATE THAT NAMES THE SERIES (#12730). The incident that stands for
 * the rest is rendered as if for the whole monitor, and kept a series'
 * placeholders as written - "{{k8s.node.name}} not ready - 10 more series" -
 * in its title, its description and its remediation notes. Now its title
 * says what they all met, and the rest what the template says of the first
 * of them.
 */
describe("the incident that stands for the rest, when its template names the series (#12730)", () => {
  function namingInstance(): MonitorCriteriaInstance {
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data!.id = CRITERIA_ID;
    instance.data!.name = CRITERIA_NAME;
    instance.data!.createIncidents = true;
    instance.data!.incidents = [
      {
        id: PAGE_TEMPLATE_ID,
        title: "{{k8s.node.name}} not ready",
        description: "{{k8s.node.name}} stopped reporting ready.",
        remediationNotes: "Drain {{k8s.node.name}} and read its kubelet's log.",
        incidentSeverityId: SEVERITY_ID,
        autoResolveIncident: true,
      },
    ];
    return instance;
  }

  it("says what they all met - its criteria's name - and how many; never a placeholder as written", async () => {
    await createPass({ series: seriesOf(0, 60), instance: namingInstance() });

    const rollup: Incident | undefined = created.find(isRollup);
    const ofOneSeries: Array<Incident> = created.filter(
      (incident: Incident): boolean => {
        return !isRollup(incident);
      },
    );

    // Each of the first 50 names its own node, as before.
    expect(ofOneSeries).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);
    expect(ofOneSeries[0]!.title).toBe("node-0 not ready");
    expect(ofOneSeries[0]!.remediationNotes).toBe(
      "Drain node-0 and read its kubelet's log.",
    );

    expect(rollup).toBeDefined();
    expect(rollup!.title).toBe(`${CRITERIA_NAME} - 10 more series`);

    const firstName: string = SeriesLabelDisplay.buildInlineSummary({
      "k8s.node.name": "node-50",
    });

    expect(rollup!.description).not.toContain("{{");
    expect(rollup!.description!.startsWith("**10 more series**")).toBe(true);
    expect(
      rollup!.description!.endsWith(
        `The first of them, ${firstName}:\n\nnode-50 stopped reporting ready.`,
      ),
    ).toBe(true);
    expect(rollup!.remediationNotes).toBe(
      `The first of them, ${firstName}:\n\nDrain node-50 and read its kubelet's log.`,
    );
  }, 120000);
});

describe("the incident create pass, over more breaching series than it opens incidents for at once", () => {
  /*
   * Given long enough for the pass as it was - an incident for every series - to
   * finish, and fail on what it opened rather than on the time it took.
   */
  it("REGRESSION (#12327): 5,000 breaching series open 50 incidents and one more for the other 4,950, for each template, within the lock's budget", async () => {
    const summary: MonitorEvaluationSummary = {
      evaluatedAt: new Date("2026-12-03T10:04:00.000Z"),
      criteriaResults: [],
      events: [],
    };

    const startedAt: number = Date.now();

    await createPass({ series: seriesOf(0, 5000), summary });

    const tookMs: number = Date.now() - startedAt;

    expect(IncidentService.create).toHaveBeenCalledTimes(
      2 * (MAX_SERIES_RECORDS_PER_EVALUATION + 1),
    );
    expect(tookMs).toBeLessThan(MONITOR_EVALUATION_LOCK_TIMEOUT_MS);

    for (const templateId of [PAGE_TEMPLATE_ID, TICKET_TEMPLATE_ID]) {
      const incidents: Array<Incident> = ofTemplate(created, templateId);

      expect(incidents).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION + 1);
      expect(fingerprintsOfIncidents(incidents)).toEqual(
        fingerprintsOf(0, MAX_SERIES_RECORDS_PER_EVALUATION),
      );

      const rollup: Incident = incidents[MAX_SERIES_RECORDS_PER_EVALUATION]!;
      expect(isRollup(rollup)).toBe(true);
      expect(rollup.rolledUpSeriesFingerprints).toEqual(
        fingerprintsOf(MAX_SERIES_RECORDS_PER_EVALUATION, 5000),
      );
      expect(rollup.createdCriteriaId).toBe(CRITERIA_ID);
      expect(rollup.description).toContain(
        `An evaluation opens at most ${MAX_SERIES_RECORDS_PER_EVALUATION} incidents of this criteria at once, one for each series that meets it. This incident stands for the 4950 more series that met it, and resolves once none of them meets it any more.`,
      );
      expect(rollup.rootCause).toContain("node-50 is not ready");
      expect(rollup.seriesLabels).toBeUndefined();
    }

    // Each template's own title, and how many series it stands for.
    expect(
      ofTemplate(created, PAGE_TEMPLATE_ID)[MAX_SERIES_RECORDS_PER_EVALUATION]!
        .title,
    ).toBe("Node not ready - 4950 more series");
    expect(
      ofTemplate(created, TICKET_TEMPLATE_ID)[
        MAX_SERIES_RECORDS_PER_EVALUATION
      ]!.title,
    ).toBe("Node not ready (ticket) - 4950 more series");
    // A template with no description: the series it stands for, alone.
    expect(
      ofTemplate(created, TICKET_TEMPLATE_ID)[
        MAX_SERIES_RECORDS_PER_EVALUATION
      ]!.description!.startsWith("**4950 more series**"),
    ).toBe(true);

    // The resources of only the series that open their own are read before the pass.
    expect(labelsReadBefore).toHaveLength(MAX_SERIES_RECORDS_PER_EVALUATION);

    expect(
      summary.events
        .filter((event: MonitorEvaluationSummary["events"][number]) => {
          return event.type === "incident-created";
        })
        .map((event: MonitorEvaluationSummary["events"][number]) => {
          return event.message;
        }),
    ).toContain(
      `Incident triggered from criteria "${CRITERIA_NAME}" for 4950 more series: an evaluation opens at most ${MAX_SERIES_RECORDS_PER_EVALUATION} incidents of a criteria at once, and this one stands for the rest.`,
    );
  }, 120000);

  it("the next evaluation opens nothing more for them; a series that starts to breach then opens its own, from each template", async () => {
    await createPass({ series: seriesOf(0, 5000) });

    const firstPass: Array<Incident> = [...created];
    created = [];

    const summary: MonitorEvaluationSummary = {
      evaluatedAt: new Date("2026-12-03T10:05:00.000Z"),
      criteriaResults: [],
      events: [],
    };

    await createPass({
      series: seriesOf(0, 5001),
      openIncidents: firstPass,
      summary,
    });

    expect(
      created.map((incident: Incident): string => {
        return `${String(incident.createdIncidentTemplateId)} ${String(
          incident.seriesFingerprint,
        )}`;
      }),
    ).toEqual([`${PAGE_TEMPLATE_ID} fp-5000`, `${TICKET_TEMPLATE_ID} fp-5000`]);

    // Each template's 4,950 are skipped for its own incident that stands for them.
    const skippedFor: Dictionary<number> = {};
    for (const event of summary.events) {
      if (event.type === "incident-skipped" && event.relatedIncidentId) {
        skippedFor[event.relatedIncidentId] =
          (skippedFor[event.relatedIncidentId] || 0) + 1;
      }
    }

    for (const templateId of [PAGE_TEMPLATE_ID, TICKET_TEMPLATE_ID]) {
      const rollup: Incident = ofTemplate(firstPass, templateId)[
        MAX_SERIES_RECORDS_PER_EVALUATION
      ]!;
      expect(skippedFor[rollup.id!.toString()]).toBe(4950);
    }
  });

  it("each template counts the series it opens: one with incidents already open opens its own further on", async () => {
    // The page template has an incident open for each of the first 30 series.
    const openIncidents: Array<Incident> = fingerprintsOf(0, 30).map(
      (fingerprint: string): Incident => {
        return openIncident({ templateId: PAGE_TEMPLATE_ID, fingerprint });
      },
    );

    await createPass({ series: seriesOf(0, 100), openIncidents });

    const page: Array<Incident> = ofTemplate(created, PAGE_TEMPLATE_ID);
    const ticket: Array<Incident> = ofTemplate(created, TICKET_TEMPLATE_ID);

    expect(fingerprintsOfIncidents(page)).toEqual(fingerprintsOf(30, 80));
    expect(
      page[MAX_SERIES_RECORDS_PER_EVALUATION]!.rolledUpSeriesFingerprints,
    ).toEqual(fingerprintsOf(80, 100));

    expect(fingerprintsOfIncidents(ticket)).toEqual(fingerprintsOf(0, 50));
    expect(
      ticket[MAX_SERIES_RECORDS_PER_EVALUATION]!.rolledUpSeriesFingerprints,
    ).toEqual(fingerprintsOf(50, 100));

    // Read before the pass: every series one template or the other opens its own for.
    expect(labelsReadBefore).toHaveLength(80);
  });

  it(`up to ${MAX_SERIES_RECORDS_PER_EVALUATION} series to open, as before: each its own incident, and nothing more`, async () => {
    await createPass({
      series: seriesOf(0, MAX_SERIES_RECORDS_PER_EVALUATION),
    });

    expect(created).toHaveLength(2 * MAX_SERIES_RECORDS_PER_EVALUATION);
    expect(created.some(isRollup)).toBe(false);
    expect(
      created.every((incident: Incident): boolean => {
        return incident.rolledUpSeriesFingerprints === undefined;
      }),
    ).toBe(true);
  });

  it("a template's incident that stands for a series does not hold back the other template's", async () => {
    const rollup: Incident = openIncident({
      templateId: PAGE_TEMPLATE_ID,
      fingerprint: `${MetricSeriesFingerprint.RollupFingerprintPrefix}0001`,
    });
    rollup.rolledUpSeriesFingerprints = ["fp-1"];

    await createPass({ series: seriesOf(1, 2), openIncidents: [rollup] });

    expect(
      created.map((incident: Incident): string => {
        return String(incident.createdIncidentTemplateId);
      }),
    ).toEqual([TICKET_TEMPLATE_ID]);
  });
});

describe("the incident that stands for the rest, resolved", () => {
  const ROLLUP_ID: string = "00000000-0000-4000-8000-000000000001";

  let openIncidents: Array<Incident>;
  let resolved: Array<{ incident: Incident; rootCause: string }>;
  let updates: Array<{ id: string; data: JSONObject }>;

  function rollupIncident(rolledUp: Array<string>): Incident {
    const incident: Incident = openIncident({
      templateId: PAGE_TEMPLATE_ID,
      fingerprint: `${MetricSeriesFingerprint.RollupFingerprintPrefix}0001`,
    });
    incident._id = ROLLUP_ID;
    incident.projectId = PROJECT_ID;
    incident.title = "Node not ready - 3 more series";
    incident.rolledUpSeriesFingerprints = rolledUp;
    return incident;
  }

  beforeEach(() => {
    openIncidents = [];
    resolved = [];
    updates = [];

    jest.spyOn(IncidentService, "findBy").mockImplementation(async () => {
      return openIncidents as never;
    });
    jest
      .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
      .mockResolvedValue([ObjectID.generate()] as never);
    jest
      .spyOn(
        MonitorIncident as unknown as {
          resolveOpenIncident: (input: {
            openIncident: Incident;
            rootCause: string;
          }) => Promise<void>;
        },
        "resolveOpenIncident",
      )
      .mockImplementation(
        async (input: { openIncident: Incident; rootCause: string }) => {
          resolved.push({
            incident: input.openIncident,
            rootCause: input.rootCause,
          });
        },
      );
    jest
      .spyOn(IncidentService, "updateOneById")
      .mockImplementation(async (updateBy: unknown): Promise<never> => {
        const update: { id: ObjectID; data: JSONObject } = updateBy as {
          id: ObjectID;
          data: JSONObject;
        };
        updates.push({ id: update.id.toString(), data: update.data });
        return undefined as never;
      });
  });

  it("by absence: stays open while any of its series breaches, and resolves when none does", async () => {
    openIncidents = [rollupIncident(["fp-50", "fp-51", "fp-52"])];

    const evaluate: (
      breaching: Array<string>,
    ) => Promise<Array<Incident>> = async (
      breaching: Array<string>,
    ): Promise<Array<Incident>> => {
      return await MonitorIncident.checkOpenIncidentsAndCloseIfResolved({
        projectId: PROJECT_ID,
        monitorId: MONITOR_ID,
        autoResolveCriteriaInstanceIdIncidentIdsDictionary: {
          [CRITERIA_ID]: [PAGE_TEMPLATE_ID],
        },
        rootCause: "Nodes are not ready",
        criteriaInstance: criteriaInstance(),
        dataToProcess: dataToProcess,
        breachingSeriesFingerprints: new Set<string>(breaching),
        breachingSeriesFingerprintsByCriteriaId: {
          [CRITERIA_ID]: new Set<string>(breaching),
        },
        criteriaInstancesById: { [CRITERIA_ID]: criteriaInstance() },
      });
    };

    expect(await evaluate(["fp-0", "fp-50"])).toHaveLength(1);
    expect(resolved).toEqual([]);

    expect(await evaluate(["fp-0"])).toEqual([]);
    expect(resolved).toHaveLength(1);
    expect(resolved[0]!.rootCause).toBe(
      `None of the 3 series it stood for satisfies criteria "${CRITERIA_NAME}" any more.`,
    );
    expect(updates).toEqual([]);
  });

  it("where series are resolved only when something says so: stands for fewer as they are reported recovered, and resolves with the last", async () => {
    const report: (recovered: Array<string>) => Promise<void> = async (
      recovered: Array<string>,
    ): Promise<void> => {
      await MonitorIncident.resolveSeriesIncidentsByFingerprint({
        monitor: monitor(),
        fingerprints: recovered,
        rootCause: "Incoming request reported this key as resolved.",
        dataToProcess: {} as DataToProcess,
        autoResolveCriteriaInstanceIdIncidentIdsDictionary: {
          [CRITERIA_ID]: [PAGE_TEMPLATE_ID],
        },
      });
    };

    openIncidents = [rollupIncident(["fp-50", "fp-51", "fp-52"])];

    await report(["fp-52"]);

    expect(updates).toEqual([
      {
        id: ROLLUP_ID,
        data: { rolledUpSeriesFingerprints: ["fp-50", "fp-51"] },
      },
    ]);
    expect(resolved).toEqual([]);

    openIncidents = [rollupIncident(["fp-50", "fp-51"])];
    updates = [];

    // Naming none of its series - nor its own fingerprint, which is no series'.
    await report([
      "fp-9",
      `${MetricSeriesFingerprint.RollupFingerprintPrefix}0001`,
    ]);

    expect(updates).toEqual([]);
    expect(resolved).toEqual([]);

    await report(["fp-50", "fp-51"]);

    expect(updates).toEqual([]);
    expect(resolved).toHaveLength(1);
    expect(resolved[0]!.incident.id!.toString()).toBe(ROLLUP_ID);
  });
});
