import { describe, expect, test } from "@jest/globals";
import {
  DEVICE_SNMP_PORT_DESCRIPTION,
  getNetworkDeviceSnmpFormFields,
  getSnmpConfigFormFields,
  MAXIMUM_SNMP_PORT,
  MINIMUM_SNMP_PORT,
  SNMP_V3_CONTEXT_FIELD_TITLE,
  SnmpConfigFormFieldOptions,
  validateSnmpPort,
} from "../../FeatureSet/Dashboard/src/Pages/NetworkDevice/SnmpConfigFormFields";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Field, {
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { JSONObject } from "Common/Types/JSON";
import SnmpVersion from "Common/Types/Monitor/SnmpMonitor/SnmpVersion";
import SnmpSecurityLevel from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import SnmpAuthProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import fs from "fs";
import path from "path";

/*
 * These tests pin the SNMP section of the Create/Edit Network Device forms.
 *
 * Customer report: a device created with SNMP v3 re-opens on "Edit Network
 * Device" showing the v2 view — the community string field is visible and the
 * v3 auth/privacy fields are gone, so the credentials can be neither read nor
 * re-entered. The reveal logic is the `showIf` predicate on each field, which
 * is evaluated against the values the edit form hydrates from the stored
 * device, so these tests drive `showIf` with the shapes the database can
 * actually hold.
 *
 * The SNMP version is persisted as a free-text column with no enum coercion,
 * and two spellings exist in the codebase: the dropdown writes the enum KEYS
 * ("V1"/"V2c"/"V3") while SnmpVersion's enum VALUES are "1"/"2c"/"3". The
 * server tolerates both (NetworkDeviceHydrationUtil.parseSnmpVersion), so the
 * form must tolerate both too — anything else strands a device in the wrong
 * view.
 */

const FIELD_KEY_SNMP_VERSION: string = "snmpVersion";
const FIELD_KEY_COMMUNITY: string = "snmpCommunityString";
const FIELD_KEY_SECURITY_LEVEL: string = "snmpV3SecurityLevel";
const FIELD_KEY_USERNAME: string = "snmpV3Username";
const FIELD_KEY_AUTH_PROTOCOL: string = "snmpV3AuthProtocol";
const FIELD_KEY_AUTH_KEY: string = "snmpV3AuthKey";
const FIELD_KEY_PRIV_PROTOCOL: string = "snmpV3PrivProtocol";
const FIELD_KEY_PRIV_KEY: string = "snmpV3PrivKey";
const FIELD_KEY_PORT: string = "snmpPort";

const V3_ONLY_FIELDS: Array<string> = [
  FIELD_KEY_SECURITY_LEVEL,
  FIELD_KEY_USERNAME,
];
const AUTH_FIELDS: Array<string> = [
  FIELD_KEY_AUTH_PROTOCOL,
  FIELD_KEY_AUTH_KEY,
];
const PRIV_FIELDS: Array<string> = [
  FIELD_KEY_PRIV_PROTOCOL,
  FIELD_KEY_PRIV_KEY,
];

function getFieldKey(field: Field<NetworkDevice>): string {
  return Object.keys(field.field || {})[0] as string;
}

function getField(key: string): Field<NetworkDevice> {
  const field: Field<NetworkDevice> | undefined =
    getSnmpConfigFormFields().find((item: Field<NetworkDevice>) => {
      return getFieldKey(item) === key;
    });

  if (!field) {
    throw new Error(`SNMP form field "${key}" not found`);
  }

  return field;
}

/*
 * A field with no showIf is unconditionally visible; that is the same
 * "is this rendered?" question BasicForm asks when it filters formFields.
 */
function isFieldVisible(
  key: string,
  values: FormValues<NetworkDevice>,
): boolean {
  const field: Field<NetworkDevice> = getField(key);

  if (!field.showIf) {
    return true;
  }

  return field.showIf(values);
}

function visibleFieldKeys(values: FormValues<NetworkDevice>): Array<string> {
  return getSnmpConfigFormFields()
    .filter((field: Field<NetworkDevice>) => {
      return !field.showIf || field.showIf(values);
    })
    .map((field: Field<NetworkDevice>) => {
      return getFieldKey(field);
    });
}

/*
 * Mirrors what the edit form actually holds: ModelForm fetches the device,
 * rebuilds it with BaseModel.fromJSON, and BasicModelForm spreads that model
 * instance into the form values that showIf receives.
 */
function buildEditFormValues(device: JSONObject): FormValues<NetworkDevice> {
  const model: NetworkDevice = BaseModel.fromJSON(
    {
      _id: "3f1b6b0e-0000-4000-8000-000000000001",
      name: "Router 01",
      hostname: "10.0.0.1",
      ...device,
    },
    NetworkDevice,
  ) as NetworkDevice;

  return { ...model } as FormValues<NetworkDevice>;
}

function dropdownValuesOf(key: string): Array<string> {
  const options: Array<DropdownOption> = (getField(key).dropdownOptions ||
    []) as Array<DropdownOption>;

  return options.map((option: DropdownOption) => {
    return option.value as string;
  });
}

describe("getSnmpConfigFormFields — field inventory", () => {
  test("exposes every SNMP connection and v3 credential field", () => {
    const keys: Array<string> = getSnmpConfigFormFields().map(
      (field: Field<NetworkDevice>) => {
        return getFieldKey(field);
      },
    );

    expect(keys).toEqual([
      FIELD_KEY_SNMP_VERSION,
      FIELD_KEY_COMMUNITY,
      FIELD_KEY_SECURITY_LEVEL,
      FIELD_KEY_USERNAME,
      FIELD_KEY_AUTH_PROTOCOL,
      FIELD_KEY_AUTH_KEY,
      FIELD_KEY_PRIV_PROTOCOL,
      FIELD_KEY_PRIV_KEY,
      FIELD_KEY_PORT,
    ]);
  });

  test("returns a fresh array each call so the two forms cannot mutate each other", () => {
    const first: Array<Field<NetworkDevice>> = getSnmpConfigFormFields();
    const second: Array<Field<NetworkDevice>> = getSnmpConfigFormFields();

    expect(first).not.toBe(second);
    expect(first[0]).not.toBe(second[0]);
  });

  /*
   * Regression: Password wraps the value in a one-way HashedString, so the
   * probe could never read the real secret back. Secrets here must round-trip,
   * which is what EncryptedText does.
   */
  test.each([
    [FIELD_KEY_COMMUNITY],
    [FIELD_KEY_AUTH_KEY],
    [FIELD_KEY_PRIV_KEY],
  ])(
    "%s is EncryptedText so the secret round-trips to the probe",
    (key: string) => {
      expect(getField(key).fieldType).toBe(FormFieldSchemaType.EncryptedText);
      expect(getField(key).fieldType).not.toBe(FormFieldSchemaType.Password);
    },
  );

  test("the version dropdown offers exactly V1, V2c and V3", () => {
    expect(getField(FIELD_KEY_SNMP_VERSION).dropdownOptions).toEqual([
      { label: "V1", value: "V1" },
      { label: "V2c", value: "V2c" },
      { label: "V3", value: "V3" },
    ]);
  });

  test("the v3 protocol dropdowns offer the values the probe knows how to map", () => {
    expect(dropdownValuesOf(FIELD_KEY_AUTH_PROTOCOL)).toEqual([
      SnmpAuthProtocol.MD5,
      SnmpAuthProtocol.SHA,
      SnmpAuthProtocol.SHA256,
      SnmpAuthProtocol.SHA512,
    ]);

    expect(dropdownValuesOf(FIELD_KEY_PRIV_PROTOCOL)).toEqual([
      SnmpPrivProtocol.DES,
      SnmpPrivProtocol.AES,
      SnmpPrivProtocol.AES256,
    ]);

    expect(dropdownValuesOf(FIELD_KEY_SECURITY_LEVEL)).toEqual([
      SnmpSecurityLevel.NoAuthNoPriv,
      SnmpSecurityLevel.AuthNoPriv,
      SnmpSecurityLevel.AuthPriv,
    ]);
  });

  test("version and port are always visible regardless of version", () => {
    for (const version of ["V1", "V2c", "V3", undefined]) {
      const values: FormValues<NetworkDevice> = buildEditFormValues({
        snmpVersion: version,
      });

      expect(isFieldVisible(FIELD_KEY_SNMP_VERSION, values)).toBe(true);
      expect(isFieldVisible(FIELD_KEY_PORT, values)).toBe(true);
    }
  });

  test("the port stays optional, so the column default still applies", () => {
    expect(getField(FIELD_KEY_PORT).required).toBe(false);
    expect(getField(FIELD_KEY_PORT).placeholder).toBe("161");
  });

  test("the port field is the one carrying the validator", () => {
    expect(getField(FIELD_KEY_PORT).customValidation).toBe(validateSnmpPort);
  });

  test("the validator survives being stamped with a step", () => {
    const port: Field<NetworkDevice> | undefined = getSnmpConfigFormFields({
      stepId: "snmp",
    }).find((field: Field<NetworkDevice>) => {
      return getFieldKey(field) === FIELD_KEY_PORT;
    });

    expect(port?.customValidation).toBe(validateSnmpPort);
  });
});

/*
 * Nothing downstream bounds the port: the column is a plain nullable integer
 * defaulting to 161, and neither NetworkDeviceService nor
 * NetworkDeviceDiscoveryScanService checks it. Without a rule on the field, a
 * typo'd port was accepted by the form and only ever surfaced as a device — or
 * a whole subnet sweep — that quietly found nothing. Part of giving every
 * field in these forms something it is judged by on its own step (#3377).
 */
describe("validateSnmpPort", () => {
  function port(value: unknown): FormValues<NetworkDevice> {
    return { snmpPort: value } as FormValues<NetworkDevice>;
  }

  test.each([
    ["the SNMP default", 161],
    ["the SNMP trap port", 162],
    ["the lowest usable port", MINIMUM_SNMP_PORT],
    ["the highest usable port", MAXIMUM_SNMP_PORT],
    ["a high port", 16161],
    ["a numeric string, as a Number input hands it back", "161"],
    ["a numeric string with padding", " 161 "],
  ])("%s is accepted", (_label: string, value: unknown) => {
    expect(validateSnmpPort(port(value))).toBeNull();
  });

  test.each([
    ["an absent key", undefined],
    ["an explicit null", null],
    ["an empty box", ""],
  ])(
    "%s says nothing, because the field is optional",
    (_label: string, value: unknown) => {
      expect(validateSnmpPort(port(value))).toBeNull();
    },
  );

  test("a form with no snmpPort key at all is handled", () => {
    expect(validateSnmpPort({} as FormValues<NetworkDevice>)).toBeNull();
  });

  test.each([
    ["zero", 0],
    ["a negative port", -1],
    ["one past the top of the range", MAXIMUM_SNMP_PORT + 1],
    ["a wildly out-of-range port", 999999],
  ])("%s is refused and names the range", (_label: string, value: unknown) => {
    const message: string | null = validateSnmpPort(port(value));

    expect(message).toContain(String(MINIMUM_SNMP_PORT));
    expect(message).toContain(String(MAXIMUM_SNMP_PORT));
  });

  /*
   * The reason this is a customValidation rather than a `validation: {
   * minValue, maxValue }` block: the built-in bounds check runs the value
   * through parseInt, so "161.5" reads as 161, clears both bounds, and then
   * fails the INSERT against an integer column.
   */
  test.each([
    ["a fractional port inside the range", 161.5],
    ["a fractional port as a string", "161.5"],
    ["a fraction that truncates into range", 65535.9],
  ])("%s is refused as not whole", (_label: string, value: unknown) => {
    expect(validateSnmpPort(port(value))).toContain("whole number");
  });

  test.each([
    ["letters", "abc"],
    ["a partly numeric string", "161x"],
    ["an infinity", Infinity],
    ["a NaN", Number.NaN],
    ["an object", {}],
  ])("%s is refused rather than ignored", (_label: string, value: unknown) => {
    expect(validateSnmpPort(port(value))).not.toBeNull();
  });

  test("nothing here throws, whatever the value", () => {
    for (const value of [{}, [], true, false, "", "  ", -0]) {
      expect(() => {
        return validateSnmpPort(port(value));
      }).not.toThrow();
    }
  });
});

describe("getSnmpConfigFormFields — v1/v2c reveal", () => {
  test.each([["V1"], ["V2c"]])(
    "%s shows the community string and hides every v3 field",
    (version: string) => {
      const values: FormValues<NetworkDevice> = buildEditFormValues({
        snmpVersion: version,
      });

      expect(isFieldVisible(FIELD_KEY_COMMUNITY, values)).toBe(true);

      for (const key of [...V3_ONLY_FIELDS, ...AUTH_FIELDS, ...PRIV_FIELDS]) {
        expect(isFieldVisible(key, values)).toBe(false);
      }
    },
  );

  test("a device with no stored version falls back to the v2c view", () => {
    const values: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: undefined,
    });

    expect(isFieldVisible(FIELD_KEY_COMMUNITY, values)).toBe(true);
    expect(isFieldVisible(FIELD_KEY_SECURITY_LEVEL, values)).toBe(false);
  });
});

