import { describe, expect, test } from "@jest/globals";
import {
  SETTINGS,
  SETTING_GROUPS,
  SETTING_PREFIXES,
  getSettingDefinition,
  getSettingGroup,
  getSettingPrefix,
  isRegisteredSetting,
} from "../../../Server/Config/Settings";
import {
  SettingValueState,
  readSettingValue,
} from "../../../Server/Config/SettingValues";
import {
  SECRET_LOOKING_NAME,
  SettingDefinition,
  SettingGroupDefinition,
  SettingOwner,
  SettingReader,
  SettingRestart,
  SettingTemplatePart,
  SettingType,
  getSettingHelmValues,
  getSettingOwner,
  getSettingReaders,
  getSettingRestart,
  isSecretSetting,
} from "../../../Types/Configuration/Setting";

/*
 * The list of every setting OneUptime reads (#12879) is what the ADVANCED
 * part of config.example.env, the docs' settings reference, the install
 * scripts' checks, the support bundle and the Configuration page are made
 * from, so a mistake in it is a mistake in each of them. These hold the
 * list to what it says of itself.
 */

const NAME: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

const namesOf: (settings: ReadonlyArray<SettingDefinition>) => Array<string> = (
  settings: ReadonlyArray<SettingDefinition>,
): Array<string> => {
  return settings.map((setting: SettingDefinition): string => {
    return setting.name;
  });
};

describe("the list of every setting", () => {
  test("holds hundreds of settings, each once, by its environment variable's name", () => {
    const names: Array<string> = namesOf(SETTINGS);

    expect(names.length).toBeGreaterThan(800);
    expect(
      names.filter((name: string, index: number): boolean => {
        return names.indexOf(name) !== index;
      }),
    ).toEqual([]);
    expect(
      names.filter((name: string): boolean => {
        return !NAME.test(name);
      }),
    ).toEqual([]);
  });

  test("names each group once, with a heading", () => {
    const ids: Array<string> = SETTING_GROUPS.map(
      (group: SettingGroupDefinition): string => {
        return group.id;
      },
    );

    expect(new Set(ids).size).toBe(ids.length);

    const anchor: RegExp = /^[a-z][a-z0-9-]*$/;

    for (const group of SETTING_GROUPS) {
      expect({
        id: group.id,
        isAnchor: anchor.test(group.id),
      }).toEqual({ id: group.id, isAnchor: true });
      expect(group.title.trim()).not.toBe("");
      expect(group.settings.length).toBeGreaterThan(0);
    }
  });

  test("finds a setting and its group by name", () => {
    expect(getSettingDefinition("LOG_LEVEL")?.type).toBe(SettingType.Enum);
    expect(getSettingGroup("LOG_LEVEL")?.id).toBe("own-logs");
    expect(getSettingDefinition("NOT_A_SETTING")).toBeUndefined();
    expect(getSettingGroup("NOT_A_SETTING")).toBeUndefined();
  });

  test("knows a family's names by their beginning, but a setting listed by name is that setting", () => {
    expect(getSettingPrefix("OTEL_EXPORTER_OTLP_ENDPOINT")?.prefix).toBe(
      "OTEL_",
    );
    expect(isRegisteredSetting("AWS_SOME_NEW_SDK_SETTING")).toBe(true);
    expect(isRegisteredSetting("PROVISON_SSL")).toBe(false);
    // The app's own setting, though it begins as the probes' family does.
    expect(
      getSettingDefinition("PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS"),
    ).toBeDefined();
    expect(
      getSettingDefinition("PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS")?.readBy,
    ).toBeUndefined();

    for (const family of SETTING_PREFIXES) {
      expect(family.prefix).toMatch(/^[A-Z][A-Z0-9_]*$/);
      expect(family.description.trim()).not.toBe("");
      expect(family.readBy.length).toBeGreaterThan(0);
    }
  });
});

