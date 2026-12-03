import { describe, expect, test } from "@jest/globals";
import ColumnLength from "../../../Types/Database/ColumnLength";
import {
  NETWORK_DEVICE_ROLE_ICONS,
  NETWORK_DEVICE_ROLE_ICON_DEFINITIONS,
  NetworkDeviceRoleIcon,
  NetworkDeviceRoleIconDefinition,
  NetworkDeviceRoleIconGroup,
  isNetworkDeviceRoleIcon,
  parseNetworkDeviceRoleIcon,
  suggestNetworkDeviceRoleIcon,
} from "../../../Types/NetworkDevice/NetworkDeviceRoleIcon";

/*
 * The device role icons (#12555): the keys a role stores, the server checks
 * and the map draws, and the words in a role's name that suggest one.
 *
 * A key is stored in NetworkDeviceRole.icon and read back by every map, so
 * the set is a contract: a key that changes or goes away leaves stored roles
 * drawing nothing. The suggestion only picks a starting icon, but it runs
 * over every role a project already has when icons arrive, so a wrong guess
 * puts the wrong picture on real maps.
 */

describe("the icon keys", () => {
  test("there are twenty-nine, one per definition", () => {
    expect(NETWORK_DEVICE_ROLE_ICONS).toHaveLength(29);
    expect(NETWORK_DEVICE_ROLE_ICONS).toHaveLength(
      NETWORK_DEVICE_ROLE_ICON_DEFINITIONS.length,
    );
  });

  test("no key is listed twice", () => {
    expect(new Set<string>(NETWORK_DEVICE_ROLE_ICONS).size).toBe(
      NETWORK_DEVICE_ROLE_ICONS.length,
    );
  });

  test("every key is lower-case words joined by hyphens, as a stored value should be", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      expect(icon).toMatch(/^[a-z0-9]+(-[a-z0-9]+)*$/);
    }
  });

  test("every key fits the column it is stored in", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      expect(icon.length).toBeLessThanOrEqual(ColumnLength.ShortText);
    }
  });

  test("the keys are the definitions' keys, in the same order", () => {
    expect(Array.from(NETWORK_DEVICE_ROLE_ICONS)).toEqual(
      NETWORK_DEVICE_ROLE_ICON_DEFINITIONS.map(
        (definition: NetworkDeviceRoleIconDefinition): string => {
          return definition.key;
        },
      ),
    );
  });

  /*
   * The picker lists the icons under a heading per group, read from this
   * order: a group split in two would draw its heading twice.
   */
  test("each group's icons sit together, in the order network, compute, endpoint, facility", () => {
    const runs: Array<NetworkDeviceRoleIconGroup> = [];
    for (const definition of NETWORK_DEVICE_ROLE_ICON_DEFINITIONS) {
      if (runs[runs.length - 1] !== definition.group) {
        runs.push(definition.group);
      }
    }
    expect(runs).toEqual(["network", "compute", "endpoint", "facility"]);
  });

  /*
   * The eleven roles every project starts with each have an icon of their
   * own among these, and the requests that led here (#12555) asked for the
   * ones below by name.
   */
  test("holds an icon for each built-in role and for the devices people asked for", () => {
    const expected: Array<string> = [
      "router",
      "switch",
      "firewall",
      "wireless-access-point",
      "load-balancer",
      "server",
      "storage",
      "printer",
      "camera",
      "ip-phone",
      "kiosk",
      "ups",
      "pos-terminal",
      "sensor",
      "iot-device",
    ];
    for (const icon of expected) {
      expect(NETWORK_DEVICE_ROLE_ICONS).toContain(icon);
    }
  });
});

describe("the suggestion keywords", () => {
  const allKeywords: Array<{ icon: string; keyword: string }> =
    NETWORK_DEVICE_ROLE_ICON_DEFINITIONS.flatMap(
      (
        definition: NetworkDeviceRoleIconDefinition,
      ): Array<{ icon: string; keyword: string }> => {
        return definition.keywords.map(
          (keyword: string): { icon: string; keyword: string } => {
            return { icon: definition.key, keyword: keyword };
          },
        );
      },
    );

  test("every icon has at least one, and its own name is among them", () => {
    for (const definition of NETWORK_DEVICE_ROLE_ICON_DEFINITIONS) {
      expect(definition.keywords.length).toBeGreaterThan(0);
      // "wireless-access-point" is suggested by "access point" and "wireless".
      const firstWord: string = definition.key.split("-")[0]!;
      const suggested: NetworkDeviceRoleIcon | undefined =
        suggestNetworkDeviceRoleIcon(definition.key.replace(/-/g, " "));
      expect({ key: definition.key, suggested: suggested }).toEqual({
        key: definition.key,
        suggested: definition.key,
      });
      expect(firstWord.length).toBeGreaterThan(0);
    }
  });

  test("are written in lower case, with no space at either end or two in a row", () => {
    for (const { keyword } of allKeywords) {
      expect(keyword).toBe(keyword.toLowerCase());
      expect(keyword).toBe(keyword.trim());
      expect(keyword).not.toMatch(/\s{2,}/);
      expect(keyword).toMatch(/^[a-z0-9 ]+$/);
    }
  });

  // A keyword two icons claim would suggest whichever is listed first.
  test("no keyword suggests two icons", () => {
    const owners: Map<string, string> = new Map<string, string>();
    for (const { icon, keyword } of allKeywords) {
      const owner: string | undefined = owners.get(keyword);
      expect({ keyword: keyword, owner: owner ?? icon }).toEqual({
        keyword: keyword,
        owner: icon,
      });
      owners.set(keyword, icon);
    }
  });
});