describe("getSnmpConfigFormFields — v3 reveal on the edit screen", () => {
  /*
   * The customer's report, stated as a contract: whatever spelling of "v3" the
   * device carries, re-opening the edit screen must offer the v3 credentials
   * and must not offer the community string.
   *
   * "V3" is what the dropdown writes. "3" is SnmpVersion.V3 — the enum value
   * the server-side types use and which parseSnmpVersion already accepts. "v3"
   * covers case drift. All three must reveal the v3 section.
   */
  test.each([["V3"], [SnmpVersion.V3], ["v3"]])(
    "a device stored with snmpVersion=%s reveals the v3 credential fields",
    (version: string) => {
      const values: FormValues<NetworkDevice> = buildEditFormValues({
        snmpVersion: version,
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
        snmpV3Username: "monitoring",
        snmpV3AuthProtocol: SnmpAuthProtocol.SHA,
        snmpV3AuthKey: "auth-passphrase",
        snmpV3PrivProtocol: SnmpPrivProtocol.AES,
        snmpV3PrivKey: "priv-passphrase",
      });

      expect(isFieldVisible(FIELD_KEY_SECURITY_LEVEL, values)).toBe(true);
      expect(isFieldVisible(FIELD_KEY_USERNAME, values)).toBe(true);
    },
  );

  test.each([["V3"], [SnmpVersion.V3], ["v3"]])(
    "a device stored with snmpVersion=%s hides the community string",
    (version: string) => {
      const values: FormValues<NetworkDevice> = buildEditFormValues({
        snmpVersion: version,
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
        snmpV3Username: "monitoring",
      });

      expect(isFieldVisible(FIELD_KEY_COMMUNITY, values)).toBe(false);
    },
  );

  test.each([["V3"], [SnmpVersion.V3], ["v3"]])(
    "a device stored with snmpVersion=%s at authPriv reveals the auth AND privacy fields",
    (version: string) => {
      const values: FormValues<NetworkDevice> = buildEditFormValues({
        snmpVersion: version,
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
        snmpV3Username: "monitoring",
        snmpV3AuthProtocol: SnmpAuthProtocol.SHA,
        snmpV3AuthKey: "auth-passphrase",
        snmpV3PrivProtocol: SnmpPrivProtocol.AES,
        snmpV3PrivKey: "priv-passphrase",
      });

      for (const key of [...AUTH_FIELDS, ...PRIV_FIELDS]) {
        expect(isFieldVisible(key, values)).toBe(true);
      }
    },
  );

  /*
   * The exact screen in the customer's screenshot: an authPriv v3 device whose
   * edit form must offer every credential input and no community string.
   */
  test.each([["V3"], [SnmpVersion.V3]])(
    "the full authPriv v3 edit screen (snmpVersion=%s) renders the v3 section, not the v2 one",
    (version: string) => {
      const values: FormValues<NetworkDevice> = buildEditFormValues({
        snmpVersion: version,
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
        snmpV3Username: "monitoring",
        snmpV3AuthProtocol: SnmpAuthProtocol.SHA,
        snmpV3AuthKey: "auth-passphrase",
        snmpV3PrivProtocol: SnmpPrivProtocol.AES,
        snmpV3PrivKey: "priv-passphrase",
        snmpPort: 161,
      });

      expect(visibleFieldKeys(values)).toEqual([
        FIELD_KEY_SNMP_VERSION,
        FIELD_KEY_SECURITY_LEVEL,
        FIELD_KEY_USERNAME,
        FIELD_KEY_AUTH_PROTOCOL,
        FIELD_KEY_AUTH_KEY,
        FIELD_KEY_PRIV_PROTOCOL,
        FIELD_KEY_PRIV_KEY,
        FIELD_KEY_PORT,
      ]);
    },
  );
});

