import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import MonitorCriteriaInstanceForm from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteriaInstance";
import TelemetryRuleEditor from "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/TelemetryRule/TelemetryRuleEditor";
import { getRuleSentence } from "../../../../App/FeatureSet/Dashboard/src/Utils/Form/Monitor/TelemetryRule/TelemetryRuleText";
import { CheckOn, FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorStepMetricViewConfigUtil from "../../../Types/Monitor/MonitorStepMetricViewConfigUtil";
import MonitorType from "../../../Types/Monitor/MonitorType";
import TelemetryAlertRuleUtil, {
  TelemetryAlertRule,
  TelemetryAlertRuleAction,
  TelemetryAlertRuleReadResult,
  TelemetryAlertRuleShapeProblem,
} from "../../../Types/Monitor/TelemetryAlertRule";
import ObjectID from "../../../Types/ObjectID";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import {
  Translator,
  createTranslator,
} from "../../../UI/Utils/TranslateTemplate";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Form/Monitor/TelemetryRule/TelemetryRulePreview",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="preview-stub" />;
      },
    };
  },
);

const ENGLISH: Translator = createTranslator({});
const ONLINE_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const OFFLINE_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000002",
);
const SEVERITY_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000003",
);

const INFRA_METRIC_TYPES: Array<MonitorType> = [
  MonitorType.Host,
  MonitorType.Kubernetes,
  MonitorType.Docker,
  MonitorType.Podman,
  MonitorType.DockerSwarm,
  MonitorType.Proxmox,
  MonitorType.OpenStack,
  MonitorType.VMware,
  MonitorType.XcpNg,
  MonitorType.Ceph,
  MonitorType.StorageArray,
  MonitorType.IoTDevice,
];

const buildDefaultStep: (monitorType: MonitorType) => MonitorStep = (
  monitorType: MonitorType,
): MonitorStep => {
  return MonitorStep.getDefaultMonitorStep({
    monitorType,
    monitorName: "Production Node",
    onlineMonitorStatusId: ONLINE_ID,
    offlineMonitorStatusId: OFFLINE_ID,
    defaultIncidentSeverityId: SEVERITY_ID,
    defaultAlertSeverityId: SEVERITY_ID,
  });
};

afterEach(() => {
  cleanup();
});