describe("isNetworkDeviceRoleIcon", () => {
  test("is true for every key, exactly as stored", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      expect(isNetworkDeviceRoleIcon(icon)).toBe(true);
    }
  });

  test("is false for a near miss: another case, padding, or spaces for hyphens", () => {
    expect(isNetworkDeviceRoleIcon("Kiosk")).toBe(false);
    expect(isNetworkDeviceRoleIcon(" kiosk")).toBe(false);
    expect(isNetworkDeviceRoleIcon("ip phone")).toBe(false);
    expect(isNetworkDeviceRoleIcon("ip_phone")).toBe(false);
  });

  test("is false for anything that is not a string", () => {
    expect(isNetworkDeviceRoleIcon(undefined)).toBe(false);
    expect(isNetworkDeviceRoleIcon(null)).toBe(false);
    expect(isNetworkDeviceRoleIcon(7)).toBe(false);
    expect(isNetworkDeviceRoleIcon({ icon: "kiosk" })).toBe(false);
    expect(isNetworkDeviceRoleIcon(["kiosk"])).toBe(false);
  });

  test("is false for an empty string and for a word that is no icon", () => {
    expect(isNetworkDeviceRoleIcon("")).toBe(false);
    expect(isNetworkDeviceRoleIcon("toaster")).toBe(false);
  });
});

describe("parseNetworkDeviceRoleIcon", () => {
  test("returns every key as it is", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      expect(parseNetworkDeviceRoleIcon(icon)).toBe(icon);
    }
  });

  test("forgives case and the spaces around a key, as an API client might send it", () => {
    expect(parseNetworkDeviceRoleIcon("Kiosk")).toBe("kiosk");
    expect(parseNetworkDeviceRoleIcon("  UPS  ")).toBe("ups");
    expect(parseNetworkDeviceRoleIcon("Wireless-Access-Point")).toBe(
      "wireless-access-point",
    );
    expect(parseNetworkDeviceRoleIcon("\tPOS-TERMINAL\n")).toBe("pos-terminal");
  });

  // A wrong icon is worse than none: nothing else is guessed at.
  test("guesses nothing else: a label, an underscore or a space for a hyphen is no key", () => {
    expect(parseNetworkDeviceRoleIcon("Point of sale")).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon("ip_phone")).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon("ip phone")).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon("printers")).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon("<svg onload=alert(1)>")).toBeUndefined();
  });

  test("an empty or blank value is no icon", () => {
    expect(parseNetworkDeviceRoleIcon("")).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon("   ")).toBeUndefined();
  });

  test("anything that is not a string is no icon", () => {
    expect(parseNetworkDeviceRoleIcon(undefined)).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon(null)).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon(12)).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon(true)).toBeUndefined();
    expect(parseNetworkDeviceRoleIcon({ value: "kiosk" })).toBeUndefined();
  });
});