describe("getSnmpConfigFormFields — v3 security level gating", () => {
  test("noAuthNoPriv asks for no keys the operator does not have", () => {
    const values: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: "V3",
      snmpV3SecurityLevel: SnmpSecurityLevel.NoAuthNoPriv,
      snmpV3Username: "monitoring",
    });

    expect(isFieldVisible(FIELD_KEY_USERNAME, values)).toBe(true);

    for (const key of [...AUTH_FIELDS, ...PRIV_FIELDS]) {
      expect(isFieldVisible(key, values)).toBe(false);
    }
  });

  test("authNoPriv reveals the auth fields but not the privacy fields", () => {
    const values: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: "V3",
      snmpV3SecurityLevel: SnmpSecurityLevel.AuthNoPriv,
      snmpV3Username: "monitoring",
      snmpV3AuthProtocol: SnmpAuthProtocol.SHA,
      snmpV3AuthKey: "auth-passphrase",
    });

    for (const key of AUTH_FIELDS) {
      expect(isFieldVisible(key, values)).toBe(true);
    }

    for (const key of PRIV_FIELDS) {
      expect(isFieldVisible(key, values)).toBe(false);
    }
  });

  test("a v3 device with no security level yet still asks for level and username", () => {
    const values: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: "V3",
    });

    expect(isFieldVisible(FIELD_KEY_SECURITY_LEVEL, values)).toBe(true);
    expect(isFieldVisible(FIELD_KEY_USERNAME, values)).toBe(true);
    expect(isFieldVisible(FIELD_KEY_AUTH_KEY, values)).toBe(false);
  });

  /*
   * The security level only gates the auth/priv fields when the version is
   * v3 — a v2c device carrying a stale authPriv level must never show them.
   */
  test("a stale authPriv level on a v2c device reveals nothing v3", () => {
    const values: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: "V2c",
      snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
      snmpV3Username: "monitoring",
    });

    expect(isFieldVisible(FIELD_KEY_COMMUNITY, values)).toBe(true);

    for (const key of [...V3_ONLY_FIELDS, ...AUTH_FIELDS, ...PRIV_FIELDS]) {
      expect(isFieldVisible(key, values)).toBe(false);
    }
  });
});

