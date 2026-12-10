import React, { FunctionComponent, ReactElement, useState } from "react";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Host from "Common/Models/DatabaseModels/Host";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import FleetBaselineAlertsPanel from "../Recommendations/FleetBaselineAlertsPanel";
import AddAgentlessHostForm from "./AddAgentlessHostForm";
import AddHostGuide from "./AddHostGuide";

/*
 * Add Host on the Hosts list: two simple ways to monitor a host —
 *
 *   1. Install Collector (Recommended): one-command OpenTelemetry Collector
 *      install giving full metrics, logs, continuous profiling, eBPF, and AI.
 *   2. Monitor Without an Agent: probe-based read-only polling over SSH,
 *      WinRM/WMI, SNMP, or Redfish BMC when you cannot install an agent.
 */

export type AddHostMode = "collector" | "agentless";

export interface ComponentProps {
  onClose: () => void;
  initialMode?: AddHostMode | undefined;
  // The host's collector registered or agentless host was created.
  onHostConnected?: ((host: Host) => void) | undefined;
  // Its first data arrived: its health and readings are in.
  onHostReporting?: ((host: Host) => void) | undefined;
}

const AddHostModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [mode, setMode] = useState<AddHostMode>(
    props.initialMode || "collector",
  );

  return (
    <Modal
      title="Add Host"
      description={
        mode === "collector"
          ? "Run one command on the host. It installs the OpenTelemetry Collector, and OneUptime keeps its config up to date: no config.yaml to write."
          : "Monitor Linux (SSH), Windows (WinRM/WMI), SNMP, or bare-metal BMC (Redfish) hosts remotely from a OneUptime Probe — nothing to install on the host."
      }
      modalWidth={ModalWidth.Large}
      onClose={props.onClose}
      closeButtonText="Done"
    >
      <div data-testid="add-host-modal">
        <div
          className="mb-5 grid grid-cols-2 gap-2 rounded-lg border border-gray-200 bg-gray-50 p-1"
          role="tablist"
        >
          <button
            type="button"
            role="tab"
            aria-selected={mode === "collector"}
            onClick={() => {
              setMode("collector");
            }}
            className={
              mode === "collector"
                ? "rounded-md bg-white px-3 py-2 text-sm font-medium text-gray-900 shadow-sm"
                : "rounded-md px-3 py-2 text-sm font-medium text-gray-600 hover:text-gray-900"
            }
          >
            Install Collector (Recommended)
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "agentless"}
            onClick={() => {
              setMode("agentless");
            }}
            className={
              mode === "agentless"
                ? "rounded-md bg-white px-3 py-2 text-sm font-medium text-gray-900 shadow-sm"
                : "rounded-md px-3 py-2 text-sm font-medium text-gray-600 hover:text-gray-900"
            }
          >
            Monitor Without an Agent
          </button>
        </div>

        {mode === "collector" ? (
          <>
            <AddHostGuide
              isBare={true}
              onHostConnected={props.onHostConnected}
              onHostReporting={props.onHostReporting}
            />
            <FleetBaselineAlertsPanel
              resourceType={MonitorRecommendationResourceType.Host}
            />
          </>
        ) : (
          <AddAgentlessHostForm
            onHostCreated={(host: Host) => {
              props.onHostConnected?.(host);
              props.onClose();
            }}
          />
        )}
      </div>
    </Modal>
  );
};

export default AddHostModal;
