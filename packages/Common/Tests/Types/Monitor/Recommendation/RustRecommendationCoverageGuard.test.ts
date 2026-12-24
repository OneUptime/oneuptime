import { JSONObject, ObjectType } from "../../../../Types/JSON";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import FleetAlertPolicyBuilder from "../../../../Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import { getCloudFleetBaselineRecommendations } from "../../../../Types/Monitor/Recommendation/FleetBaselineRecommendations";
import {
  MonitorRecommendationCoverageQuestion,
  getCoverageQuestions,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCoverageQuestions";
import MonitorRecommendationCreateUtil from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCreateUtil";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationNotificationMode,
  MonitorRecommendationResourceType,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import MonitorRecommendationUtil, {
  MonitorRecommendationFingerprint,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationUtil";
import ObjectID from "../../../../Types/ObjectID";
import { getRepresentativeRecommendations } from "./RepresentativeRecommendations";
import {
  OtherStep,
  RecommendedMonitor,
  RecommendedMonitors,
  asSent,
  readRecommendedMonitors,
  stepsAsSent,
  writeRecommendedMonitors,
} from "./RustRecommendedMonitors";
import { describe, expect, test } from "@jest/globals";

/*
 * THE RUST SERVER KNOWS THE MONITORS THAT RECOMMENDATIONS MAKE.
 *
 * A page asks which recommended monitors a project has already
 * (POST /monitor/recommendation-coverage) with the fingerprints
 * MonitorRecommendationUtil writes, and Rust's server writes the fingerprint
 * of each monitor's steps itself (ou_model_hooks::monitor_fingerprint). A
 * text the two write differently is an alert that is offered again although
 * it exists, and that pages twice once it is enabled again.
 *
 * So Rust's tests read what the code here writes, from
 * recommended_monitors.json.gz: every recommendation of every resource type
 * and every baseline alert of a fleet, with the monitor the Dashboard makes
 * from it and the fingerprints it asks about; and steps written by hand, for
 * what no recommendation has. This holds the file to what the code writes
 * now. When it does not, run this once with UPDATE_RUST_RECOMMENDED_MONITORS=1
 * and then Rust's tests: cargo test -p ou-domain-core recommendation_coverage.
 */

const ONLINE: ObjectID = new ObjectID("10000000-0000-4000-8000-000000000001");
const OFFLINE: ObjectID = new ObjectID("10000000-0000-4000-8000-000000000002");
// What a project's settings give every recommended monitor.
const PROJECT_ARGS: Omit<
  MonitorRecommendationArgs,
  "resourceIdentifier" | "monitorName"
> = {
  onlineMonitorStatusId: ONLINE,
  offlineMonitorStatusId: OFFLINE,
  defaultIncidentSeverityId: new ObjectID(
    "10000000-0000-4000-8000-000000000003",
  ),
  defaultAlertSeverityId: new ObjectID("10000000-0000-4000-8000-000000000004"),
};

function getRecommendedMonitors(
  resourceType: MonitorRecommendationResourceType,
): Array<RecommendedMonitor> {
  const recommendations: Array<MonitorRecommendation> =
    getRepresentativeRecommendations(resourceType);
  const args: MonitorRecommendationArgs = {
    ...PROJECT_ARGS,
    // Quotes and letters that JSON may write in more than one way.
    resourceIdentifier: `${resourceType} "Zürich\\1"`,
    monitorName: resourceType,
  };

  return getCoverageQuestions({ recommendations, args }).map(
    (question: MonitorRecommendationCoverageQuestion): RecommendedMonitor => {
      const recommendation: MonitorRecommendation = recommendations.find(
        (candidate: MonitorRecommendation): boolean => {
          return candidate.recommendationId === question.key;
        },
      )!;

      return {
        ...question,
        monitorSteps: stepsAsSent(
          MonitorRecommendationCreateUtil.buildMonitor({
            recommendation,
            args,
            resourceDisplayName: args.monitorName,
            defaultMonitorStatusId: ONLINE,
            notificationSettings: {},
          }),
        ),
        earlierSteps: (
          recommendation.getEquivalentMonitorSteps?.(args) || []
        ).map((step: MonitorStep): JSONObject => {
          return asSent(step.toJSON());
        }),
      };
    },
  );
}

/*
 * The rules for a whole fleet that the Connect windows and the lists offer,
 * those of every database engine and storage platform.
 */
function getBaselineMonitors(
  resourceType: MonitorRecommendationResourceType,
): Array<RecommendedMonitor> {
  const recommendations: Array<MonitorRecommendation> =
    resourceType === MonitorRecommendationResourceType.CloudResource
      ? getCloudFleetBaselineRecommendations()
      : FleetAlertPolicyBuilder.selectBaselineRecommendations({
          resourceType,
          catalogRecommendations:
            getRepresentativeRecommendations(resourceType),
        });

  return recommendations.map(
    (recommendation: MonitorRecommendation): RecommendedMonitor => {
      return {
        key: `fleet ${recommendation.recommendationId}`,
        monitorType: recommendation.monitorType,
        fingerprints: [
          FleetAlertPolicyBuilder.getFleetSerializedFingerprint({
            recommendation,
            args: PROJECT_ARGS,
          })!,
        ],
        monitorSteps: stepsAsSent(
          FleetAlertPolicyBuilder.buildFleetMonitor({
            recommendation,
            args: PROJECT_ARGS,
            defaultMonitorStatusId: ONLINE,
            // What the panel's one click asks for (FleetBaselineAlertsUtil).
            notificationSettings: {
              notificationMode: MonitorRecommendationNotificationMode.Alert,
            },
          }),
        ),
        earlierSteps: [],
      };
    },
  );
}

function stepOf(
  settings: JSONObject,
  filters: Array<JSONObject> = [],
): JSONObject {
  return {
    _type: ObjectType.MonitorStep,
    value: {
      id: "step",
      monitorCriteria: {
        _type: ObjectType.MonitorCriteria,
        value: {
          monitorCriteriaInstanceArray: [
            {
              _type: ObjectType.MonitorCriteriaInstance,
              value: {
                id: "criteria",
                name: "Down",
                filterCondition: "Any",
                filters,
                incidents: [],
                alerts: [],
              },
            },
          ],
        },
      },
      ...settings,
    },
  };
}

function queryOf(
  variable: string,
  metricName: string,
  attributes?: JSONObject,
  groupByAttributeKeys?: Array<string>,
): JSONObject {
  return {
    metricAliasData: { metricVariable: variable },
    metricQueryData: {
      filterData: { metricName, ...(attributes ? { attributes } : {}) },
      ...(groupByAttributeKeys ? { groupByAttributeKeys } : {}),
    },
  };
}

// Steps as somebody may write them through the API, and what each tells apart.
const OTHER_STEPS: ReadonlyArray<[string, JSONObject]> = [
  [
    "a kind that is never recommended",
    stepOf({ requestType: "GET", customCode: "return 1;" }),
  ],
  [
    "the first kind of two, and one that is empty",
    stepOf({
      metricMonitor: { metricViewConfig: { queryConfigs: [] } },
      dockerMonitor: { hostIdentifier: "docker-1" },
      hostMonitor: null,
    }),
  ],
  [
    "metrics of the whole project, with no window",
    stepOf({
      metricMonitor: {
        metricViewConfig: {
          queryConfigs: [
            queryOf("b", "system.memory.usage", {}, ["region", " host.name "]),
            queryOf("a", "system.cpu.time", { state: "idle" }, [
              "host.name",
              " ",
            ]),
            queryOf("", ""),
          ],
          formulaConfigs: [
            { metricFormulaData: { metricFormula: "b / a" } },
            { metricFormulaData: { metricFormula: "" } },
            { metricFormulaData: { metricFormula: "a * 100" } },
          ],
        },
        aggregatesWholeWindow: true,
        judgeLatestReading: "true",
      },
    }),
  ],
  [
    "metrics in capitals, as an exporter writes them and a script captures them",
    stepOf({
      metricMonitor: {
        rollingTime: "Past 5 Minutes",
        metricViewConfig: {
          queryConfigs: [
            queryOf("a", "MyShop.Orders.Failed"),
            queryOf("b", "custom.monitor.checkoutLatency"),
          ],
          formulaConfigs: [],
        },
      },
    }),
  ],
  [
    "metrics without queries",
    stepOf({ metricMonitor: { rollingTime: "Past 5 Minutes" } }),
  ],
  [
    "filters on values of every type, in JavaScript's order of texts",
    stepOf({
      metricMonitor: {
        rollingTime: "Past 5 Minutes",
        judgeLatestReading: true,
        metricViewConfig: {
          queryConfigs: [
            queryOf("a", "http.server.duration", {
              "～": "full width",
              "😀": "emoji",
              é: "accent",
              Zone: "eu",
              port: 8080,
              ratio: 0.5,
              secure: true,
              missing: null,
              route: { _type: ObjectType.Search, value: "/check" },
              method: { _type: ObjectType.Includes, value: ["GET", "PUT"] },
              plain: { nested: "object" },
            }),
          ],
          formulaConfigs: [],
        },
      },
    }),
  ],
  [
    "several services",
    stepOf({
      metricMonitor: {
        rollingTime: "Past 5 Minutes",
        telemetryServiceIds: [
          { _type: ObjectType.ObjectID, value: OFFLINE.toString() },
          { _type: ObjectType.ObjectID, value: ONLINE.toString() },
        ],
        metricViewConfig: {
          queryConfigs: [queryOf("a", "jvm.memory.used", {}, ["pool"])],
          formulaConfigs: [],
        },
      },
    }),
  ],
  [
    "two databases, a cloud resource and a filter that names none",
    stepOf({
      metricMonitor: {
        rollingTime: "Past 5 Minutes",
        metricViewConfig: {
          queryConfigs: [
            queryOf("a", "db.size", { "oneuptime.database.server.id": " b " }),
            queryOf("b", "db.size", {
              "oneuptime.database.server.id": "a",
              "oneuptime.data.store.id": "",
            }),
            {
              ...queryOf("c", "db.size"),
              eventScope: { cloudResourceId: "cloud-1" },
            },
          ],
          formulaConfigs: [],
        },
      },
    }),
  ],
  [
    "a cloud resource alone",
    stepOf({
      metricMonitor: {
        rollingTime: "Past 5 Minutes",
        metricViewConfig: {
          queryConfigs: [
            {
              ...queryOf("a", "CPUUtilization"),
              eventScope: { cloudResourceId: " cloud-1 " },
            },
          ],
          formulaConfigs: [],
        },
      },
    }),
  ],
  [
    "conditions with and without a value and a metric",
    stepOf(
      {
        hostMonitor: {
          hostIdentifier: "web-1",
          rollingTime: "Past 10 Minutes",
          metricViewConfig: {
            queryConfigs: [queryOf("cpu", "system.cpu.utilization")],
            formulaConfigs: [],
          },
        },
      },
      [
        {
          checkOn: "Metric Value",
          filterType: "Greater Than",
          value: 90.5,
          metricMonitorOptions: {
            metricAlias: "cpu",
            metricAggregationType: "Average",
          },
        },
        { checkOn: "Metric Value", filterType: "Equal To", value: "0" },
        { checkOn: "Metric Value", filterType: "No Data" },
      ],
    ),
  ],
  [
    "spans counted by more keys than are kept",
    stepOf({
      traceMonitor: {
        attributes: { "http.route": "/pay", "http.method": "POST" },
        spanStatuses: [2, 0],
        spanName: "POST /pay",
        entityKeys: ["service|b", "service|a"],
        telemetryServiceIds: [ONLINE.toString()],
        lastXSecondsOfSpans: 300,
        groupByAttributes: [
          " z ",
          "z",
          "",
          "__proto__",
          "x".repeat(257),
          "y".repeat(256),
          7,
          "k1",
          "k2",
          "k3",
          "k4",
          "k5",
          "k6",
          "k7",
          "k8",
          "k9",
        ],
      },
    }),
  ],
  [
    "every span",
    stepOf({ traceMonitor: { lastXSecondsOfSpans: 60, spanName: "" } }),
  ],
  [
    "exceptions of some types and environments",
    stepOf({
      exceptionMonitor: {
        telemetryServiceIds: [],
        exceptionTypes: ["TypeError", "Error"],
        excludedExceptionTypes: [" ANR ", "ANR", "", "Abort"],
        environments: [" production ", "production", "eu", ""],
        message: "timed out",
        entityKeys: [],
        includeResolved: true,
        includeArchived: false,
        unhandledOnly: " TRUE ",
        lastXSecondsOfExceptions: 900,
      },
    }),
  ],
  [
    "exceptions of one environment, written without a list",
    stepOf({
      exceptionMonitor: {
        environments: "production",
        unhandledOnly: "yes",
        lastXSecondsOfExceptions: "900",
      },
    }),
  ],
  [
    "logs of a cluster, grouped, that a log resolves",
    stepOf({
      logMonitor: {
        attributes: {
          "resource.proxmox.cluster.name": "pve",
          "resource.k8s.cluster.name": " prod ",
        },
        severityTexts: ["Warning", "Error"],
        body: 'said "no"\n',
        entityKeys: ["b", "a"],
        lastXSecondsOfLogs: 60,
        groupByAttributes: ["b", " a ", "b"],
        resolvedByAttributes: { state: "ok" },
      },
    }),
  ],
  [
    "logs of the whole project",
    stepOf({
      logMonitor: {
        attributes: { "resource.k8s.cluster.name": " " },
        body: "",
      },
    }),
  ],
];

function getOtherSteps(): Array<OtherStep> {
  return OTHER_STEPS.map(([what, step]: [string, JSONObject]): OtherStep => {
    const fingerprint: MonitorRecommendationFingerprint | undefined =
      MonitorRecommendationUtil.getFingerprintFromMonitorStep(
        MonitorStep.fromJSON(asSent(step)),
      );

    return {
      what,
      step,
      fingerprint: fingerprint
        ? MonitorRecommendationUtil.serializeFingerprint(fingerprint)
        : null,
    };
  });
}

const RESOURCE_TYPES: Array<MonitorRecommendationResourceType> = Object.values(
  MonitorRecommendationResourceType,
);

describe("the monitors Rust's server knows the recommendations by", () => {
  test("every resource type is among them, and most have rules for a whole fleet", () => {
    for (const resourceType of RESOURCE_TYPES) {
      expect({
        resourceType,
        isRecommended: getRecommendedMonitors(resourceType).length > 0,
      }).toEqual({ resourceType, isRecommended: true });
    }

    for (const resourceType of RESOURCE_TYPES.filter(
      FleetAlertPolicyBuilder.supportsFleetScope,
    )) {
      expect({
        resourceType,
        hasBaseline: getBaselineMonitors(resourceType).length > 0,
      }).toEqual({ resourceType, hasBaseline: true });
    }
  });

  test("are what the Dashboard makes and asks about now", () => {
    const now: RecommendedMonitors = {
      recommended: RESOURCE_TYPES.flatMap(getRecommendedMonitors).concat(
        RESOURCE_TYPES.flatMap(getBaselineMonitors),
      ),
      others: getOtherSteps(),
    };

    if (process.env["UPDATE_RUST_RECOMMENDED_MONITORS"] === "1") {
      writeRecommendedMonitors(now);
    }

    if (JSON.stringify(readRecommendedMonitors()) !== JSON.stringify(now)) {
      throw new Error(
        "rust/crates/ou-domain-core/tests/fixtures/recommended_monitors.json.gz is not what the recommendations make now. Run this test once with UPDATE_RUST_RECOMMENDED_MONITORS=1, then cargo test -p ou-domain-core recommendation_coverage, and commit the file.",
      );
    }
  });
});