describe("getSnmpConfigFormFields — switching version inside an open form", () => {
  /*
   * showIf is re-evaluated against the live form values on every render, so
   * picking a version in the dropdown must swap the section immediately —
   * this is the "we're not able to re-add the v3 settings" half of the report.
   */
  test("picking V3 in an open v2c form swaps the community string for the v3 fields", () => {
    const beforeSelection: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: "V2c",
      snmpCommunityString: "public",
    });

    expect(isFieldVisible(FIELD_KEY_COMMUNITY, beforeSelection)).toBe(true);
    expect(isFieldVisible(FIELD_KEY_SECURITY_LEVEL, beforeSelection)).toBe(
      false,
    );

    const afterSelection: FormValues<NetworkDevice> = {
      ...beforeSelection,
      snmpVersion: "V3",
    } as FormValues<NetworkDevice>;

    expect(isFieldVisible(FIELD_KEY_COMMUNITY, afterSelection)).toBe(false);
    expect(isFieldVisible(FIELD_KEY_SECURITY_LEVEL, afterSelection)).toBe(true);
    expect(isFieldVisible(FIELD_KEY_USERNAME, afterSelection)).toBe(true);
  });

  test("raising the security level to authPriv reveals the privacy fields", () => {
    const values: FormValues<NetworkDevice> = {
      ...buildEditFormValues({
        snmpVersion: "V3",
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthNoPriv,
      }),
      snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
    } as FormValues<NetworkDevice>;

    for (const key of PRIV_FIELDS) {
      expect(isFieldVisible(key, values)).toBe(true);
    }
  });
});

/*
 * The Create Device, Device Settings and Discovery Scan forms are multi-step
 * wizards now, and BasicForm decides which step a field lands on purely from
 * its `stepId`: a field carrying no stepId renders on EVERY step, and a stepId
 * naming no declared step renders on NONE. So the helper has to stamp the
 * caller's step onto every field it hands back — including the v3 credentials
 * that are still hidden when the form first paints — while continuing to hand
 * back unstamped fields to any caller that renders a single-page form.
 *
 * Stamping must also be non-destructive: the step is the ONLY thing that may
 * change. If it reordered fields, dropped a showIf, or leaked into the next
 * caller's fields, the SNMP reveal contract pinned above would quietly stop
 * holding on exactly the forms real users see.
 */
