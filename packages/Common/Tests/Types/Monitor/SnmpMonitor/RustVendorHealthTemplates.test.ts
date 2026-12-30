import SnmpOidListUtil from "../../../../Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import SnmpTableListUtil from "../../../../Types/Monitor/SnmpMonitor/SnmpTableListUtil";
import SnmpVendorTemplateUtil, {
  DEVICE_TEMPLATE_RULES,
  DeviceTemplateRule,
  ENTERPRISE_TEMPLATE_IDS,
  SnmpVendorTemplate,
  SnmpVendorTemplates,
} from "../../../../Types/Monitor/SnmpMonitor/SnmpVendorTemplate";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The server gives a device its maker's health template on the device's
 * first poll ("Auto-Apply Vendor Health Template"). It reads the templates,
 * and which device each is for, from a file of its own. This holds that file
 * to the list the Dashboard offers.
 */
const CRATE_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../../../rust/crates/ou-network-events",
);
const SERVER_FILE: string = path.join(
  CRATE_DIRECTORY,
  "src/vendor_health_templates.json",
);

interface Device {
  sysObjectId: string;
  sysDescr: string;
  templateId: string | null;
}

// The devices the server's own tests give a template.
const DEVICES: Array<Device> = JSON.parse(
  fs.readFileSync(
    path.join(
      CRATE_DIRECTORY,
      "tests/fixtures/node_vendor_health_devices.json",
    ),
    "utf8",
  ),
) as Array<Device>;

const NO_LIMIT: { max: number; label: string } = { max: Infinity, label: "" };

const expectedFile: () => string = (): string => {
  const templates: Array<unknown> = SnmpVendorTemplates.map(
    (template: SnmpVendorTemplate): unknown => {
      return {
        id: template.id,
        // As a device keeps them once they are saved.
        oids: SnmpOidListUtil.validateOidList(template.oids, NO_LIMIT),
        tables: SnmpTableListUtil.validateTableList(template.tables, NO_LIMIT),
      };
    },
  );
  const rules: Array<unknown> = DEVICE_TEMPLATE_RULES.map(
    (rule: DeviceTemplateRule): unknown => {
      return {
        templateId: rule.templateId,
        enterprise: rule.enterprise,
        sysObjectIdPrefix: rule.sysObjectIdPrefix,
        sysObjectIds: rule.sysObjectIds && [...rule.sysObjectIds],
        // As Rust writes it, matching letters and digits of ASCII only.
        sysDescrPattern:
          rule.sysDescrPattern &&
          `(?${rule.sysDescrPattern.flags}-u)${rule.sysDescrPattern.source}`,
      };
    },
  );

  return `${JSON.stringify(
    { templates, rules, enterprises: ENTERPRISE_TEMPLATE_IDS },
    null,
    1,
  )}\n`;
};

describe("the Rust server's copy of the makers' health templates", () => {
  test("rust/crates/ou-network-events/src/vendor_health_templates.json is the list", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_VENDOR_TEMPLATES"] === "1") {
      fs.writeFileSync(SERVER_FILE, expected);
    }

    // Written again with UPDATE_RUST_VENDOR_TEMPLATES=1 npx jest RustVendorHealthTemplates.
    expect(fs.readFileSync(SERVER_FILE, "utf8")).toBe(expected);
  });

  test("the devices of the server's tests are given the templates they are given here", () => {
    for (const device of DEVICES) {
      expect({
        ...device,
        templateId: SnmpVendorTemplateUtil.matchDevice(device)?.id || null,
      }).toEqual(device);
    }

    const given: Set<string | null> = new Set(
      DEVICES.map((device: Device): string | null => {
        return device.templateId;
      }),
    );

    for (const templateId of [
      ...DEVICE_TEMPLATE_RULES.map((rule: DeviceTemplateRule): string => {
        return rule.templateId;
      }),
      ...Object.values(ENTERPRISE_TEMPLATE_IDS),
    ]) {
      expect(given).toContain(templateId);
    }
  });
});
