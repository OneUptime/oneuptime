import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  CONTROLLER_OFF_REASON,
  MONITOR_BACKED_REASON,
  NO_PROBE_REASON,
  POLLING_OFF_REASON,
} from "../../../Utils/NetworkDevice/NetworkDeviceRefresh";

/*
 * The refresh route is the Rust server's. A device that nothing reads is
 * refused there with the sentences the device's page knows, word for word.
 */

const SERVER: string = fs.readFileSync(
  path.resolve(
    __dirname,
    "../../../../../rust/crates/ou-domain-core/src/network_inventory/device_refresh.rs",
  ),
  "utf8",
);

describe("why a network device cannot be refreshed", () => {
  test.each<[string]>([
    [MONITOR_BACKED_REASON],
    [NO_PROBE_REASON],
    [POLLING_OFF_REASON],
    [CONTROLLER_OFF_REASON],
  ])("the server says: %s", (reason: string) => {
    expect(SERVER).toContain(JSON.stringify(reason));
  });
});