describe("getSnmpConfigFormFields — form step assignment", () => {
  const STEP_ID: string = "snmp";

  function fieldsOf(
    options?: SnmpConfigFormFieldOptions,
  ): Array<Field<NetworkDevice>> {
    return getSnmpConfigFormFields(options);
  }

  function fieldKeysOf(options?: SnmpConfigFormFieldOptions): Array<string> {
    return fieldsOf(options).map((field: Field<NetworkDevice>) => {
      return getFieldKey(field);
    });
  }

  function stepIdsOf(
    options?: SnmpConfigFormFieldOptions,
  ): Array<string | undefined> {
    return fieldsOf(options).map((field: Field<NetworkDevice>) => {
      return field.stepId;
    });
  }

  function steppedField(key: string): Field<NetworkDevice> {
    const field: Field<NetworkDevice> | undefined = fieldsOf({
      stepId: STEP_ID,
    }).find((item: Field<NetworkDevice>) => {
      return getFieldKey(item) === key;
    });

    if (!field) {
      throw new Error(`SNMP form field "${key}" not found on step ${STEP_ID}`);
    }

    return field;
  }

  function steppedVisibleFieldKeys(
    values: FormValues<NetworkDevice>,
  ): Array<string> {
    return fieldsOf({ stepId: STEP_ID })
      .filter((field: Field<NetworkDevice>) => {
        return !field.showIf || field.showIf(values);
      })
      .map((field: Field<NetworkDevice>) => {
        return getFieldKey(field);
      });
  }

  test("with no options no field carries a stepId, so a single-page form is unaffected", () => {
    const stepIds: Array<string | undefined> = stepIdsOf();

    // Guards against a vacuous pass if the helper ever returns nothing.
    expect(stepIds.length).toBeGreaterThan(0);

    for (const stepId of stepIds) {
      expect(stepId).toBeUndefined();
    }
  });

  test.each([
    ["an empty options object", {}],
    ["an explicitly undefined stepId", { stepId: undefined }],
    [
      "only a community string description",
      { communityStringDescription: "Tried against every host in the subnet." },
    ],
  ])(
    "%s leaves every field unstepped",
    (_label: string, options: SnmpConfigFormFieldOptions) => {
      for (const stepId of stepIdsOf(options)) {
        expect(stepId).toBeUndefined();
      }
    },
  );

  test('with { stepId: "snmp" } every returned field carries that step', () => {
    const stepIds: Array<string | undefined> = stepIdsOf({ stepId: STEP_ID });

    expect(stepIds.length).toBe(fieldKeysOf().length);
    expect(stepIds.length).toBeGreaterThan(0);

    for (const stepId of stepIds) {
      expect(stepId).toBe(STEP_ID);
    }
  });

  /*
   * The fields the operator cannot see yet are the ones a partial stamp would
   * strand: an unstamped v3 key field would render on every step of the
   * wizard, including "Device Details".
   */
  test.each([
    [FIELD_KEY_SECURITY_LEVEL],
    [FIELD_KEY_USERNAME],
    [FIELD_KEY_AUTH_PROTOCOL],
    [FIELD_KEY_AUTH_KEY],
    [FIELD_KEY_PRIV_PROTOCOL],
    [FIELD_KEY_PRIV_KEY],
  ])(
    "%s is on the step too, even though it is hidden when the form first paints",
    (key: string) => {
      expect(steppedField(key).stepId).toBe(STEP_ID);
    },
  );

  test("the step does not change the field keys or their order", () => {
    expect(fieldKeysOf({ stepId: STEP_ID })).toEqual(fieldKeysOf());
  });

  test("the step is the only property that changes", () => {
    const plain: Array<Field<NetworkDevice>> = fieldsOf();
    const stepped: Array<Field<NetworkDevice>> = fieldsOf({ stepId: STEP_ID });

    expect(stepped).toHaveLength(plain.length);

    plain.forEach((field: Field<NetworkDevice>, index: number) => {
      const other: Field<NetworkDevice> = stepped[index]!;

      expect(getFieldKey(other)).toBe(getFieldKey(field));
      expect(other.title).toBe(field.title);
      expect(other.fieldType).toBe(field.fieldType);
      expect(other.required).toBe(field.required);
      expect(other.placeholder).toBe(field.placeholder);
      expect(other.description).toBe(field.description);
      expect(other.dropdownOptions).toEqual(field.dropdownOptions);
      // A showIf must not be gained or lost — only the step may differ.
      expect(typeof other.showIf).toBe(typeof field.showIf);
    });
  });

  test("a stepped form reveals exactly what the unstepped one reveals", () => {
    const scenarios: Array<FormValues<NetworkDevice>> = [
      buildEditFormValues({ snmpVersion: undefined }),
      buildEditFormValues({ snmpVersion: "V1" }),
      buildEditFormValues({ snmpVersion: "V2c" }),
      buildEditFormValues({
        snmpVersion: "V3",
        snmpV3SecurityLevel: SnmpSecurityLevel.NoAuthNoPriv,
      }),
      buildEditFormValues({
        snmpVersion: "V3",
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthNoPriv,
      }),
      buildEditFormValues({
        snmpVersion: SnmpVersion.V3,
        snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
      }),
    ];

    for (const values of scenarios) {
      expect(steppedVisibleFieldKeys(values)).toEqual(visibleFieldKeys(values));
    }
  });

  /*
   * Stated absolutely as well as relatively, so this cannot pass by both
   * sides being broken in the same way.
   */
  test("a stepped v2c form still shows version, community and port only", () => {
    expect(
      steppedVisibleFieldKeys(buildEditFormValues({ snmpVersion: "V2c" })),
    ).toEqual([FIELD_KEY_SNMP_VERSION, FIELD_KEY_COMMUNITY, FIELD_KEY_PORT]);
  });

  test("a stepped authPriv v3 form still shows the whole v3 section", () => {
    expect(
      steppedVisibleFieldKeys(
        buildEditFormValues({
          snmpVersion: "V3",
          snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
        }),
      ),
    ).toEqual([
      FIELD_KEY_SNMP_VERSION,
      FIELD_KEY_SECURITY_LEVEL,
      FIELD_KEY_USERNAME,
      FIELD_KEY_AUTH_PROTOCOL,
      FIELD_KEY_AUTH_KEY,
      FIELD_KEY_PRIV_PROTOCOL,
      FIELD_KEY_PRIV_KEY,
      FIELD_KEY_PORT,
    ]);
  });

  /*
   * Discovery.tsx passes both at once — the scan's own community caption and
   * its "SNMP Credentials" step. Neither option may swallow the other.
   */
  test("stepId composes with communityStringDescription", () => {
    const description: string =
      "Tried against every host in the subnet. Required for SNMP V1 and V2c. Not used for V3.";

    const fields: Array<Field<NetworkDevice>> = fieldsOf({
      communityStringDescription: description,
      stepId: STEP_ID,
    });

    for (const field of fields) {
      expect(field.stepId).toBe(STEP_ID);
    }

    const community: Field<NetworkDevice> | undefined = fields.find(
      (field: Field<NetworkDevice>) => {
        return getFieldKey(field) === FIELD_KEY_COMMUNITY;
      },
    );

    expect(community?.description).toBe(description);
    // And the default caption is genuinely different, so this asserts something.
    expect(steppedField(FIELD_KEY_COMMUNITY).description).not.toBe(description);
  });

  /*
   * Both device forms and the scan form call the helper on the same page load.
   * Stamping has to build new field objects rather than mutate the shared
   * literals, or the first stepped caller would put its step on everyone else.
   */
  test("stamping a step does not leak into a later unstepped call", () => {
    fieldsOf({ stepId: STEP_ID });

    for (const stepId of stepIdsOf()) {
      expect(stepId).toBeUndefined();
    }
  });

  test("two stepped calls do not share field objects", () => {
    const first: Array<Field<NetworkDevice>> = fieldsOf({ stepId: STEP_ID });
    const second: Array<Field<NetworkDevice>> = fieldsOf({
      stepId: "somewhere-else",
    });

    expect(first[0]).not.toBe(second[0]);
    expect(first[0]!.stepId).toBe(STEP_ID);
    expect(second[0]!.stepId).toBe("somewhere-else");
  });
});

