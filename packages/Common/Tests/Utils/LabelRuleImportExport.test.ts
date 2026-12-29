import { describe, expect, test } from "@jest/globals";
import AlertLabelRule from "../../Models/DatabaseModels/AlertLabelRule";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DataAssetLabelRule from "../../Models/DatabaseModels/DataAssetLabelRule";
import IncidentLabelRule from "../../Models/DatabaseModels/IncidentLabelRule";
import Label from "../../Models/DatabaseModels/Label";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorLabelRule from "../../Models/DatabaseModels/MonitorLabelRule";
import NetworkDeviceLabelRule from "../../Models/DatabaseModels/NetworkDeviceLabelRule";
import ServiceLevelObjectiveLabelRule from "../../Models/DatabaseModels/ServiceLevelObjectiveLabelRule";
import TableColumnType from "../../Types/Database/TableColumnType";
import FilterCondition from "../../Types/Filter/FilterCondition";
import { JSONObject } from "../../Types/JSON";
import MonitorType from "../../Types/Monitor/MonitorType";
import ObjectID from "../../Types/ObjectID";
import {
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../Types/Rules/RuleCriteria";
import LabelRuleImportExport, {
  LABEL_RULE_MODELS,
  ParsedLabelRuleImport,
} from "../../Utils/LabelRuleImportExport";

const makeFile: (
  items: Array<JSONObject>,
  modelType?: DatabaseBaseModelType,
) => string = (
  items: Array<JSONObject>,
  modelType: DatabaseBaseModelType = MonitorLabelRule,
): string => {
  return JSON.stringify(
    LabelRuleImportExport.envelope({
      resourceType: new modelType().tableName!,
      items,
    }),
  );
};

const parse: (
  items: Array<JSONObject>,
  source?: DatabaseBaseModelType,
  destination?: DatabaseBaseModelType,
) => ParsedLabelRuleImport = (
  items: Array<JSONObject>,
  source: DatabaseBaseModelType = MonitorLabelRule,
  destination: DatabaseBaseModelType = source,
): ParsedLabelRuleImport => {
  return LabelRuleImportExport.parse({
    modelType: destination,
    fileText: makeFile(items, source),
  });
};

const base: JSONObject = {
  name: "Production",
  description: "Apply the production label",
  isEnabled: false,
  labelsToAdd: ["Production"],
};

const criteriaByType: Record<string, [string, string, string]> = {
  AlertEpisodeLabelRule: [
    "episodeTitlePattern",
    "episodeDescriptionPattern",
    "episodeLabels",
  ],
  AlertLabelRule: [
    "alertTitlePattern",
    "alertDescriptionPattern",
    "alertLabels",
  ],
  CephClusterLabelRule: [
    "cephClusterNamePattern",
    "cephClusterDescriptionPattern",
    "cephClusterLabels",
  ],
  CloudResourceLabelRule: [
    "nameRegexPattern",
    "descriptionRegexPattern",
    "matchLabels",
  ],
  DashboardLabelRule: [
    "dashboardNamePattern",
    "dashboardDescriptionPattern",
    "dashboardLabels",
  ],
  // A table has a schema where other resources have a description.
  DataAssetLabelRule: ["nameRegexPattern", "schemaRegexPattern", "matchLabels"],
  DataStoreLabelRule: [
    "nameRegexPattern",
    "descriptionRegexPattern",
    "matchLabels",
  ],
  DatabaseServerLabelRule: [
    "databaseServerNamePattern",
    "databaseServerDescriptionPattern",
    "databaseServerLabels",
  ],
  MessageQueueLabelRule: [
    "messageQueueNamePattern",
    "messageQueueDescriptionPattern",
    "messageQueueLabels",
  ],
  DockerHostLabelRule: [
    "dockerHostNamePattern",
    "dockerHostDescriptionPattern",
    "dockerHostLabels",
  ],
  DockerSwarmClusterLabelRule: [
    "dockerSwarmClusterNamePattern",
    "dockerSwarmClusterDescriptionPattern",
    "dockerSwarmClusterLabels",
  ],
  HostLabelRule: ["hostNamePattern", "hostDescriptionPattern", "hostLabels"],
  IncidentEpisodeLabelRule: [
    "episodeTitlePattern",
    "episodeDescriptionPattern",
    "episodeLabels",
  ],
  IncidentLabelRule: [
    "incidentTitlePattern",
    "incidentDescriptionPattern",
    "incidentLabels",
  ],
  IncomingCallPolicyLabelRule: [
    "incomingCallPolicyNamePattern",
    "incomingCallPolicyDescriptionPattern",
    "incomingCallPolicyLabels",
  ],
  IoTFleetLabelRule: [
    "iotFleetNamePattern",
    "iotFleetDescriptionPattern",
    "iotFleetLabels",
  ],
  KubernetesClusterLabelRule: [
    "kubernetesClusterNamePattern",
    "kubernetesClusterDescriptionPattern",
    "kubernetesClusterLabels",
  ],
  MonitorLabelRule: [
    "monitorNamePattern",
    "monitorDescriptionPattern",
    "monitorLabels",
  ],
  NetworkDeviceLabelRule: [
    "networkDeviceNamePattern",
    "networkDeviceDescriptionPattern",
    "networkDeviceLabels",
  ],
  OnCallDutyPolicyLabelRule: [
    "onCallDutyPolicyNamePattern",
    "onCallDutyPolicyDescriptionPattern",
    "onCallDutyPolicyLabels",
  ],
  OnCallDutyPolicyScheduleLabelRule: [
    "onCallDutyPolicyScheduleNamePattern",
    "onCallDutyPolicyScheduleDescriptionPattern",
    "onCallDutyPolicyScheduleLabels",
  ],
  OpenStackCloudLabelRule: [
    "openStackCloudNamePattern",
    "openStackCloudDescriptionPattern",
    "openStackCloudLabels",
  ],
  PodmanHostLabelRule: [
    "podmanHostNamePattern",
    "podmanHostDescriptionPattern",
    "podmanHostLabels",
  ],
  ProxmoxClusterLabelRule: [
    "proxmoxClusterNamePattern",
    "proxmoxClusterDescriptionPattern",
    "proxmoxClusterLabels",
  ],
  RumApplicationLabelRule: [
    "nameRegexPattern",
    "descriptionRegexPattern",
    "matchLabels",
  ],
  RunbookLabelRule: [
    "runbookNamePattern",
    "runbookDescriptionPattern",
    "runbookLabels",
  ],
  ScheduledMaintenanceLabelRule: [
    "titlePattern",
    "descriptionPattern",
    "scheduledMaintenanceLabels",
  ],
  ServerlessFunctionLabelRule: [
    "nameRegexPattern",
    "descriptionRegexPattern",
    "matchLabels",
  ],
  ServiceLabelRule: [
    "serviceNamePattern",
    "serviceDescriptionPattern",
    "serviceLabels",
  ],
  ServiceLevelObjectiveLabelRule: [
    "serviceLevelObjectiveNamePattern",
    "serviceLevelObjectiveDescriptionPattern",
    "serviceLevelObjectiveLabels",
  ],
  StatusPageLabelRule: [
    "statusPageNamePattern",
    "statusPageDescriptionPattern",
    "statusPageLabels",
  ],
  StorageArrayLabelRule: [
    "storageArrayNamePattern",
    "storageArrayDescriptionPattern",
    "storageArrayLabels",
  ],
  WorkflowLabelRule: [
    "workflowNamePattern",
    "workflowDescriptionPattern",
    "workflowLabels",
  ],
  XcpNgPoolLabelRule: [
    "xcpNgPoolNamePattern",
    "xcpNgPoolDescriptionPattern",
    "xcpNgPoolLabels",
  ],
};

describe("portable label rule files", () => {
  test.each(
    LABEL_RULE_MODELS.map(
      (modelType: DatabaseBaseModelType): [string, DatabaseBaseModelType] => {
        return [new modelType().tableName!, modelType];
      },
    ),
  )(
    "round trips %s including its criteria and labels",
    (tableName: string, modelType: DatabaseBaseModelType) => {
      const [namePattern, descriptionPattern, matchLabels] =
        criteriaByType[tableName]!;
      const model: BaseModel = new modelType();
      for (const column of LabelRuleImportExport.getColumns(modelType)) {
        if (
          model.getTableColumnMetadata(column)?.type ===
          TableColumnType.EntityArray
        ) {
          model.setValue(column, []);
        }
      }
      const label: Label = new Label();
      label._id = "11111111-1111-1111-1111-111111111111";
      label.name = "Production";
      model.setValue("name", "Production");
      model.setValue("description", "Keep this configuration");
      model.setValue(namePattern, "^prod-");
      model.setValue(descriptionPattern, "critical$");
      Object.assign(model, {
        isEnabled: false,
        [matchLabels]: [label],
        labelsToAdd: [label],
      });
      model._id = "22222222-2222-2222-2222-222222222222";
      model.setValue(
        "projectId",
        new ObjectID("33333333-3333-3333-3333-333333333333"),
      );
      const envelope: JSONObject = LabelRuleImportExport.buildExportEnvelope({
        modelType,
        items: [model],
        exportedAt: new Date("2026-09-09T00:00:00.000Z"),
      });
      expect(envelope).toMatchObject({
        fileType: "oneuptime-label-rules",
        schemaVersion: 1,
        resourceType: tableName,
        exportedAt: "2026-09-09T00:00:00.000Z",
      });
      expect(JSON.stringify(envelope)).not.toContain("11111111-");
      expect(JSON.stringify(envelope)).not.toContain("22222222-");
      expect(JSON.stringify(envelope)).not.toContain("33333333-");
      const output: ParsedLabelRuleImport = LabelRuleImportExport.parse({
        modelType,
        fileText: JSON.stringify(envelope),
      });
      expect(output.items[0]!.json).toMatchObject({
        name: "Production",
        isEnabled: false,
        [namePattern]: "^prod-",
        [descriptionPattern]: "critical$",
        [matchLabels]: ["Production"],
        labelsToAdd: ["Production"],
      });
      expect(model.getValue("labelsToAdd")).toEqual([label]);
    },
  );

  test.each([FilterCondition.Any, FilterCondition.All])(
    "round trips configured %s criteria with relation names instead of IDs",
    (filterCondition: FilterCondition) => {
      const label: Label = new Label();
      label._id = "44444444-4444-4444-8444-444444444444";
      label.name = "Production";
      const rule: MonitorLabelRule = new MonitorLabelRule();
      rule.name = "Configured criteria";
      rule.isEnabled = true;
      rule.monitorLabels = [label];
      rule.labelsToAdd = [label];
      rule.criteria = {
        schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
        filterCondition,
        filters: [
          {
            field: "monitorNamePattern",
            operator: RuleCriteriaOperator.StartsWith,
            value: "api-",
          },
          {
            field: "monitorLabels",
            operator: RuleCriteriaOperator.HasAllOf,
            value: [label.id!.toString()],
          },
        ],
      };

      const envelope: JSONObject = LabelRuleImportExport.buildExportEnvelope({
        modelType: MonitorLabelRule,
        items: [rule],
      });
      expect(JSON.stringify(envelope)).not.toContain(label.id!.toString());
      expect(
        (envelope["items"] as Array<JSONObject>)[0]!["criteria"],
      ).toMatchObject({
        schemaVersion: 1,
        filterCondition,
        filters: [
          {
            field: "monitorNamePattern",
            operator: RuleCriteriaOperator.StartsWith,
            value: "api-",
          },
          {
            field: "monitorLabels",
            operator: RuleCriteriaOperator.HasAllOf,
            value: ["Production"],
          },
        ],
      });

      const parsed: ParsedLabelRuleImport = LabelRuleImportExport.parse({
        modelType: MonitorLabelRule,
        fileText: JSON.stringify(envelope),
      });
      expect(parsed.items[0]!.json["criteria"]).toEqual(
        (envelope["items"] as Array<JSONObject>)[0]!["criteria"],
      );
    },
  );

  test("semantically maps configured criteria fields across resource rule types", () => {
    const output: ParsedLabelRuleImport = parse(
      [
        {
          ...base,
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.Any,
            filters: [
              {
                field: "incidentTitlePattern",
                operator: RuleCriteriaOperator.Contains,
                value: "database",
              },
              {
                field: "incidentLabels",
                operator: RuleCriteriaOperator.HasAllOf,
                value: ["Production"],
              },
            ],
          },
        },
      ],
      IncidentLabelRule,
      AlertLabelRule,
    );

    expect(output.items[0]!.json["criteria"]).toEqual({
      schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
      filterCondition: FilterCondition.Any,
      filters: [
        {
          field: "alertTitlePattern",
          operator: RuleCriteriaOperator.Contains,
          value: "database",
        },
        {
          field: "alertLabels",
          operator: RuleCriteriaOperator.HasAllOf,
          value: ["Production"],
        },
      ],
    });
    expect(output.items[0]!.portableJson["criteria"]).toMatchObject({
      filters: [{ field: "incidentTitlePattern" }, { field: "incidentLabels" }],
    });
    expect(output.mappings).toContain(
      "Incident Title Pattern → Alert Title Pattern",
    );
  });

  test("leaves out the settings beside the conditions, which decide", () => {
    const criteria: JSONObject = {
      schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
      filterCondition: FilterCondition.All,
      filters: [
        {
          field: "monitorNamePattern",
          operator: RuleCriteriaOperator.Contains,
          value: "api",
        },
      ],
    };
    const settings: JSONObject = {
      monitorNamePattern: "^web-",
      monitorLabels: ["Existing"],
    };
    const json: JSONObject = parse([{ ...base, ...settings, criteria }])
      .items[0]!.json;

    expect(json["criteria"]).toEqual(criteria);
    expect(json["monitorNamePattern"]).toBeUndefined();
    expect(json["monitorLabels"]).toEqual([]);
    expect(json["labelsToAdd"]).toEqual(["Production"]);
    // Without conditions they are what the rule goes by.
    expect(
      parse([{ ...base, ...settings, criteria: null }]).items[0]!.json,
    ).toMatchObject(settings);
  });

  test("validates regex syntax only for configured pattern operators", () => {
    expect(
      parse([
        {
          ...base,
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.All,
            filters: [
              {
                field: "monitorNamePattern",
                operator: RuleCriteriaOperator.Equals,
                value: "[literal text",
              },
            ],
          },
        },
      ]).items[0]!.json["criteria"],
    ).toMatchObject({ filters: [{ value: "[literal text" }] });

    expect(() => {
      parse([
        {
          ...base,
          criteria: {
            schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
            filterCondition: FilterCondition.All,
            filters: [
              {
                field: "monitorNamePattern",
                operator: RuleCriteriaOperator.MatchesPattern,
                value: "[broken",
              },
            ],
          },
        },
      ]);
    }).toThrow("requires a valid regular expression or wildcard pattern");
  });

  test("a table's rule moves with its name and labels, and refuses to lose its schema", () => {
    const output: ParsedLabelRuleImport = parse(
      [{ ...base, nameRegexPattern: "^orders_", matchLabels: ["Existing"] }],
      DataAssetLabelRule,
      MonitorLabelRule,
    );
    expect(output.items[0]!.json).toMatchObject({
      monitorNamePattern: "^orders_",
      monitorLabels: ["Existing"],
      labelsToAdd: ["Production"],
    });

    expect(() => {
      parse(
        [{ ...base, schemaRegexPattern: "^public$" }],
        DataAssetLabelRule,
        MonitorLabelRule,
      );
    }).toThrow("is configured but is not supported by");
  });

  test.each(
    LABEL_RULE_MODELS.filter((modelType: DatabaseBaseModelType): boolean => {
      return modelType !== DataAssetLabelRule;
    }).map(
      (modelType: DatabaseBaseModelType): [string, DatabaseBaseModelType] => {
        return [new modelType().tableName!, modelType];
      },
    ),
  )(
    "maps primary criteria and prerequisite labels from %s to monitors",
    (tableName: string, modelType: DatabaseBaseModelType) => {
      const [namePattern, descriptionPattern, matchLabels] =
        criteriaByType[tableName]!;
      const output: ParsedLabelRuleImport = parse(
        [
          {
            ...base,
            [namePattern]: "^prod-",
            [descriptionPattern]: "critical$",
            [matchLabels]: ["Existing"],
          },
        ],
        modelType,
        MonitorLabelRule,
      );
      expect(output.items[0]!.json).toMatchObject({
        name: "Production",
        isEnabled: false,
        monitorNamePattern: "^prod-",
        monitorDescriptionPattern: "critical$",
        monitorLabels: ["Existing"],
        labelsToAdd: ["Production"],
      });
    },
  );

  test("the export selection includes relation names and excludes server metadata", () => {
    expect(
      LabelRuleImportExport.getExportSelect(IncidentLabelRule),
    ).toMatchObject({
      labelsToAdd: { name: true },
      monitors: { name: true },
      incidentSeverities: { name: true },
      incidentLabels: { name: true },
      monitorLabels: { name: true },
      isEnabled: true,
    });
    const columns: Array<string> =
      LabelRuleImportExport.getColumns(IncidentLabelRule);
    for (const column of [
      "_id",
      "projectId",
      "project",
      "createdByUser",
      "createdByUserId",
      "createdAt",
      "updatedAt",
      "deletedAt",
      "deletedByUserId",
    ]) {
      expect(columns).not.toContain(column);
    }
  });

  test("cannot silently export unreadable relations", () => {
    const model: MonitorLabelRule = new MonitorLabelRule();
    model.name = "Production";
    expect(() => {
      LabelRuleImportExport.buildExportEnvelope({
        modelType: MonitorLabelRule,
        items: [model],
      });
    }).toThrow("could not be read");
    model.monitorLabels = [];
    model.labelsToAdd = [new Label()];
    expect(() => {
      LabelRuleImportExport.buildExportEnvelope({
        modelType: MonitorLabelRule,
        items: [model],
      });
    }).toThrow("without a readable name");
  });

  test("maps incident severity names to alert severity names and preserves shared related criteria", () => {
    const output: ParsedLabelRuleImport = parse(
      [
        {
          ...base,
          incidentTitlePattern: "^database",
          incidentLabels: ["Existing"],
          incidentSeverities: ["Critical"],
          monitors: ["Production API"],
          monitorLabels: ["Service"],
          monitorType: MonitorType.SSLCertificate,
          monitorNamePattern: "api",
          inheritLabelsFromMonitors: true,
        },
      ],
      IncidentLabelRule,
      AlertLabelRule,
    );
    expect(output.items[0]!.json).toMatchObject({
      alertTitlePattern: "^database",
      alertLabels: ["Existing"],
      alertSeverities: ["Critical"],
      monitors: ["Production API"],
      monitorLabels: ["Service"],
      monitorType: MonitorType.SSLCertificate,
      monitorNamePattern: "api",
      inheritLabelsFromMonitors: true,
    });
    expect(output.mappings).toContain(
      "Incident Title Pattern → Alert Title Pattern",
    );
  });

  test.each([
    "monitorNamePattern",
    "monitorDescriptionPattern",
    "monitorLabels",
    "monitorType",
    "monitors",
    "incidentSeverities",
    "inheritLabelsFromMonitors",
  ])(
    "blocks unsupported configured %s instead of broadening a rule",
    (column: string) => {
      const value: string | boolean | Array<string> =
        column.endsWith("Pattern") || column === "monitorType"
          ? "API"
          : column.startsWith("inherit")
            ? true
            : ["API"];
      expect(() => {
        parse(
          [{ ...base, [column]: value }],
          IncidentLabelRule,
          MonitorLabelRule,
        );
      }).toThrow("not supported");
    },
  );

  test("allows empty unsupported criteria without carrying them to the target", () => {
    const output: JSONObject = parse(
      [
        {
          ...base,
          monitors: [],
          monitorType: "",
          monitorNamePattern: "",
          incidentSeverities: [],
          inheritLabelsFromMonitors: false,
        },
      ],
      IncidentLabelRule,
      MonitorLabelRule,
    ).items[0]!.json;
    expect(output["monitors"]).toBeUndefined();
    expect(output["monitorType"]).toBeUndefined();
    expect(output["incidentSeverities"]).toBeUndefined();
    expect(output["inheritLabelsFromMonitors"]).toBeUndefined();
  });

  test.each(["*router*", "router.*", " router ", "   "])(
    "rejects cross-resource network pattern semantic changes for %s",
    (pattern: string) => {
      expect(() => {
        parse(
          [{ ...base, networkDeviceNamePattern: pattern }],
          NetworkDeviceLabelRule,
          MonitorLabelRule,
        );
      }).toThrow("without changing its meaning");
    },
  );

  test.each(["router.*", " router ", "   "])(
    "rejects importing regex %s into the broader network matcher",
    (pattern: string) => {
      expect(() => {
        parse(
          [{ ...base, monitorNamePattern: pattern }],
          MonitorLabelRule,
          NetworkDeviceLabelRule,
        );
      }).toThrow("without changing its meaning");
    },
  );

  /*
   * SLO label rules match patterns the way network device rules do - a regex,
   * with a '*' wildcard fallback, on the trimmed pattern - so the two trade
   * any pattern, and both refuse one whose meaning a regex-only rule type
   * would change.
   */
  test("preserves wildcard SLO patterns when importing SLO rules", () => {
    expect(
      parse(
        [{ ...base, serviceLevelObjectiveNamePattern: "*checkout*" }],
        ServiceLevelObjectiveLabelRule,
      ).items[0]!.json["serviceLevelObjectiveNamePattern"],
    ).toBe("*checkout*");
  });

  test.each([
    [NetworkDeviceLabelRule, ServiceLevelObjectiveLabelRule],
    [ServiceLevelObjectiveLabelRule, NetworkDeviceLabelRule],
  ])(
    "moves a wildcard between %p and %p without changing its meaning",
    (source: DatabaseBaseModelType, destination: DatabaseBaseModelType) => {
      const sourceField: string =
        source === NetworkDeviceLabelRule
          ? "networkDeviceNamePattern"
          : "serviceLevelObjectiveNamePattern";
      const destinationField: string =
        destination === NetworkDeviceLabelRule
          ? "networkDeviceNamePattern"
          : "serviceLevelObjectiveNamePattern";

      expect(
        parse([{ ...base, [sourceField]: "*edge*" }], source, destination)
          .items[0]!.json[destinationField],
      ).toBe("*edge*");
    },
  );

  test.each(["*checkout*", "checkout.*", " checkout ", "   "])(
    "rejects moving the SLO pattern %p to a regex-only rule type",
    (pattern: string) => {
      expect(() => {
        parse(
          [{ ...base, serviceLevelObjectiveNamePattern: pattern }],
          ServiceLevelObjectiveLabelRule,
          MonitorLabelRule,
        );
      }).toThrow("without changing its meaning");
    },
  );

  test.each(["checkout.*", " checkout "])(
    "rejects importing the regex %p into the broader SLO matcher",
    (pattern: string) => {
      expect(() => {
        parse(
          [{ ...base, monitorNamePattern: pattern }],
          MonitorLabelRule,
          ServiceLevelObjectiveLabelRule,
        );
      }).toThrow("without changing its meaning");
    },
  );

  test("moves a plain SLO pattern to a regex-only rule type", () => {
    expect(
      parse(
        [{ ...base, serviceLevelObjectiveNamePattern: "^checkout-" }],
        ServiceLevelObjectiveLabelRule,
        MonitorLabelRule,
      ).items[0]!.json["monitorNamePattern"],
    ).toBe("^checkout-");
  });

  test("accepts a wildcard, but not an invalid pattern, for SLO rules", () => {
    expect(() => {
      parse(
        [{ ...base, serviceLevelObjectiveDescriptionPattern: "*tier 1*" }],
        ServiceLevelObjectiveLabelRule,
      );
    }).not.toThrow();

    expect(() => {
      parse(
        [{ ...base, serviceLevelObjectiveDescriptionPattern: "tier-(1" }],
        ServiceLevelObjectiveLabelRule,
      );
    }).toThrow("is not a valid regular expression or wildcard pattern");
  });

  // A regex-only rule type still refuses the wildcard syntax outright.
  test("still rejects a bare wildcard for a regex-only rule type", () => {
    expect(() => {
      parse([{ ...base, monitorNamePattern: "*checkout*" }], MonitorLabelRule);
    }).toThrow("is not a valid regular expression.");
  });

  test("preserves wildcard network patterns when importing network rules", () => {
    expect(
      parse(
        [{ ...base, networkDeviceNamePattern: "*router*" }],
        NetworkDeviceLabelRule,
      ).items[0]!.json["networkDeviceNamePattern"],
    ).toBe("*router*");
  });

  test.each([
    [{ ...base, name: "" }, "cannot be empty"],
    [{ ...base, name: "   " }, "cannot be empty"],
    [{ ...base, name: "n".repeat(101) }, "at most 100"],
    [{ ...base, name: 123 }, "must be text"],
    [{ ...base, description: {} }, "must be text"],
    [{ ...base, description: "d".repeat(501) }, "at most 500"],
    [{ ...base, isEnabled: "true" }, "must be true or false"],
    [{ ...base, isEnabled: null }, "must be true or false"],
    [
      { ...base, monitorNamePattern: "[broken" },
      "not a valid regular expression",
    ],
    [
      { ...base, monitorNamePattern: "*router*" },
      "not a valid regular expression",
    ],
    [{ ...base, monitorLabels: "Production" }, "array of resource names"],
    [{ ...base, monitorLabels: [{}] }, "array of resource names"],
    [
      { ...base, labelsToAdd: [{ _id: "source-id", name: "Production" }] },
      "array of resource names",
    ],
    [{ ...base, labelsToAdd: [" "] }, "array of resource names"],
    [
      { ...base, labelsToAdd: ["Production", "Production"] },
      "duplicate resource names",
    ],
    [{ ...base, projectId: "source-project" }, "protected field"],
    [{ ...base, _id: "source-id" }, "protected field"],
    [{ ...base, createdByUserId: "source-user" }, "protected field"],
    [{ ...base, unexpectedCriteria: "foo" }, "Unknown or protected field"],
  ] as Array<[JSONObject, string]>)(
    "validates malformed row %#",
    (row: JSONObject, message: string) => {
      expect(() => {
        parse([row]);
      }).toThrow(message);
    },
  );

  test.each(["name", "isEnabled"])(
    "requires %s explicitly",
    (column: string) => {
      const row: JSONObject = { ...base };
      delete row[column];
      expect(() => {
        parse([row]);
      }).toThrow("required");
    },
  );

  test("uses explicit empty optional relations and boolean defaults", () => {
    // A rule that only inherits: it names no label, and adds the hosts' ones.
    const output: JSONObject = parse(
      [
        {
          name: "Rule",
          isEnabled: true,
          description: null,
          inheritLabelsFromHosts: true,
        },
      ],
      IncidentLabelRule,
    ).items[0]!.json;
    expect(output).toMatchObject({
      labelsToAdd: [],
      incidentLabels: [],
      monitors: [],
      incidentSeverities: [],
      inheritLabelsFromMonitors: false,
      inheritLabelsFromHosts: true,
    });
    expect(output["description"]).toBeUndefined();
  });

  /*
   * A new rule must add something, as the server insists on every create
   * (LabelAndOwnerRuleBaseService). The import says so for each such rule of
   * the file before it creates any, like every other invalid row.
   */
  describe("a rule that adds nothing", () => {
    test("is refused before any rule is created, naming the row and what to fill", () => {
      expect(() => {
        parse([base, { ...base, name: "Empty", labelsToAdd: [] }]);
      }).toThrow(
        "Rule 2: This label rule adds nothing. Choose at least one label in Labels to Add.",
      );
    });

    test("is refused when it leaves its labels out", () => {
      for (const row of [
        { name: "Left out", isEnabled: true },
        { ...base, labelsToAdd: null },
      ]) {
        expect(() => {
          parse([row as JSONObject]);
        }).toThrow("Rule 1: This label rule adds nothing.");
      }
    });

    test("an incident, alert or maintenance rule is told it may inherit instead", () => {
      for (const modelType of [IncidentLabelRule, AlertLabelRule]) {
        expect(() => {
          parse(
            [{ name: "Empty", isEnabled: true, labelsToAdd: [] }],
            modelType,
          );
        }).toThrow(
          "Rule 1: This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch.",
        );
      }
    });

    test("an Inherit Labels switch left off adds nothing", () => {
      expect(() => {
        parse(
          [
            {
              name: "Off",
              isEnabled: true,
              labelsToAdd: [],
              inheritLabelsFromMonitors: false,
            },
          ],
          IncidentLabelRule,
        );
      }).toThrow("Rule 1: This label rule adds nothing.");
    });

    test("each Inherit Labels switch on its own is enough", () => {
      for (const column of [
        "inheritLabelsFromMonitors",
        "inheritLabelsFromHosts",
        "inheritLabelsFromKubernetesClusters",
        "inheritLabelsFromDockerHosts",
        "inheritLabelsFromPodmanHosts",
        "inheritLabelsFromServices",
      ]) {
        expect(
          parse(
            [{ name: "Inherits", isEnabled: true, [column]: true }],
            IncidentLabelRule,
          ).items,
        ).toHaveLength(1);
      }
    });

    /*
     * Copied to a rule type that cannot inherit, a rule that only inherited
     * is refused for its switch (not supported there) before it is called
     * empty.
     */
    test("an inheriting rule copied where nothing inherits is refused for the switch", () => {
      expect(() => {
        parse(
          [{ name: "Inherits", isEnabled: true, inheritLabelsFromHosts: true }],
          IncidentLabelRule,
          MonitorLabelRule,
        );
      }).toThrow("is configured but is not supported");
    });

    test("lists every rule that adds nothing, not only the first", () => {
      let message: string = "";

      try {
        parse([
          { ...base, name: "First", labelsToAdd: [] },
          base,
          { ...base, name: "Third", labelsToAdd: [] },
        ]);
      } catch (error) {
        message = (error as Error).message;
      }

      expect(message).toContain("Rule 1: This label rule adds nothing.");
      expect(message).toContain("Rule 3: This label rule adds nothing.");
      expect(message).not.toContain("Rule 2:");
    });
  });

  test.each(["null", "[]", "1", '"file"', "not json"])(
    "rejects invalid file shape %s",
    (fileText: string) => {
      expect(() => {
        LabelRuleImportExport.parse({ modelType: MonitorLabelRule, fileText });
      }).toThrow();
    },
  );

  test.each([
    { fileType: "other" },
    { schemaVersion: 2 },
    { schemaVersion: "1" },
    { resourceType: "Monitor" },
    { resourceType: "UnknownLabelRule" },
    { items: [] },
    { items: {} },
    { items: [null] },
    { items: [1] },
    { items: [[]] },
  ])("rejects malformed envelope %#", (overrides: JSONObject) => {
    const envelope: JSONObject = {
      ...JSON.parse(makeFile([base])),
      ...overrides,
    };
    expect(() => {
      LabelRuleImportExport.parse({
        modelType: MonitorLabelRule,
        fileText: JSON.stringify(envelope),
      });
    }).toThrow();
  });

  test("reports invalid late rows before returning any prepared batch", () => {
    const items: Array<JSONObject> = Array.from(
      { length: 1600 },
      (): JSONObject => {
        return base;
      },
    );
    items[1599] = { ...base, monitorNamePattern: "[broken" };
    expect(() => {
      parse(items);
    }).toThrow("Rule 1600");
  });

  test("rejects protected prototype fields from hand-edited files", () => {
    const fileText: string = makeFile([base]).replace(
      '"name":"Production"',
      '"__proto__":{"polluted":true},"name":"Production"',
    );
    expect(() => {
      LabelRuleImportExport.parse({ modelType: MonitorLabelRule, fileText });
    }).toThrow("protected field");
    expect(({} as JSONObject)["polluted"]).toBeUndefined();
  });

  test("does not expose generic resource models through the registry", () => {
    expect(LabelRuleImportExport.isLabelRuleModel(Monitor)).toBe(false);
    expect(() => {
      LabelRuleImportExport.getColumns(Monitor);
    }).toThrow("supported label rule");
  });

  test("applies the upload size limit to pasted JSON before parsing", () => {
    expect(() => {
      LabelRuleImportExport.parse({
        modelType: MonitorLabelRule,
        fileText: " ".repeat(10 * 1024 * 1024 + 1),
      });
    }).toThrow("10 MB or smaller");
  });
});
