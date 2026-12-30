import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import { HostCollectionOptions } from "Common/Types/HostCollection/HostProbeCollection";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  protocol: HostCollectionProtocol | undefined;
  options: HostCollectionOptions;
  onChange: (options: HostCollectionOptions) => void;
  isDisabled?: boolean | undefined;
  // Why it is disabled, in the reader's language.
  disabledReason?: string | undefined;
}

// A device or a management controller tells neither its services nor its processes.
export const hasHostCollectionOptionSwitches: (
  protocol: HostCollectionProtocol | undefined,
) => boolean = (protocol: HostCollectionProtocol | undefined): boolean => {
  return (
    protocol === HostCollectionProtocol.SSH ||
    protocol === HostCollectionProtocol.WinRM
  );
};

/*
 * What a probe reads of a host only where it is wanted. Services are read
 * unless somebody switched them off, processes only once somebody switched
 * them on.
 */
const HostCollectionOptionSwitches: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (!hasHostCollectionOptionSwitches(props.protocol)) {
    return <></>;
  }

  return (
    <div className="space-y-3">
      <Toggle
        title="Collect service states"
        description={
          props.protocol === HostCollectionProtocol.SSH
            ? "Read systemd service unit states (active, failed, inactive)."
            : "Read Windows service states and startup modes. Takes an account that is an administrator of the server."
        }
        value={props.options.collectServices !== false}
        disabled={props.isDisabled}
        tooltip={props.disabledReason}
        isTooltipTranslated={true}
        onChange={(collectServices: boolean): void => {
          props.onChange({ ...props.options, collectServices });
        }}
      />
      <Toggle
        title="Collect top processes"
        description="Read top CPU/memory processes on each poll."
        value={props.options.collectProcesses === true}
        disabled={props.isDisabled}
        tooltip={props.disabledReason}
        isTooltipTranslated={true}
        onChange={(collectProcesses: boolean): void => {
          props.onChange({ ...props.options, collectProcesses });
        }}
      />
    </div>
  );
};

export default HostCollectionOptionSwitches;
