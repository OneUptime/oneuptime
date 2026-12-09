import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  SUPPORT_BUNDLE_SETTING_KINDS,
  SUPPORT_BUNDLE_SETTING_NAMES,
  SUPPORT_BUNDLE_SETTING_NUMBERS,
  SUPPORT_BUNDLE_SETTING_SWITCHES,
  UNRECOGNIZED_SETTING_KIND,
  getSupportBundleSettings,
  summarizeSupportBundleSettings,
} from "../../API/SupportBundleSettings";
import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import { CallAndSmsProvider } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import TableColumnType from "Common/Types/Database/TableColumnType";
import MailTransportType from "Common/Types/Email/MailTransportType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import type { SpyInstance } from "jest-mock";

/*
 * THE ADMIN DASHBOARD'S SETTINGS IN THE SUPPORT BUNDLE (#12796).
 *
 * Only the settings named, and only as switches, kinds and numbers: a
 * switch can only be true or false and a number only a number, and a kind
 * is said only as one of its kind's values. So whatever an install's
 * settings hold - its SMTP server and password, its Twilio token and
 * numbers, its license key - none of it is in the bundle.
 */

const MODEL: GlobalConfig = new GlobalConfig();

const typeOf: (name: string) => TableColumnType | undefined = (
  name: string,
): TableColumnType | undefined => {
  return MODEL.getTableColumnMetadata(name)?.type;
};

// A config with every column of the model set: text to a value of its own.
const everySettingSet: () => {
  config: GlobalConfig;
  texts: Array<string>;
} = (): { config: GlobalConfig; texts: Array<string> } => {
  const config: GlobalConfig = new GlobalConfig();
  const values: Record<string, unknown> = config as unknown as Record<
    string,
    unknown
  >;
  const texts: Array<string> = [];

  for (const name of MODEL.getTableColumns().columns) {
    const type: TableColumnType | undefined = typeOf(name);

    if (type === TableColumnType.Boolean) {
      values[name] = true;
    } else if (type === TableColumnType.Number) {
      values[name] = name === "smtpPort" ? 2525 : 7;
    } else if (SUPPORT_BUNDLE_SETTING_KINDS[name as keyof GlobalConfig]) {
      values[name] = `kind-holding-text-${name}`;
      texts.push(`kind-holding-text-${name}`);
    } else {
      values[name] = `secret-or-address-of-${name}`;
      texts.push(`secret-or-address-of-${name}`);
    }
  }

  return { config, texts };
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which settings the support bundle says", () => {
  test("each switch is a column that holds true or false", () => {
    for (const name of SUPPORT_BUNDLE_SETTING_SWITCHES) {
      expect({ name, type: typeOf(name) }).toEqual({
        name,
        type: TableColumnType.Boolean,
      });
    }
  });

  test("each number is a column that holds a number, and none is part of an address", () => {
    for (const name of SUPPORT_BUNDLE_SETTING_NUMBERS) {
      expect({ name, type: typeOf(name) }).toEqual({
        name,
        type: TableColumnType.Number,
      });
      expect(name).not.toMatch(/port|host|address/i);
    }
  });

  test("each kind is a short text column, said only as one of its kind's values", () => {
    for (const [name, values] of Object.entries(SUPPORT_BUNDLE_SETTING_KINDS)) {
      expect({ name, type: typeOf(name) }).toEqual({
        name,
        type: TableColumnType.ShortText,
      });
      expect(values!.length).toBeGreaterThan(0);
    }
  });

  test("names each setting once, and none that holds an address, a name, a key, a token or a secret", () => {
    expect(new Set(SUPPORT_BUNDLE_SETTING_NAMES).size).toBe(
      SUPPORT_BUNDLE_SETTING_NAMES.length,
    );

    for (const name of SUPPORT_BUNDLE_SETTING_NAMES) {
      expect({ name, isColumn: MODEL.hasColumn(name) }).toEqual({
        name,
        isColumn: true,
      });
      expect(MODEL.getEncryptedColumns().columns).not.toContain(name);
      expect([
        TableColumnType.Email,
        TableColumnType.Phone,
        TableColumnType.HashedString,
        TableColumnType.LongText,
        TableColumnType.VeryLongText,
        TableColumnType.LongURL,
        TableColumnType.JSON,
        TableColumnType.ObjectID,
      ]).not.toContain(typeOf(name));
    }
  });
});

