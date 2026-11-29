import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import LogRecordingRule from "../../../Models/DatabaseModels/LogRecordingRule";
import MetricRecordingRule from "../../../Models/DatabaseModels/MetricRecordingRule";
import TraceRecordingRule from "../../../Models/DatabaseModels/TraceRecordingRule";
import LogRecordingRuleService from "../../../Server/Services/LogRecordingRuleService";
import MetricRecordingRuleService, {
  Service as MetricRecordingRuleServiceClass,
} from "../../../Server/Services/MetricRecordingRuleService";
import TraceRecordingRuleService from "../../../Server/Services/TraceRecordingRuleService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import BadDataException from "../../../Types/Exception/BadDataException";
import { LogRecordingRuleDefinitionUtil } from "../../../Types/Log/LogRecordingRuleDefinition";
import ObjectID from "../../../Types/ObjectID";
import {
  VMWARE_SWAP_RATE_METRICS,
  VMWARE_SWAP_RATE_METRIC_NAME_PREFIX,
  VMwareSwapRateCounterMetric,
  VMwareSwapRateMetric,
} from "../../../Types/VMware/VMwareSwapRates";
import { describe, expect, test } from "@jest/globals";

/*
 * The VMware ingest writes the swap rate it judges each VM and resource pool
 * by as OneUptime's own metric (#11468): oneuptime.vmware.vm.memory.swap_out
 * .rate and the rest, with a `source` saying whether vSphere measured it or
 * OneUptime worked it out. VM Memory Swapping and Resource Pool Memory
 * Swapping fire on them. A recording rule writes its output straight into
 * the metric store, past OTLP ingest (which drops these names), so a rule
 * named into the namespace could make a VM look as if it swapped - or hide
 * one that does. Every recording rule refuses the names, on create and on
 * rename, as it refuses the Kubernetes cost and telemetry usage names.
 */

type AnyRule = MetricRecordingRule | TraceRecordingRule | LogRecordingRule;

interface Hooks<TModel extends DatabaseBaseModel> {
  onBeforeCreate: (createBy: CreateBy<TModel>) => Promise<OnCreate<TModel>>;
  onBeforeUpdate: (updateBy: UpdateBy<TModel>) => Promise<OnUpdate<TModel>>;
}

const RESERVED_NAMES: Array<string> = [
  ...VMWARE_SWAP_RATE_METRICS,
  "oneuptime.vmware.vm.memory.swap_out.rate.mine",
  "oneuptime.vmware.anything.new",
  "OneUptime.VMware.VM.Memory.Swap_Out.Rate",
  "  oneuptime.vmware.resource_pool.memory.swap_in.rate  ",
];

const ALLOWED_NAMES: Array<string> = [
  // What a probe or the agent sends is the receiver's, not OneUptime's.
  VMwareSwapRateCounterMetric.VirtualMachineSwapOut,
  VMwareSwapRateCounterMetric.HostSwapOut,
  "vcenter.vm.memory.swapped",
  "oneuptime.vmwares.vm.memory",
  "vmware.vm.memory.swap_out.rate",
  "oneuptime.vm.memory.swap_out.rate",
];

interface ServiceCase {
  name: string;
  hooks: Hooks<AnyRule>;
  newRule: () => AnyRule;
}

const SERVICES: Array<ServiceCase> = [
  {
    name: "MetricRecordingRuleService",
    hooks: MetricRecordingRuleService as unknown as Hooks<AnyRule>,
    newRule: (): MetricRecordingRule => {
      return new MetricRecordingRule();
    },
  },
  {
    name: "LogRecordingRuleService",
    hooks: LogRecordingRuleService as unknown as Hooks<AnyRule>,
    // A log recording rule is created with a definition or not at all.
    newRule: (): LogRecordingRule => {
      const rule: LogRecordingRule = new LogRecordingRule();
      rule.definition = LogRecordingRuleDefinitionUtil.getEmptyDefinition();
      return rule;
    },
  },
  {
    name: "TraceRecordingRuleService",
    hooks: TraceRecordingRuleService as unknown as Hooks<AnyRule>,
    newRule: (): TraceRecordingRule => {
      return new TraceRecordingRule();
    },
  },
];

function createBy(rule: AnyRule): CreateBy<AnyRule> {
  return {
    data: rule,
    props: { isRoot: true },
  } as unknown as CreateBy<AnyRule>;
}

function updateBy(data: Record<string, unknown>): UpdateBy<AnyRule> {
  return {
    query: { _id: ObjectID.generate().toString() },
    data: data,
    props: { isRoot: true },
  } as unknown as UpdateBy<AnyRule>;
}

describe("MetricRecordingRuleService.assertOutputMetricNameAllowed refuses OneUptime's VMware swap rate names", () => {
  test.each(RESERVED_NAMES)("refuses %p", (name: string) => {
    expect(() => {
      MetricRecordingRuleServiceClass.assertOutputMetricNameAllowed(name);
    }).toThrow(BadDataException);
  });

  test("says which prefix is reserved and what to do", () => {
    expect(() => {
      MetricRecordingRuleServiceClass.assertOutputMetricNameAllowed(
        VMwareSwapRateMetric.VirtualMachineSwapOut,
      );
    }).toThrow(
      `Metric names that start with "${VMWARE_SWAP_RATE_METRIC_NAME_PREFIX}" are reserved for OneUptime's VMware swap rate metrics. Choose another output metric name.`,
    );
  });

  test.each(ALLOWED_NAMES)("allows %p", (name: string) => {
    expect(() => {
      MetricRecordingRuleServiceClass.assertOutputMetricNameAllowed(name);
    }).not.toThrow();
  });

  test("every name the ingest writes is in the reserved namespace", () => {
    expect(VMWARE_SWAP_RATE_METRICS.length).toBe(4);
    for (const name of VMWARE_SWAP_RATE_METRICS) {
      expect(name.startsWith(VMWARE_SWAP_RATE_METRIC_NAME_PREFIX)).toBe(true);
    }
  });
});

describe.each(SERVICES)("$name", ({ hooks, newRule }: ServiceCase) => {
  test("refuses to create a rule whose output is a VMware swap rate", async () => {
    const rule: AnyRule = newRule();
    rule.outputMetricName = VMwareSwapRateMetric.VirtualMachineSwapOut;

    await expect(hooks.onBeforeCreate(createBy(rule))).rejects.toThrow(
      "VMware swap rate metrics",
    );
  });

  test("refuses an update that renames the output into the namespace", async () => {
    await expect(
      hooks.onBeforeUpdate(
        updateBy({
          outputMetricName:
            "oneuptime.vmware.resource_pool.memory.swap_out.rate",
        }),
      ),
    ).rejects.toThrow(BadDataException);
  });
});