/*
 * The tests above pin the helper, and they were green the whole time the
 * customer report was live: "Edit Network Device" on the device overview page
 * never called the helper. It hand-rolled its own three-field SNMP block, so
 * picking V3 revealed nothing and the community string it wrote went through
 * FormFieldSchemaType.Password (a one-way hash the probe can never read back).
 *
 * Testing the helper therefore proves nothing on its own — the invariant that
 * actually broke is that every SNMP form ROUTES THROUGH it. These tests read
 * the page sources to pin that, which is the only way to catch a page that
 * quietly stops calling the helper.
 *
 * Discovery.tsx is deliberately NOT in this list any more. It used to be, for
 * the good reason that the helper is authored against the SnmpConfigModelFields
 * shape both NetworkDevice and NetworkDeviceDiscoveryScan satisfy — but a scan
 * no longer collects ONE credential set. It collects an ordered LIST
 * (issue #3458), which a flat spread of nine Fields cannot express at all: a
 * Field is one value at one key. The SNMP step is now a single
 * CustomComponent bound to `snmpConfigs`, rendering SnmpConfigListEditor.
 *
 * That guarantee is REPLACED rather than dropped — see "the discovery scan's
 * SNMP step" below, which pins the wiring the scan page has instead, including
 * the same "no hand-rolled version dropdown" rule this list enforces. Deleting
 * the page from the list without replacing the rule would leave the scan form
 * free to grow its own SNMP block again, which is the exact drift this whole
 * block of tests exists to catch.
 *
 * View/Index.tsx (the device Overview) is deliberately NOT in this list
 * anymore: SNMP credentials now live only in View/Settings.tsx, and the
 * Overview's edit form carries no SNMP fields at all. A dedicated test
 * below pins that instead — the drift to catch there is an SNMP field
 * sneaking back outside the helper.
 */
const SNMP_FORM_PAGES: Array<string> = ["Devices.tsx", "View/Settings.tsx"];

/*
 * Every page that renders an SNMP credential box in any shape — the three that
 * spread the helper AND the scan page's repeated editor.
 *
 * The one-way-hash prohibition is about the CREDENTIAL, not about which
 * mechanism renders it, so it has to keep covering Discovery.tsx after that
 * page stopped spreading the helper. A community string hashed on the way in
 * is a community string the probe can never present to a device, and the
 * failure is silent: the scan runs and reports zero.
 */
const SNMP_CREDENTIAL_PAGES: Array<string> = [
  ...SNMP_FORM_PAGES,
  "Discovery.tsx",
];

// Pages that must not carry any SNMP form at all.
const SNMP_FREE_PAGES: Array<string> = ["View/Index.tsx"];

function readNetworkDevicePage(relativePath: string): string {
  return fs.readFileSync(
    path.join(
      __dirname,
      "..",
      "..",
      "FeatureSet",
      "Dashboard",
      "src",
      "Pages",
      "NetworkDevice",
      relativePath,
    ),
    "utf8",
  );
}

describe("NetworkDevice SNMP forms route through getSnmpConfigFormFields", () => {
  /*
   * The device forms spread the device's builder, which is the shared fields
   * with the device's own v3 context among them (asserted below, executed).
   */
  test.each(SNMP_FORM_PAGES)("%s spreads the shared fields", (page: string) => {
    // Matches both the bare call and the options form the pages use.
    expect(readNetworkDevicePage(page)).toContain(
      "...getNetworkDeviceSnmpFormFields(",
    );
  });

  /*
   * The signature of a hand-rolled SNMP block: its own version dropdown.
   * Only the helper is allowed to declare those options.
   */
  test.each(SNMP_FORM_PAGES)(
    "%s does not hand-roll its own SNMP version dropdown",
    (page: string) => {
      expect(readNetworkDevicePage(page)).not.toContain('value: "V2c"');
    },
  );

  /*
   * Password hashes one-way, so a community string or v3 key saved through it
   * is unusable by the probe. The helper uses EncryptedText, which round-trips.
   */
  test.each(SNMP_CREDENTIAL_PAGES)(
    "%s does not put SNMP credentials behind a one-way hash",
    (page: string) => {
      expect(readNetworkDevicePage(page)).not.toContain(
        "FormFieldSchemaType.Password",
      );
    },
  );
});

/*
 * A device's SNMP fields: the shared ones, and the SNMPv3 context the device
 * is polled in (#11014) - a Brocade Virtual Fabric's logical switch answers
 * only in its own context, "VF:<fabric ID>". It says which switch the device
 * is, not who reads it, so it is the device's alone: the discovery scan and
 * the credential profiles never ask it.
 */