describe("each setting's type, default and the values it takes", () => {
  test("a word of a few lists them, and its other spellings name one of them", () => {
    for (const setting of SETTINGS) {
      if (setting.type !== SettingType.Enum) {
        expect({ name: setting.name, values: setting.values }).toEqual({
          name: setting.name,
          values: undefined,
        });
        continue;
      }

      const values: ReadonlyArray<string> = setting.values || [];

      // INBOUND_EMAIL_PROVIDER takes one, SendGrid, until a second provider comes.
      expect({ name: setting.name, count: values.length >= 1 }).toEqual({
        name: setting.name,
        count: true,
      });
      expect(new Set(values).size).toBe(values.length);

      for (const target of Object.values(setting.aliases || {})) {
        expect({
          name: setting.name,
          target,
          known: values.includes(target),
        }).toEqual({
          name: setting.name,
          target,
          known: true,
        });
      }
    }
  });

  test("a default is a value the setting reads as written", () => {
    const unread: Array<string> = [];

    for (const setting of SETTINGS) {
      if (setting.defaultValue === undefined || setting.defaultValue === "") {
        continue;
      }

      const reading: ReturnType<typeof readSettingValue> = readSettingValue(
        setting,
        setting.defaultValue,
      );

      if (reading.state !== SettingValueState.Valid) {
        unread.push(`${setting.name}=${setting.defaultValue}`);
      }
    }

    expect(unread).toEqual([]);
  });

  test("bounds are on numbers only, and the smallest is not above the largest", () => {
    for (const setting of SETTINGS) {
      const isNumber: boolean =
        setting.type === SettingType.Integer ||
        setting.type === SettingType.Number ||
        setting.type === SettingType.Duration;

      if (!isNumber) {
        expect({
          name: setting.name,
          min: setting.min,
          max: setting.max,
        }).toEqual({ name: setting.name, min: undefined, max: undefined });
        continue;
      }

      if (setting.min !== undefined && setting.max !== undefined) {
        expect({
          name: setting.name,
          ordered: setting.min <= setting.max,
        }).toEqual({
          name: setting.name,
          ordered: true,
        });
      }
    }
  });

  test("what config.example.env ships for a setting it sets is a value the setting reads", () => {
    const unread: Array<string> = [];

    for (const setting of SETTINGS) {
      const line: SettingDefinition["template"] = setting.template;

      if (!line || line.isCommentedOut || line.value === "") {
        continue;
      }

      // The file holds some values in quotes, as bash reads them.
      const value: string = line.value.replace(/^"(.*)"$/, "$1");

      if (
        readSettingValue(setting, value).state === SettingValueState.Invalid
      ) {
        unread.push(`${setting.name}=${line.value}`);
      }
    }

    expect(unread).toEqual([]);
  });

  test("a setting another one replaced names a setting of the list", () => {
    for (const setting of SETTINGS) {
      if (setting.replacedBy !== undefined) {
        expect({
          name: setting.name,
          replacedBy: getSettingDefinition(setting.replacedBy)?.name,
        }).toEqual({ name: setting.name, replacedBy: setting.replacedBy });
      }
    }
  });
});

describe("secrets", () => {
  test("a password, key or token is a secret unless the list says its value is none", () => {
    expect(isSecretSetting(getSettingDefinition("ENCRYPTION_SECRET")!)).toBe(
      true,
    );
    expect(isSecretSetting(getSettingDefinition("DATABASE_PASSWORD")!)).toBe(
      true,
    );
    // Counted per feed token, and a small number: no secret.
    expect(
      isSecretSetting(
        getSettingDefinition(
          "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
        )!,
      ),
    ).toBe(false);
    // "AUTH" only as part of "OAUTH": a switch.
    expect(isSecretSetting(getSettingDefinition("DISABLE_MCP_OAUTH")!)).toBe(
      false,
    );
    expect(isSecretSetting(getSettingDefinition("LOG_LEVEL")!)).toBe(false);
  });

  test("a setting added with a name that looks like a secret's is one, until the list says otherwise", () => {
    const added: SettingDefinition = {
      name: "SOME_SERVICE_API_TOKEN",
      type: SettingType.String,
    };

    expect(SECRET_LOOKING_NAME.test(added.name)).toBe(true);
    expect(isSecretSetting(added)).toBe(true);
    expect(isSecretSetting({ ...added, isSecret: false })).toBe(false);
    expect(
      isSecretSetting({ name: "SOME_SWITCH", type: SettingType.Secret }),
    ).toBe(true);
  });

  test("config.example.env ships no secret: each is empty, or a placeholder npm start replaces", () => {
    const shipped: Array<string> = [];

    for (const setting of SETTINGS) {
      const line: SettingDefinition["template"] = setting.template;

      if (
        !isSecretSetting(setting) ||
        !line ||
        line.isCommentedOut ||
        line.value === "" ||
        line.value.includes("please-change-this")
      ) {
        continue;
      }

      shipped.push(`${setting.name}=${line.value}`);
    }

    /*
     * The webhook addresses, a probe's name and the like are kept from
     * anything a page shows by their names, but config.example.env ships
     * an example for some: none of them is a password, key or token.
     */
    for (const entry of shipped) {
      expect(entry).not.toMatch(/PASSWORD=|SECRET=|_KEY=|TOKEN=/);
    }
  });
});

