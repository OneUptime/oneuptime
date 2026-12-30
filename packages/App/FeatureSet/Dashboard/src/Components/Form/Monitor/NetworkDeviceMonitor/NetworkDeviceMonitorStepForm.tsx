import React, { FunctionComponent, ReactElement } from "react";
import MonitorStepNetworkDeviceMonitor from "Common/Types/Monitor/MonitorStepNetworkDeviceMonitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import { DropdownValue } from "Common/UI/Components/Dropdown/Dropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";

export interface ComponentProps {
  monitorStepNetworkDeviceMonitor: MonitorStepNetworkDeviceMonitor;
  onChange: (value: MonitorStepNetworkDeviceMonitor) => void;
  isMonitorTemplate?: boolean | undefined;
}

/*
 * Step form for Network Device monitors. The monitor is purely the
 * alerting layer: it picks a device and (via criteria) what to alert on.
 * Everything about data collection — hostname, SNMP credentials, polling
 * probe and schedule, interface walks, endpoint discovery, and health
 * OIDs — is configured on the NetworkDevice resource, which is polled on
 * its own schedule whether or not any monitor exists.
 *
 * On a Monitor Template, the device is optional and clearable: a template
 * (including the recommended alert pack) is rebound per device during
 * discovery import or alert policy sync, so picking a sample device is only
 * needed when browsing its OIDs and tables while authoring criteria.
 */
const NetworkDeviceMonitorStepForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isTemplate: boolean = Boolean(props.isMonitorTemplate);

  return (
    <div className="space-y-5">
      <div>
        <FieldLabelElement
          title="Network Device"
          description={
            isTemplate
              ? "Optional sample device for browsing OIDs and tables while writing criteria. Leave blank to bind each monitor to its own device."
              : "The device to alert on. Its criteria are checked against every poll result and trap."
          }
          required={!isTemplate}
        />
        <EntityDropdown
          modelType={NetworkDevice}
          labelField="name"
          valueField="_id"
          placeholder="Select a network device"
          // Required on a monitor; optional and clearable on a template.
          isClearable={isTemplate}
          value={props.monitorStepNetworkDeviceMonitor.networkDeviceId}
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            props.onChange({
              ...props.monitorStepNetworkDeviceMonitor,
              networkDeviceId: value ? value.toString() : undefined,
            });
          }}
        />
      </div>
    </div>
  );
};

export default NetworkDeviceMonitorStepForm;