describe("getNetworkDeviceSnmpFormFields — the device's v3 context", () => {
  const FIELD_KEY_CONTEXT: string = "snmpV3ContextName";

  function deviceFields(
    options?: SnmpConfigFormFieldOptions,
  ): Array<Field<NetworkDevice>> {
    return getNetworkDeviceSnmpFormFields(options) as Array<
      Field<NetworkDevice>
    >;
  }

  function contextField(
    options?: SnmpConfigFormFieldOptions,
  ): Field<NetworkDevice> {
    const field: Field<NetworkDevice> | undefined = deviceFields(options).find(
      (item: Field<NetworkDevice>) => {
        return getFieldKey(item) === FIELD_KEY_CONTEXT;
      },
    );

    if (!field) {
      throw new Error("The device's SNMP fields carry no v3 context");
    }

    return field;
  }

  test("is the shared fields in their order, with the context after the v3 keys and before the port", () => {
    expect(deviceFields().map(getFieldKey)).toEqual([
      FIELD_KEY_SNMP_VERSION,
      FIELD_KEY_COMMUNITY,
      FIELD_KEY_SECURITY_LEVEL,
      FIELD_KEY_USERNAME,
      FIELD_KEY_AUTH_PROTOCOL,
      FIELD_KEY_AUTH_KEY,
      FIELD_KEY_PRIV_PROTOCOL,
      FIELD_KEY_PRIV_KEY,
      FIELD_KEY_CONTEXT,
      FIELD_KEY_PORT,
    ]);
  });

  test("the shared fields are the same fields, untouched", () => {
    const shared: Array<Field<NetworkDevice>> = getSnmpConfigFormFields();
    const device: Array<Field<NetworkDevice>> = deviceFields().filter(
      (field: Field<NetworkDevice>) => {
        return getFieldKey(field) !== FIELD_KEY_CONTEXT;
      },
    );

    expect(device.map(getFieldKey)).toEqual(shared.map(getFieldKey));

    for (let index: number = 0; index < shared.length; index++) {
      expect(device[index]!.title).toBe(shared[index]!.title);
      expect(device[index]!.fieldType).toBe(shared[index]!.fieldType);
      expect(device[index]!.required).toEqual(shared[index]!.required);
    }
  });

  // The port is the device's as its context is (#20657), but a scan has one too.
  test("the device's port says when its credential profile's is used", () => {
    const port: Field<NetworkDevice> | undefined = deviceFields({
      stepId: "snmp",
    }).find((field: Field<NetworkDevice>) => {
      return getFieldKey(field) === FIELD_KEY_PORT;
    });

    expect(port?.description).toBe(DEVICE_SNMP_PORT_DESCRIPTION);
    expect(DEVICE_SNMP_PORT_DESCRIPTION).toContain("credential profile");
    expect(getField(FIELD_KEY_PORT).description).toBe(
      "UDP port the agent listens on. Defaults to 161.",
    );
  });

  test("the scan's and the credential profiles' shared fields never ask it", () => {
    expect(getSnmpConfigFormFields().map(getFieldKey)).not.toContain(
      FIELD_KEY_CONTEXT,
    );
  });

  test("is optional plain text, titled as the device's detail row is, with an example to copy", () => {
    const field: Field<NetworkDevice> = contextField();

    expect(field.title).toBe(SNMP_V3_CONTEXT_FIELD_TITLE);
    expect(SNMP_V3_CONTEXT_FIELD_TITLE).toBe("SNMP v3 Context");
    expect(field.fieldType).toBe(FormFieldSchemaType.Text);
    expect(field.required).toBe(false);
    expect(field.placeholder).toBe("VF:128");
    expect(field.description).toContain("VF:");
  });

  /*
   * A context is a SNMPv3 notion: v1 and v2c have none (a community string
   * stands in), so the field shows for v3 alone, and follows the version
   * when it changes inside an open form.
   */
  test.each([
    [SnmpVersion.V1, false],
    [SnmpVersion.V2c, false],
    [SnmpVersion.V3, true],
  ])("for %s, shown: %s", (version: SnmpVersion, shown: boolean) => {
    const field: Field<NetworkDevice> = contextField();

    expect(field.showIf).toBeDefined();
    expect(
      field.showIf!({ snmpVersion: version } as FormValues<NetworkDevice>),
    ).toBe(shown);
  });

  test("shown on an edit screen whose device is already on v3", () => {
    const values: FormValues<NetworkDevice> = buildEditFormValues({
      snmpVersion: SnmpVersion.V3,
      snmpV3SecurityLevel: SnmpSecurityLevel.AuthPriv,
      snmpV3Username: "oneuptime",
      snmpV3ContextName: "VF:20",
    });

    expect(contextField().showIf!(values)).toBe(true);
  });

  test("hidden with no version picked yet", () => {
    expect(contextField().showIf!({} as FormValues<NetworkDevice>)).toBe(false);
  });

  test("lands on the SNMP step with the rest, when the form has steps", () => {
    const fields: Array<Field<NetworkDevice>> = deviceFields({
      stepId: "snmp",
    });

    expect(
      fields.map((field: Field<NetworkDevice>) => {
        return field.stepId;
      }),
    ).toEqual(
      fields.map(() => {
        return "snmp";
      }),
    );
  });

  test("carries no step when the form has none", () => {
    expect(contextField().stepId).toBeUndefined();
  });

  test("folds into the same section as the rest, when the form folds them", () => {
    const section: FormFieldCollapsibleSection<NetworkDevice> = {
      id: "snmp",
      title: "SNMP",
    };

    const fields: Array<Field<NetworkDevice>> = deviceFields({
      collapsibleSection: section,
    } as unknown as SnmpConfigFormFieldOptions);

    // One section object for every field, so the form draws them as one fold.
    for (const field of fields) {
      expect(field.collapsibleSection).toBe(section);
    }
  });

  test("returns a fresh array each call", () => {
    const first: Array<Field<NetworkDevice>> = deviceFields();
    const second: Array<Field<NetworkDevice>> = deviceFields();

    expect(first).not.toBe(second);
    expect(contextField()).not.toBe(contextField());
  });

  test("the model has the column the field writes", () => {
    const device: NetworkDevice = new NetworkDevice();
    device.snmpV3ContextName = "VF:128";

    expect(device.snmpV3ContextName).toBe("VF:128");
  });
});

