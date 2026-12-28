import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import DeviceInterfaceCounts from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceInterfaceCounts";
import {
  INTERFACES_NOT_COUNTED_YET,
  INTERFACES_NOT_READ,
  MONITOR_BACKED_INTERFACES,
  NO_PROBE_QUALIFIER,
  NO_SNMP_INTERFACES,
  POLLING_OFF_QUALIFIER,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceStatusUtil";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import ObjectID from "../../../Types/ObjectID";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";

/*
 * The Interfaces (Up / Down) cell of the Devices list and of a site's
 * Devices page (issue #20642): the ports of the last walk that read them,
 * and for a device that has none to show the reason in place of a zero.
 */

const EMPTY: string = "\u2014";

// A switch that is polled and walked, with one port of 24 down.
function device(changes: Partial<NetworkDevice>): NetworkDevice {
  const row: NetworkDevice = new NetworkDevice();

  return Object.assign(row, {
    monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
    probeId: new ObjectID("44444444-4444-4444-8444-444444444444"),
    isPollingEnabled: true,
    walkInterfaces: true,
    isReachable: true,
    isSnmpReachable: true,
    lastSnmpSeenAt: new Date("2026-01-01T12:00:00Z"),
    interfacesUp: 23,
    interfacesDown: 1,
    ...changes,
  });
}

function shown(changes: Partial<NetworkDevice>): HTMLElement {
  return render(<DeviceInterfaceCounts device={device(changes)} />).container;
}

afterEach(() => {
  cleanup();
});

describe("the interface counts of a device in a list", () => {
  test("are the ports of its last walk", () => {
    expect(shown({})).toHaveTextContent("23 / 1");
    expect(screen.getByText("1")).toHaveClass("text-red-700");
  });

  test("stay those of the last walk that read them while a walk fails", () => {
    expect(shown({ isSnmpReachable: false })).toHaveTextContent("23 / 1");
  });

  test("a device without a port has none, and none is down", () => {
    expect(shown({ interfacesUp: 0, interfacesDown: 0 })).toHaveTextContent(
      "0 / 0",
    );
    expect(document.querySelector(".text-red-700")).toBeNull();
  });

  test.each([
    [
      "Walk Interfaces is off",
      { walkInterfaces: false, interfacesUp: null!, interfacesDown: null! },
      INTERFACES_NOT_READ.text,
      INTERFACES_NOT_READ.tooltip,
    ],
    [
      "it is pinged and never walked",
      { isSnmpReachable: null!, lastSnmpSeenAt: null! },
      NO_SNMP_INTERFACES.text,
      NO_SNMP_INTERFACES.tooltip,
    ],
    [
      "its polling is off",
      { isPollingEnabled: false },
      EMPTY,
      POLLING_OFF_QUALIFIER.pendingTooltip,
    ],
    [
      "it has no probe",
      { probeId: null! },
      EMPTY,
      NO_PROBE_QUALIFIER.pendingTooltip,
    ],
    [
      "no poll has reported it yet",
      { isReachable: null!, isSnmpReachable: null!, lastSnmpSeenAt: null! },
      EMPTY,
      INTERFACES_NOT_COUNTED_YET.tooltip,
    ],
    [
      "its interfaces are read again and no walk has counted them",
      { interfacesUp: null!, interfacesDown: null! },
      EMPTY,
      INTERFACES_NOT_COUNTED_YET.tooltip,
    ],
    [
      "a monitor reports for it",
      { monitoringMethod: NetworkDeviceMonitoringMethod.Monitor },
      EMPTY,
      MONITOR_BACKED_INTERFACES.tooltip,
    ],
  ])(
    "are not a zero when %s",
    (
      _: string,
      changes: Partial<NetworkDevice>,
      text: string | null,
      tooltip: string,
    ) => {
      const cell: HTMLElement = shown(changes);

      expect(cell).toHaveTextContent(text as string);
      expect(cell).not.toHaveTextContent("0");
      expect(screen.getByTitle(tooltip)).toBeInTheDocument();
    },
  );
});
