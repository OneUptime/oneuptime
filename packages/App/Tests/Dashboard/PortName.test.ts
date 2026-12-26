import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readablePortName } from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/PortName";

/*
 * THE LINE OF A PORT WHOSE NAME BECAME READABLE (issue #17787).
 *
 * Probes used to write the name of a port in hex as soon as one character of
 * it was not plain ASCII, and what they measured is stored under that. The
 * charts of a device read the hex as the text it stands for, so that such a
 * port has one line, over the time before and after.
 */

function hexOf(text: string): string {
  return Buffer.from(text, "utf8")
    .toString("hex")
    .replace(/..(?=.)/g, "$&:");
}

describe("readablePortName", () => {
  test.each([
    ["42:c3:bc:72:6f:20:32:2e:20:4f:47", "Büro 2. OG"],
    ["42:C3:BC:72:6F", "Büro"],
    [hexOf("電源障害"), "電源障害"],
    [hexOf("On battery\0"), "On battery"],
    [hexOf("Zürich\0\0"), "Zürich"],
    [hexOf("Uplink 🙂"), "Uplink 🙂"],
  ])("reads %s as %s", (written: string, name: string) => {
    expect(readablePortName(written)).toBe(name);
  });

  test.each([
    ["Gi1/0/1"],
    ["Büro 2. OG"],
    [""],
    // A hardware address, and one whose octets are all zero.
    ["00:1b:54:c2:7a:01"],
    ["00:00:00:00:00:00"],
    // Not UTF-8, and octets that are no text.
    ["47:65:72:e4:74"],
    ["1b:5b:33:31:6d:c3:bc"],
    // Plain ASCII was never written in hex: this is a name of its own.
    ["4f:6e"],
    ["42:c3:bc:"],
    ["c3"],
  ])("leaves %s as it is", (name: string) => {
    expect(readablePortName(name)).toBe(name);
  });
});

/*
 * App's node test environment cannot render the cards, so that they title a
 * line so is pinned in their source.
 */
test.each([["DeviceHealthCharts.tsx"], ["FibreChannelPortsCard.tsx"]])(
  "%s names the line of a port so",
  (file: string) => {
    const source: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../FeatureSet/Dashboard/src/Components/NetworkDevice",
        file,
      ),
      "utf8",
    );
    expect(source).toMatch(/title: [^;]*readablePortName\(/);
  },
);