describe("Extended TelemetryAlertRule support across infrastructure, Profiles, SecurityEvents, and LLM", () => {
  test.each(INFRA_METRIC_TYPES)(
    "%s default step reads as a simple rule and writes rolling time back to its own sub-config",
    (monitorType: MonitorType) => {
      const step: MonitorStep = buildDefaultStep(monitorType);
      const read: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
        monitorType,
        monitorStep: step,
        defaultMonitorStatusId: ONLINE_ID,
      });

      expect(read.rule).not.toBeNull();
      expect(read.problem).toBeNull();

      const updatedRule: TelemetryAlertRule = {
        ...read.rule!,
        threshold: 85,
        filterType: FilterType.GreaterThan,
        rollingTime: RollingTime.Past15Minutes,
      };

      const written: MonitorStep = TelemetryAlertRuleUtil.write({
        monitorType,
        monitorStep: step,
        rule: updatedRule,
        defaultMonitorStatusId: ONLINE_ID,
      });

      expect(
        MonitorStepMetricViewConfigUtil.getRollingTime(
          written.data,
          monitorType,
        ),
      ).toBe(RollingTime.Past15Minutes);

      const reRead: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
        monitorType,
        monitorStep: written,
        defaultMonitorStatusId: ONLINE_ID,
      });

      expect(reRead.rule?.threshold).toBe(85);
      expect(reRead.rule?.rollingTime).toBe(RollingTime.Past15Minutes);
    },
  );

  test("metric rules support IsEmpty and IsNotEmpty presence checks with opposite recovery", () => {
    const step: MonitorStep = buildDefaultStep(MonitorType.Host);
    const read: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
      monitorType: MonitorType.Host,
      monitorStep: step,
      defaultMonitorStatusId: ONLINE_ID,
    });

    expect(read.rule).not.toBeNull();

    const written: MonitorStep = TelemetryAlertRuleUtil.write({
      monitorType: MonitorType.Host,
      monitorStep: step,
      defaultMonitorStatusId: ONLINE_ID,
      rule: {
        ...read.rule!,
        filterType: FilterType.IsEmpty,
        threshold: undefined,
      },
    });

    const instances: Array<MonitorCriteriaInstance> =
      written.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray || [];
    expect(instances[0]?.data?.filters[0]?.filterType).toBe(FilterType.IsEmpty);
    expect(instances[1]?.data?.filters[0]?.filterType).toBe(
      FilterType.IsNotEmpty,
    );

    const reRead: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
      monitorType: MonitorType.Host,
      monitorStep: written,
      defaultMonitorStatusId: ONLINE_ID,
    });

    expect(reRead.rule?.filterType).toBe(FilterType.IsEmpty);
    expect(
      getRuleSentence({
        monitorType: MonitorType.Host,
        rule: reRead.rule!,
        translator: ENGLISH,
      }),
    ).toContain("has no data");
  });

  test("default multi-filter LLM monitor gracefully falls back to full criteria editor", () => {
    const step: MonitorStep = buildDefaultStep(MonitorType.Llm);
    const read: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
      monitorType: MonitorType.Llm,
      monitorStep: step,
      defaultMonitorStatusId: ONLINE_ID,
    });

    expect(read.rule).toBeNull();
    expect(read.problem).toBe(TelemetryAlertRuleShapeProblem.SeveralFilters);
  });

  test.each([
    [MonitorType.Profiles, CheckOn.ProfileFunctionShare],
    [MonitorType.SecurityEvents, CheckOn.SecurityEventCount],
    [MonitorType.Llm, CheckOn.LlmBadAnswerCount],
  ])(
    "%s reads and writes cleanly through TelemetryAlertRuleUtil and renders TelemetryRuleEditor",
    (monitorType: MonitorType, measure: CheckOn) => {
      const step: MonitorStep = buildDefaultStep(monitorType);

      if (monitorType === MonitorType.Llm) {
        // Single-filter LLM monitor (such as count-of-bad-answers templates).
        const instances: Array<MonitorCriteriaInstance> =
          step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray;
        instances[0]!.data!.filters = [
          {
            checkOn: CheckOn.LlmBadAnswerCount,
            filterType: FilterType.GreaterThan,
            value: 3,
          },
        ];
        instances[1]!.data!.filters = [
          {
            checkOn: CheckOn.LlmBadAnswerCount,
            filterType: FilterType.LessThanOrEqualTo,
            value: 3,
          },
        ];
      }

      const read: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
        monitorType,
        monitorStep: step,
        defaultMonitorStatusId: ONLINE_ID,
      });

      expect(read.rule).not.toBeNull();

      const updated: MonitorStep = TelemetryAlertRuleUtil.write({
        monitorType,
        monitorStep: step,
        defaultMonitorStatusId: ONLINE_ID,
        rule: {
          ...read.rule!,
          measure,
          filterType: FilterType.GreaterThan,
          threshold: 10,
          action: TelemetryAlertRuleAction.Alert,
        },
      });

      const reRead: TelemetryAlertRuleReadResult = TelemetryAlertRuleUtil.read({
        monitorType,
        monitorStep: updated,
        defaultMonitorStatusId: ONLINE_ID,
      });
      expect(reRead.rule?.threshold).toBe(10);

      render(
        <MemoryRouter>
          <TelemetryRuleEditor
            monitorType={monitorType}
            monitorStep={updated}
            monitorName="Production"
            defaultMonitorStatusId={ONLINE_ID}
            monitorStatusDropdownOptions={[
              { label: "Operational", value: ONLINE_ID.toString() },
              { label: "Offline", value: OFFLINE_ID.toString() },
            ]}
            incidentSeverityDropdownOptions={[
              { label: "Critical", value: SEVERITY_ID.toString() },
            ]}
            alertSeverityDropdownOptions={[
              { label: "Warning", value: SEVERITY_ID.toString() },
            ]}
            onCallPolicyDropdownOptions={[]}
            incidentRoleDropdownOptions={[]}
            userDropdownOptions={[]}
            labelDropdownOptions={[]}
            teamDropdownOptions={[]}
            onChange={() => {}}
            customCriteria={<div data-testid="custom-criteria-fallback" />}
          />
        </MemoryRouter>,
      );

      expect(screen.getByTestId("telemetry-rule-editor")).toBeInTheDocument();
      expect(
        screen.queryByTestId("custom-criteria-fallback"),
      ).not.toBeInTheDocument();
    },
  );

  test("falls back cleanly to custom criteria editor when an infrastructure monitor has multiple filters", () => {
    const step: MonitorStep = buildDefaultStep(MonitorType.Docker);
    const firstCriteria: MonitorCriteriaInstance =
      step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray[0]!;
    firstCriteria.data!.filters.push({
      ...firstCriteria.data!.filters[0]!,
    });

    render(
      <MemoryRouter>
        <TelemetryRuleEditor
          monitorType={MonitorType.Docker}
          monitorStep={step}
          monitorName="Docker Node"
          monitorStatusDropdownOptions={[
            { label: "Operational", value: ONLINE_ID.toString() },
            { label: "Offline", value: OFFLINE_ID.toString() },
          ]}
          incidentSeverityDropdownOptions={[]}
          alertSeverityDropdownOptions={[]}
          onCallPolicyDropdownOptions={[]}
          incidentRoleDropdownOptions={[]}
          userDropdownOptions={[]}
          labelDropdownOptions={[]}
          teamDropdownOptions={[]}
          onChange={() => {}}
          customCriteria={<div data-testid="custom-criteria-fallback" />}
        />
      </MemoryRouter>,
    );

    expect(screen.getByTestId("custom-criteria-fallback")).toBeInTheDocument();
  });
});