describe("summarizeSupportBundleSettings", () => {
  test("says the switches, kinds and numbers an install set", () => {
    const config: GlobalConfig = new GlobalConfig();

    config.disableSignup = true;
    config.requireSsoForLogin = false;
    config.requireTwoFactorAuthForMasterAdmins = true;
    config.emailServerType = EmailServerType.CustomSMTP;
    config.smtpTransportType = MailTransportType.MicrosoftGraph;
    config.callAndSmsProvider = CallAndSmsProvider.Gateway;
    config.sessionLengthInMinutes = 720;
    config.clickhouseDataPruningThresholdPercent = 85;

    const summary: JSONObject = summarizeSupportBundleSettings(config);
    const switches: JSONObject = summary["switches"] as JSONObject;
    const kinds: JSONObject = summary["kinds"] as JSONObject;
    const numbers: JSONObject = summary["numbers"] as JSONObject;

    expect(Object.keys(summary)).toEqual(["switches", "kinds", "numbers"]);
    expect(switches["disableSignup"]).toBe(true);
    expect(switches["requireSsoForLogin"]).toBe(false);
    expect(switches["requireTwoFactorAuthForMasterAdmins"]).toBe(true);
    // One the install never set is said as not set.
    expect(switches["disableMagicLinkLogin"]).toBeNull();
    expect(kinds).toMatchObject({
      emailServerType: "Custom SMTP",
      smtpTransportType: "Microsoft Graph",
      callAndSmsProvider: "Gateway",
      mailgunRegion: null,
    });
    expect(numbers["sessionLengthInMinutes"]).toBe(720);
    expect(numbers["clickhouseDataPruningThresholdPercent"]).toBe(85);
    expect(Object.keys(switches)).toEqual([...SUPPORT_BUNDLE_SETTING_SWITCHES]);
    expect(Object.keys(numbers)).toEqual([...SUPPORT_BUNDLE_SETTING_NUMBERS]);
  });

  test("a number read back as its text is a number; anything else is not set", () => {
    const config: GlobalConfig = new GlobalConfig();
    const values: Record<string, unknown> = config as unknown as Record<
      string,
      unknown
    >;

    values["postgresStorageLimitInGb"] = "250.5";
    values["postgresRetainedWalLimitInGb"] = "a lot";
    values["disableSignup"] = "true";

    const summary: JSONObject = summarizeSupportBundleSettings(config);

    expect((summary["numbers"] as JSONObject)["postgresStorageLimitInGb"]).toBe(
      250.5,
    );
    expect(
      (summary["numbers"] as JSONObject)["postgresRetainedWalLimitInGb"],
    ).toBeNull();
    expect((summary["switches"] as JSONObject)["disableSignup"]).toBeNull();
  });

  test("with every setting of an install set, says none of the text any holds", () => {
    const { config, texts } = everySettingSet();
    const serialized: string = JSON.stringify(
      summarizeSupportBundleSettings(config),
    );

    expect(texts.length).toBeGreaterThan(50);

    for (const text of texts) {
      expect(serialized).not.toContain(text);
    }

    // The SMTP port is part of an address: never said.
    expect(serialized).not.toContain("2525");
    expect(serialized).toContain(`"${UNRECOGNIZED_SETTING_KIND}"`);
  });

  test("without a config, says every setting as not set", () => {
    const summary: JSONObject = summarizeSupportBundleSettings(null);

    expect(
      Object.values(summary["switches"] as JSONObject).every(
        (value: unknown): boolean => {
          return value === null;
        },
      ),
    ).toBe(true);
  });
});

describe("getSupportBundleSettings", () => {
  test("reads the named columns of the install's one config, and no other", async () => {
    const findOneById: SpyInstance<typeof GlobalConfigService.findOneById> =
      jest
        .spyOn(GlobalConfigService, "findOneById")
        .mockResolvedValue(everySettingSet().config);

    const summary: JSONObject = await getSupportBundleSettings();

    expect(findOneById).toHaveBeenCalledTimes(1);

    const options: Parameters<typeof GlobalConfigService.findOneById>[0] =
      findOneById.mock.calls[0]![0];

    expect(options.id.toString()).toBe(ObjectID.getZeroObjectID().toString());
    expect(Object.keys(options.select || {}).sort()).toEqual(
      [...SUPPORT_BUNDLE_SETTING_NAMES].sort(),
    );
    expect(options.props).toEqual({ isRoot: true });
    expect(Object.keys(summary)).toEqual(["switches", "kinds", "numbers"]);
  });
});