describe("what reads a setting, whose it is, and what a change needs", () => {
  test("each falls back to the app, OneUptime's, and a restart", () => {
    const setting: SettingDefinition = {
      name: "SOME_SETTING",
      type: SettingType.String,
    };

    expect(getSettingReaders(setting)).toEqual([SettingReader.App]);
    expect(getSettingOwner(setting)).toBe(SettingOwner.OneUptime);
    expect(getSettingRestart(setting)).toBe(SettingRestart.Process);
    expect(getSettingHelmValues(setting)).toEqual([]);
    expect(getSettingHelmValues({ ...setting, helm: "a.b" })).toEqual(["a.b"]);
    expect(getSettingHelmValues({ ...setting, helm: ["a", "b"] })).toEqual([
      "a",
      "b",
    ]);
    expect(getSettingHelmValues({ ...setting, helm: null })).toEqual([]);
  });

  test("the system's names and those OneUptime sets for each container are never set by a template: at most explained, commented out", () => {
    for (const setting of SETTINGS) {
      if (getSettingOwner(setting) === SettingOwner.OneUptime) {
        continue;
      }

      expect({
        name: setting.name,
        isSet: Boolean(setting.template && !setting.template.isCommentedOut),
      }).toEqual({ name: setting.name, isSet: false });
    }

    // RECEIVES_INGRESS_TRAFFIC is explained in config.example.env, and set by the Helm chart alone.
    expect(
      getSettingDefinition("RECEIVES_INGRESS_TRAFFIC")?.template
        ?.isCommentedOut,
    ).toBe(true);
  });

  test("the groups no template writes hold only the system's names and those OneUptime sets", () => {
    for (const group of SETTING_GROUPS) {
      if (group.template !== null) {
        continue;
      }

      for (const setting of group.settings) {
        expect({ name: setting.name, owner: getSettingOwner(setting) }).toEqual(
          {
            name: setting.name,
            owner: expect.not.stringMatching(/^oneuptime$/),
          },
        );
      }
    }
  });

  test("a setting with a line in a template is in a group a template writes", () => {
    for (const setting of SETTINGS) {
      if (!setting.template) {
        continue;
      }

      expect({
        name: setting.name,
        part: Object.values(SettingTemplatePart).includes(
          getSettingGroup(setting.name)?.template as SettingTemplatePart,
        ),
      }).toEqual({ name: setting.name, part: true });
    }
  });

  test("a starting value and a setting over a page each name an Admin Dashboard page", () => {
    for (const setting of SETTINGS) {
      for (const page of [setting.startingValueOf, setting.overridesPage]) {
        if (page !== undefined) {
          expect({ name: setting.name, page }).toEqual({
            name: setting.name,
            page: expect.stringMatching(/^\/admin\//),
          });
        }
      }
    }

    expect(getSettingDefinition("SERVER_PRODUCTS")?.startingValueOf).toBe(
      "/admin/settings/products",
    );
    expect(getSettingRestart(getSettingDefinition("SERVER_PRODUCTS")!)).toBe(
      SettingRestart.Live,
    );
  });
});