describe("MonitorCriteriaInstance flattened 2-part flow and standardized Alert Rules wording", () => {
  test.each([
    MonitorType.Host,
    MonitorType.Docker,
    MonitorType.IoTDevice,
    MonitorType.Proxmox,
    MonitorType.Ceph,
  ])(
    "%s labels step 1 'Alert Rules' and renders Condition and Actions as open sections",
    (monitorType: MonitorType) => {
      const criteria: MonitorCriteria =
        MonitorCriteria.getDefaultMonitorCriteria({
          monitorType,
          monitorName: "Infra Monitor",
          onlineMonitorStatusId: ONLINE_ID,
          offlineMonitorStatusId: OFFLINE_ID,
          defaultIncidentSeverityId: SEVERITY_ID,
          defaultAlertSeverityId: SEVERITY_ID,
        });
      const step: MonitorStep = buildDefaultStep(monitorType);

      render(
        <MemoryRouter>
          <MonitorCriteriaInstanceForm
            monitorType={monitorType}
            monitorStep={step}
            monitorStatusDropdownOptions={[
              { label: "Operational", value: ONLINE_ID.toString() },
              { label: "Offline", value: OFFLINE_ID.toString() },
            ]}
            incidentSeverityDropdownOptions={[]}
            alertSeverityDropdownOptions={[]}
            onCallPolicyDropdownOptions={[]}
            incidentRoleDropdownOptions={[]}
            userDropdownOptions={[]}
            labelDropdownOptions={[]}
            teamDropdownOptions={[]}
            value={criteria.data!.monitorCriteriaInstanceArray[0]!}
          />
        </MemoryRouter>,
      );

      const conditionSection: HTMLElement = screen.getByTestId(
        "monitor-criteria-condition-section",
      );
      const actionsSection: HTMLElement = screen.getByTestId(
        "monitor-criteria-actions-section",
      );

      expect(conditionSection).toHaveAttribute(
        "data-criteria-section-title",
        "Alert Rules",
      );
      expect(actionsSection).toHaveAttribute(
        "data-criteria-section-title",
        "Actions",
      );
      expect(conditionSection).toHaveTextContent("Alert Rules");
    },
  );
});