/*
 * The scan page's replacement guarantee.
 *
 * Discovery.tsx left SNMP_FORM_PAGES above because its SNMP step stopped
 * being nine flat fields, so "spreads the shared fields" is no longer the
 * right shape of promise for it. The promise that MATTERS is unchanged
 * though — the scan form must not grow an SNMP block of its own — so it is
 * restated here against the wiring the page actually has now.
 *
 * All four assertions are about drift a type cannot catch. A CustomComponent
 * field bound to the wrong key, or missing its customValidation, compiles
 * perfectly and produces a create form that posts a scan with no credentials
 * and validates nothing (Validation.validate skips a key the form values do
 * not carry). The App suite has no renderer — App/jest.config.json sets
 * testEnvironment "node", and App/tsconfig.json excludes FeatureSet/Dashboard
 * so the .tsx cannot even be imported — so the page is read as text, the same
 * technique the list above uses and the same one
 * AddNeighborToMonitoringWiring.test.ts uses for the topology dialog.
 */
function readNetworkDevicePageCode(relativePath: string): string {
  /*
   * Comments out, whitespace collapsed. Discovery.tsx explains this field in
   * a long comment that names getSnmpConfigFormFields, validateSnmpConfigs and
   * SnmpConfigListEditor in prose — an assertion about the code has to read
   * the code, not the commentary describing it.
   */
  return readNetworkDevicePage(relativePath)
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
}

const DISCOVERY_CODE: string = readNetworkDevicePageCode("Discovery.tsx");

/*
 * The field definition itself, sliced out of the page.
 *
 * Anchored on `field: { snmpConfigs: true` rather than on the bare column
 * name, because the page names that column a second time in the ModelTable's
 * selectMoreFields — which is a different promise, pinned elsewhere.
 */
function getSnmpConfigsFieldBlock(): string {
  const start: number = DISCOVERY_CODE.indexOf("field: { snmpConfigs: true");

  if (start === -1) {
    throw new Error(
      "Discovery.tsx no longer declares a field bound to snmpConfigs",
    );
  }

  return DISCOVERY_CODE.slice(start, start + 900);
}

describe("the discovery scan's SNMP step is the repeated editor, not the flat fields", () => {
  /*
   * The reason the page left SNMP_FORM_PAGES. Asserted explicitly so that a
   * well-meaning change putting the nine flat fields back — which would
   * silently reduce the scan to one credential set again, the whole of issue
   * #3458 — fails here rather than passing both lists.
   */
  test("the scan page no longer spreads the nine flat SNMP fields", () => {
    expect(DISCOVERY_CODE).not.toContain("...getSnmpConfigFormFields(");
  });

  test("the scan page renders the repeated SnmpConfigListEditor instead", () => {
    expect(DISCOVERY_CODE).toContain("<SnmpConfigListEditor");
    expect(DISCOVERY_CODE).toContain(
      'from "../../Components/NetworkDevice/SnmpConfigListEditor"',
    );
  });

  /*
   * The binding, all four parts of it. `snmpConfigs` is the jsonb column the
   * probe and the import path both read, "snmp" is the wizard step the editor
   * has to appear on, and CustomComponent is what lets one Field own a
   * repeated block at all.
   */
  test("the editor is bound to the snmpConfigs column on the SNMP step", () => {
    const block: string = getSnmpConfigsFieldBlock();

    expect(block).toContain("field: { snmpConfigs: true, },");
    expect(block).toContain('stepId: "snmp",');
    expect(block).toContain("fieldType: FormFieldSchemaType.CustomComponent,");
    expect(block).toContain("getCustomElement: drawSnmpConfigList(false),");
    expect(DISCOVERY_CODE).toContain("<SnmpConfigListEditor");
  });

  /*
   * Without customValidation the only rule on this field is `required`, and
   * `required` on a CustomComponent is satisfied by any non-empty value — a
   * list of ten half-filled v3 cards with no usernames included. The
   * validator delegates to SnmpScanConfigUtil, which is what the server
   * enforces with, so the sentence under the editor is the sentence the API
   * would have returned.
   */
  test("the editor's field carries the shared list validator", () => {
    const block: string = getSnmpConfigsFieldBlock();

    expect(block).toContain("customValidation: validateSnmpConfigs,");
    expect(block).toContain("required: true,");
    expect(DISCOVERY_CODE).toContain("validateSnmpConfigs,");
  });

  /*
   * The same rule SNMP_FORM_PAGES enforces for the pages that still spread
   * the helper, kept for this page by hand: the version options belong to
   * SnmpConfigFormFields, and the editor imports them from there. A literal
   * option list appearing on this page again is the signature of a
   * hand-rolled SNMP block, which is how the v3 fields went missing the first
   * time.
   */
  test("the scan page still hand-rolls no SNMP version dropdown of its own", () => {
    expect(readNetworkDevicePage("Discovery.tsx")).not.toContain(
      'value: "V2c"',
    );
  });
});

describe("NetworkDevice pages that must stay SNMP-free", () => {
  /*
   * The device Overview's edit form is basic identity only — SNMP
   * credentials are edited exclusively in Settings. If an snmp field key
   * appears here, either the form grew a hand-rolled SNMP block again or
   * credentials are being rendered outside the one page that owns them.
   */
  test.each(SNMP_FREE_PAGES)(
    "%s carries no SNMP form fields",
    (page: string) => {
      const source: string = readNetworkDevicePage(page);
      expect(source).not.toContain("...getSnmpConfigFormFields(");
      expect(source).not.toMatch(/snmp(Version|CommunityString|V3|Port)/);
    },
  );
});
