import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import {
  InterfacesNotCounted,
  getInterfacesNotCounted,
} from "./DeviceStatusUtil";

export interface ComponentProps {
  // Read with DEVICE_STATUS_SELECT, interfacesUp and interfacesDown.
  device: NetworkDevice;
}

/*
 * The Interfaces (Up / Down) cell of a list of devices: the ports of the
 * last walk that read them, or why there are none to show.
 */
const DeviceInterfaceCounts: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const notCounted: InterfacesNotCounted | null = getInterfacesNotCounted(
    props.device,
  );

  if (notCounted) {
    const title: string | undefined = translator.translateText(
      notCounted.tooltip,
    );

    return notCounted.text ? (
      <span className="text-sm text-gray-500" title={title}>
        {translator.translateText(notCounted.text)}
      </span>
    ) : (
      <TableEmptyValue title={title} />
    );
  }

  const up: number = (props.device.interfacesUp as number) || 0;
  const down: number = (props.device.interfacesDown as number) || 0;

  return (
    <span className="text-sm font-medium">
      <span className="text-emerald-700">{up}</span>
      <span className="text-gray-400"> / </span>
      <span className={down > 0 ? "text-red-700" : "text-gray-500"}>
        {down}
      </span>
    </span>
  );
};

export default DeviceInterfaceCounts;
