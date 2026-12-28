import { describe, expect, test } from "@jest/globals";
import {
  HOST_SERVICE_HOST_NAME_ATTRIBUTE,
  HOST_SERVICE_STATES,
  HostServiceKind,
  SYSTEMD_UNIT_ACTIVE_STATES,
  SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE,
} from "Common/Types/Monitor/HostServiceMonitors";
import {
  HOST_NAME_ATTR,
  SYSTEMD_ACTIVE_STATES,
  SYSTEMD_UNIT_ACTIVE_STATE_ATTR,
  SYSTEMD_UNIT_NAME_ATTR,
  SYSTEMD_UNIT_STATE_METRIC_NAME,
} from "../../FeatureSet/Dashboard/src/Pages/Host/Utils/SystemdUnits";
import {
  SERVICE_NAME_ATTR,
  WINDOWS_SERVICE_METRIC_NAME,
} from "../../FeatureSet/Dashboard/src/Pages/Host/Utils/WindowsServices";

/*
 * THE SERVER MATCHES A SERVICE'S MONITORS BY THE NAMES ITS PAGE READS
 * (#12433).
 *
 * A Windows service's and a systemd unit's page read the service's state
 * under the collector's metric and attribute names (Pages/Host/Utils). The
 * server, which says which monitors watch the service, and Monitor Create,
 * which builds one, read them from Common/Types/Monitor/HostServiceMonitors.
 * A name changed on one side and not the other would list no monitor, or
 * build one that watches nothing: these hold the two to the same words.
 */

describe("the names the server matches a service's monitors by", () => {
  test("a Windows service: windows.service.status, named by `name`", () => {
    expect(HOST_SERVICE_STATES[HostServiceKind.WindowsService].metricName).toBe(
      WINDOWS_SERVICE_METRIC_NAME,
    );
    expect(
      HOST_SERVICE_STATES[HostServiceKind.WindowsService].nameAttribute,
    ).toBe(SERVICE_NAME_ATTR);
  });

  test("a systemd unit: systemd.unit.state, named by its resource attribute, on its active state", () => {
    const state: (typeof HOST_SERVICE_STATES)[HostServiceKind.SystemdUnit] =
      HOST_SERVICE_STATES[HostServiceKind.SystemdUnit];

    expect(state.metricName).toBe(SYSTEMD_UNIT_STATE_METRIC_NAME);
    expect(state.nameAttribute).toBe(SYSTEMD_UNIT_NAME_ATTR);
    expect(state.stateAttributes).toEqual({
      [SYSTEMD_UNIT_ACTIVE_STATE_ATTR]: "active",
    });
    expect(SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE).toBe(
      SYSTEMD_UNIT_ACTIVE_STATE_ATTR,
    );
  });

  test("a unit's every active state, in the receiver's order", () => {
    expect([...SYSTEMD_UNIT_ACTIVE_STATES]).toEqual(SYSTEMD_ACTIVE_STATES);
  });

  test("the host, by the host name every series carries", () => {
    expect(HOST_SERVICE_HOST_NAME_ATTRIBUTE).toBe(HOST_NAME_ATTR);
  });
});
