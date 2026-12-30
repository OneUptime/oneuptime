import React, { FunctionComponent, ReactElement } from "react";
import VMwareResource from "Common/Models/DatabaseModels/VMwareResource";
import { VMwareResourceKind } from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import ObjectID from "Common/Types/ObjectID";
import VMwareCollectionMethod from "Common/Types/VMware/VMwareCollectionMethod";
import { readVMwareProblemReport } from "Common/Types/VMware/VMwareProblems";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  VMwareUnnamedPartKind,
  countVMwareMarkedParts,
} from "../../Pages/VMware/Utils/VMwareHealth";
import VMwareWaysToSeeProblems from "./VMwareWaysToSeeProblems";

/*
 * Above the rows of a vCenter's Hosts, Virtual Machines or Clusters: that
 * vCenter reports a problem on some of them without this list knowing which,
 * and how to find out (#21623).
 *
 * vCenter counts the hosts, VMs and clusters it marks red or yellow in each
 * datacenter, and Needs attention sends the reader here with that count.
 * Which ones they are is on the rows as far as the agent or the probe is
 * told (Common/Types/VMware/VMwareProblems). Draws nothing while every one
 * is named, and nothing where vCenter marks none.
 */

const HOSTS: PluralTemplate = {
  one: translationKey("vCenter reports a problem on {{count}} host."),
  other: translationKey("vCenter reports a problem on {{count}} hosts."),
};
// Besides the ones the list names: a newer agent is told of alarms only.
const MORE_HOSTS: PluralTemplate = {
  one: translationKey("vCenter reports a problem on {{count}} more host."),
  other: translationKey("vCenter reports a problem on {{count}} more hosts."),
};
const VIRTUAL_MACHINES: PluralTemplate = {
  one: translationKey("vCenter reports a critical problem on {{count}} VM."),
  other: translationKey("vCenter reports a critical problem on {{count}} VMs."),
};
const CLUSTERS: PluralTemplate = {
  one: translationKey(
    "vCenter reports a critical problem on {{count}} cluster.",
  ),
  other: translationKey(
    "vCenter reports a critical problem on {{count}} clusters.",
  ),
};

function getSentence(
  kind: VMwareUnnamedPartKind,
  named: number,
): PluralTemplate {
  switch (kind) {
    case VMwareResourceKind.VirtualMachine:
      return VIRTUAL_MACHINES;
    case VMwareResourceKind.Cluster:
      return CLUSTERS;
    default:
      return named > 0 ? MORE_HOSTS : HOSTS;
  }
}

export interface ComponentProps {
  kind: VMwareUnnamedPartKind;
  // Every part of the kind in the vCenter, its datacenters and its hosts.
  rows: Array<VMwareResource>;
  datacenters: Array<VMwareResource>;
  hosts: Array<VMwareResource>;
  now: Date;
  vcenterId: ObjectID;
}

const VMwareUnnamedPartsNote: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const parts: { unnamed: number; named: number } = countVMwareMarkedParts({
    kind: props.kind,
    rows: props.rows,
    datacenters: props.datacenters,
    now: props.now,
  });

  if (parts.unnamed === 0) {
    return <></>;
  }

  return (
    <p
      className="mb-4 text-sm text-gray-600"
      data-testid="vmware-unnamed-parts-note"
    >
      {translator.translatePlural(
        getSentence(props.kind, parts.named),
        parts.unnamed,
      )}{" "}
      <VMwareWaysToSeeProblems
        vcenterId={props.vcenterId}
        isProbe={props.rows.some((row: VMwareResource): boolean => {
          return (
            row.vmwareVCenter?.collectionMethod === VMwareCollectionMethod.Probe
          );
        })}
        // One that tells anything per part counts every host's, 0 too.
        isUpToDate={props.hosts.some((row: VMwareResource): boolean => {
          return readVMwareProblemReport(row) !== null;
        })}
        isToldToAgent={props.kind === VMwareResourceKind.Host}
      />
    </p>
  );
};

export default VMwareUnnamedPartsNote;