describe("suggestNetworkDeviceRoleIcon — a role's name suggests its icon", () => {
  const cases: Array<[string, NetworkDeviceRoleIcon]> = [
    // The eleven built-in roles' names.
    ["Router", "router"],
    ["Switch", "switch"],
    ["Firewall", "firewall"],
    ["Wireless AP", "wireless-access-point"],
    ["Load Balancer", "load-balancer"],
    ["Server", "server"],
    ["Storage", "storage"],
    ["Printer", "printer"],
    ["Camera", "camera"],
    ["Phone", "ip-phone"],
    // Roles a project adds for itself, as the role page's help names them.
    ["Kiosk", "kiosk"],
    ["PoS Terminal", "pos-terminal"],
    ["SD-WAN Edge", "router"],
    ["UPS", "ups"],
    // And others.
    ["Access Point", "wireless-access-point"],
    ["Wi-Fi Extender", "wireless-access-point"],
    ["Core Switch", "switch"],
    ["Hub", "switch"],
    ["NGFW", "firewall"],
    ["5G Modem", "modem"],
    ["ISP Uplink", "internet"],
    ["AWS VPC", "cloud"],
    ["Virtual Machine", "virtual-machine"],
    ["Docker Host", "virtual-machine"],
    ["NAS", "storage"],
    ["Thin Client", "desktop"],
    ["Workstation", "desktop"],
    ["MacBook", "laptop"],
    ["iPad", "tablet"],
    ["iPhone", "mobile-phone"],
    ["IP Phone", "ip-phone"],
    ["CCTV", "camera"],
    ["Digital Signage", "display"],
    ["Smart TV", "display"],
    ["Intercom", "speaker"],
    ["Barcode Scanner", "barcode-scanner"],
    ["Till", "pos-terminal"],
    ["Card Terminal", "pos-terminal"],
    ["ATM", "kiosk"],
    ["Self-Service Kiosk", "kiosk"],
    ["Battery Backup Unit", "ups"],
    ["PDU", "power"],
    ["Temperature Sensor", "sensor"],
    ["PLC", "iot-device"],
    ["Badge Reader", "door-access"],
    ["Access Control Panel", "door-access"],
  ];

  test.each(cases)('"%s" suggests %s', (name: string, icon: string) => {
    expect(suggestNetworkDeviceRoleIcon(name)).toBe(icon);
  });

  test("ignores case, punctuation and numbers around the words", () => {
    expect(suggestNetworkDeviceRoleIcon("KIOSK")).toBe("kiosk");
    expect(suggestNetworkDeviceRoleIcon("kiosk")).toBe("kiosk");
    expect(suggestNetworkDeviceRoleIcon("Printer (Floor 2)")).toBe("printer");
    expect(suggestNetworkDeviceRoleIcon("switch-01")).toBe("switch");
    expect(suggestNetworkDeviceRoleIcon("  Camera!  ")).toBe("camera");
  });

  test('forgives a plural "s" or "es"', () => {
    expect(suggestNetworkDeviceRoleIcon("Kiosks")).toBe("kiosk");
    expect(suggestNetworkDeviceRoleIcon("Printers")).toBe("printer");
    expect(suggestNetworkDeviceRoleIcon("Switches")).toBe("switch");
    expect(suggestNetworkDeviceRoleIcon("Store VMs")).toBe("virtual-machine");
  });

  test("matches whole words only, never a word inside another", () => {
    // "ap" is the access point's, and "Laptop" holds it.
    expect(suggestNetworkDeviceRoleIcon("Laptop")).toBe("laptop");
    // "ups" is the UPS's, and "Upstairs" starts with it.
    expect(suggestNetworkDeviceRoleIcon("Upstairs Printer")).toBe("printer");
    expect(suggestNetworkDeviceRoleIcon("Switchboard")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon("Possum")).toBeUndefined();
  });

  /*
   * An English name ends with the thing it names: "Kiosk Printer" is a
   * printer that belongs to a kiosk, "Camera Server" a server for cameras.
   */
  test("of two icons' words, the one that ends last wins", () => {
    expect(suggestNetworkDeviceRoleIcon("Kiosk Printer")).toBe("printer");
    expect(suggestNetworkDeviceRoleIcon("Printer Kiosk")).toBe("kiosk");
    expect(suggestNetworkDeviceRoleIcon("Camera Server")).toBe("server");
    expect(suggestNetworkDeviceRoleIcon("Database Server")).toBe("server");
    expect(suggestNetworkDeviceRoleIcon("AP Switch")).toBe("switch");
    expect(suggestNetworkDeviceRoleIcon("Switch AP")).toBe(
      "wireless-access-point",
    );
    expect(suggestNetworkDeviceRoleIcon("Handheld Scanner")).toBe(
      "barcode-scanner",
    );
  });

  /*
   * "Mobile Phone" ends with "phone", the desk phone's word, but the longer
   * "mobile phone" ends in the same place and says more. "SD-WAN" ends with
   * "wan", the internet's, but is a router's.
   */
  test("of two words that end in the same place, the longer wins", () => {
    expect(suggestNetworkDeviceRoleIcon("Mobile Phone")).toBe("mobile-phone");
    expect(suggestNetworkDeviceRoleIcon("Cell Phone")).toBe("mobile-phone");
    expect(suggestNetworkDeviceRoleIcon("SD-WAN")).toBe("router");
    expect(suggestNetworkDeviceRoleIcon("Card Reader")).toBe("door-access");
  });

  test("a name with no icon's words suggests none", () => {
    expect(suggestNetworkDeviceRoleIcon("Host")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon("Other")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon("Edge")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon("Misc Device")).toBeUndefined();
  });

  test("an empty, blank or missing name suggests none", () => {
    expect(suggestNetworkDeviceRoleIcon("")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon("   ")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon("---")).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon(undefined)).toBeUndefined();
    expect(suggestNetworkDeviceRoleIcon(null)).toBeUndefined();
  });

  test("what it suggests is always a key the server takes", () => {
    for (const [name] of cases) {
      const suggested: NetworkDeviceRoleIcon | undefined =
        suggestNetworkDeviceRoleIcon(name);
      expect(isNetworkDeviceRoleIcon(suggested)).toBe(true);
    }
  });

  test("a very long name is read without trouble", () => {
    const name: string = `${"Rack ".repeat(5000)}Kiosk`;
    expect(suggestNetworkDeviceRoleIcon(name)).toBe("kiosk");
  });
});
