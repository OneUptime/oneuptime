/*
 * The icons a device role can be drawn with on the network map (#12555).
 *
 * A role's shape says where a device sits in the network, and there are only
 * eight shapes. A printer, a camera, an IP phone and every role a project adds
 * for itself (a kiosk, a UPS, a till) share the endpoint box, so the map could
 * not tell them apart without reading every label. An icon drawn inside the
 * shape can, as network diagrams have long drawn a symbol inside the box.
 *
 * The icons are a fixed set that OneUptime draws, not uploads, on purpose:
 *
 *  - every icon is a line drawing on the same grid, drawn in the colour the
 *    node's status gives it, so it reads on green, red and grey alike, stays
 *    sharp at every zoom and prints the same in the PDF export;
 *  - nothing a person uploads is drawn into the dashboard. An SVG can carry
 *    script, which is why OneUptime never shows an uploaded SVG inline, and a
 *    picture in someone else's style would be a map nobody can read;
 *  - a map of thousands of devices fetches nothing to draw them.
 *
 * A role stores the icon's key (NetworkDeviceRole.icon). The drawings live with
 * the map (the Dashboard's RoleIconPaths) and the icons' names with the
 * Dashboard's words. This file is what the server and the Dashboard share:
 * which keys exist, and which words in a role's name suggest one.
 */

export type NetworkDeviceRoleIcon =
  // Network
  | "router"
  | "switch"
  | "firewall"
  | "wireless-access-point"
  | "load-balancer"
  | "modem"
  | "cellular"
  | "internet"
  | "cloud"
  // Servers and storage
  | "server"
  | "virtual-machine"
  | "storage"
  // Endpoints
  | "desktop"
  | "laptop"
  | "mobile-phone"
  | "tablet"
  | "ip-phone"
  | "printer"
  | "camera"
  | "display"
  | "speaker"
  | "barcode-scanner"
  | "pos-terminal"
  | "kiosk"
  // Power and facilities
  | "ups"
  | "power"
  | "sensor"
  | "iot-device"
  | "door-access";

/** The heading an icon is listed under in the picker. */
export type NetworkDeviceRoleIconGroup =
  | "network"
  | "compute"
  | "endpoint"
  | "facility";

export interface NetworkDeviceRoleIconDefinition {
  key: NetworkDeviceRoleIcon;
  group: NetworkDeviceRoleIconGroup;
  /*
   * Words in a role's name that suggest this icon, in lower case. A word
   * matches whole, never inside another word: "ap" suggests the access point
   * for "Wireless AP" and nothing for "Laptop". See
   * suggestNetworkDeviceRoleIcon for how two matches are settled.
   */
  keywords: ReadonlyArray<string>;
}

// In picker order: by group, the commonest first in each.
export const NETWORK_DEVICE_ROLE_ICON_DEFINITIONS: ReadonlyArray<NetworkDeviceRoleIconDefinition> =
  [
    {
      key: "router",
      group: "network",
      keywords: ["router", "gateway", "sd wan", "bgp"],
    },
    {
      key: "switch",
      group: "network",
      keywords: ["switch", "hub"],
    },
    {
      key: "firewall",
      group: "network",
      keywords: ["firewall", "utm", "ngfw", "waf", "vpn", "security appliance"],
    },
    {
      key: "wireless-access-point",
      group: "network",
      keywords: [
        "access point",
        "ap",
        "wap",
        "wireless",
        "wifi",
        "wi fi",
        "wlan",
      ],
    },
    {
      key: "load-balancer",
      group: "network",
      keywords: ["load balancer", "balancer", "loadbalancer", "lb", "adc"],
    },
    {
      key: "modem",
      group: "network",
      keywords: ["modem", "dsl", "ont", "onu"],
    },
    {
      key: "cellular",
      group: "network",
      keywords: ["cellular", "lte", "3g", "4g", "5g", "antenna", "radio"],
    },
    {
      key: "internet",
      group: "network",
      keywords: ["internet", "isp", "wan", "uplink"],
    },
    {
      key: "cloud",
      group: "network",
      keywords: ["cloud", "vpc", "saas"],
    },
    {
      key: "server",
      group: "compute",
      keywords: ["server", "hypervisor", "esxi", "blade", "compute"],
    },
    {
      key: "virtual-machine",
      group: "compute",
      keywords: [
        "virtual machine",
        "vm",
        "virtual",
        "container",
        "docker",
        "kubernetes",
        "k8s",
      ],
    },
    {
      key: "storage",
      group: "compute",
      keywords: ["storage", "nas", "san", "database", "db", "disk", "backup"],
    },
    {
      key: "desktop",
      group: "endpoint",
      keywords: ["desktop", "pc", "workstation", "computer", "thin client"],
    },
    {
      key: "laptop",
      group: "endpoint",
      keywords: ["laptop", "notebook", "macbook"],
    },
    {
      key: "mobile-phone",
      group: "endpoint",
      keywords: [
        "mobile phone",
        "mobile",
        "smartphone",
        "cell phone",
        "iphone",
        "android",
        "handheld",
      ],
    },
    {
      key: "tablet",
      group: "endpoint",
      keywords: ["tablet", "ipad"],
    },
    {
      key: "ip-phone",
      group: "endpoint",
      keywords: [
        "phone",
        "ip phone",
        "voip",
        "handset",
        "telephone",
        "deskphone",
      ],
    },
    {
      key: "printer",
      group: "endpoint",
      keywords: ["printer", "mfp", "copier", "plotter", "multifunction"],
    },
    {
      key: "camera",
      group: "endpoint",
      keywords: ["camera", "cctv", "nvr", "dvr", "webcam", "surveillance"],
    },
    {
      key: "display",
      group: "endpoint",
      keywords: [
        "display",
        "screen",
        "tv",
        "television",
        "signage",
        "projector",
        "video wall",
      ],
    },
    {
      key: "speaker",
      group: "endpoint",
      keywords: ["speaker", "audio", "intercom", "paging", "pa system"],
    },
    {
      key: "barcode-scanner",
      group: "endpoint",
      keywords: ["scanner", "barcode", "rfid"],
    },
    {
      key: "pos-terminal",
      group: "endpoint",
      keywords: [
        "pos",
        "epos",
        "point of sale",
        "pos terminal",
        "till",
        "cash register",
        "card terminal",
        "payment terminal",
      ],
    },
    {
      key: "kiosk",
      group: "endpoint",
      keywords: ["kiosk", "atm", "self service", "vending", "check in"],
    },
    {
      key: "ups",
      group: "facility",
      // "Battery Backup" is a UPS, though "backup" alone is storage's.
      keywords: [
        "ups",
        "battery",
        "battery backup",
        "uninterruptible",
        "inverter",
      ],
    },
    {
      key: "power",
      group: "facility",
      keywords: ["power", "pdu", "generator", "psu", "power strip"],
    },
    {
      key: "sensor",
      group: "facility",
      keywords: [
        "sensor",
        "temperature",
        "humidity",
        "environmental",
        "thermostat",
        "hvac",
      ],
    },
    {
      key: "iot-device",
      group: "facility",
      keywords: ["iot", "plc", "scada", "embedded", "industrial"],
    },
    {
      key: "door-access",
      group: "facility",
      keywords: [
        "door",
        "access control",
        "badge reader",
        "card reader",
        "turnstile",
        "lock",
      ],
    },
  ];

/** Every icon key, in picker order. */
export const NETWORK_DEVICE_ROLE_ICONS: ReadonlyArray<NetworkDeviceRoleIcon> =
  NETWORK_DEVICE_ROLE_ICON_DEFINITIONS.map(
    (definition: NetworkDeviceRoleIconDefinition): NetworkDeviceRoleIcon => {
      return definition.key;
    },
  );

const ICON_KEYS: ReadonlySet<string> = new Set<string>(
  NETWORK_DEVICE_ROLE_ICONS,
);

/** True when the value is one of the icon keys, exactly as stored. */
export function isNetworkDeviceRoleIcon(
  value: unknown,
): value is NetworkDeviceRoleIcon {
  return typeof value === "string" && ICON_KEYS.has(value);
}

/**
 * The icon a typed or stored value names, or undefined when it names none.
 *
 * Case and the spaces around it are forgiven, so an API client that writes
 * "Kiosk" gets the kiosk. Nothing else is: a value that is not a key is not
 * guessed at, because a wrong icon is worse than none.
 */
export function parseNetworkDeviceRoleIcon(
  value: unknown,
): NetworkDeviceRoleIcon | undefined {
  if (typeof value !== "string") {
    return undefined;
  }
  const candidate: string = value.trim().toLowerCase();
  return isNetworkDeviceRoleIcon(candidate) ? candidate : undefined;
}

// Lower case, with every run of anything but a letter or a digit as one space.
function wordsOf(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, " ")
    .trim();
}

interface IconKeyword {
  icon: NetworkDeviceRoleIcon;
  words: string;
}

const ICON_KEYWORDS: ReadonlyArray<IconKeyword> =
  NETWORK_DEVICE_ROLE_ICON_DEFINITIONS.flatMap(
    (definition: NetworkDeviceRoleIconDefinition): Array<IconKeyword> => {
      return definition.keywords.map((keyword: string): IconKeyword => {
        return { icon: definition.key, words: wordsOf(keyword) };
      });
    },
  ).filter((keyword: IconKeyword): boolean => {
    return keyword.words.length > 0;
  });

/**
 * The icon a role's name suggests, or undefined when it suggests none.
 *
 * Matches whole words, with a plural "s" or "es" forgiven ("Kiosks",
 * "Switches"). When the name holds words of more than one icon, the one that
 * ends LAST wins: an English name ends with the thing it names, so "Kiosk
 * Printer" is a printer, "Camera Server" a server and "Core Switch" a switch.
 * Of two matches that end in the same place, the longer wins, so "Mobile
 * Phone" is a mobile phone and not a desk phone.
 *
 * Only a suggestion, for a new role's picker and for roles that had no icon
 * before icons existed. A role keeps the icon somebody picked for it.
 */
export function suggestNetworkDeviceRoleIcon(
  name: string | null | undefined,
): NetworkDeviceRoleIcon | undefined {
  if (typeof name !== "string") {
    return undefined;
  }
  const words: string = wordsOf(name);
  if (!words) {
    return undefined;
  }
  const padded: string = ` ${words} `;

  let best: {
    icon: NetworkDeviceRoleIcon;
    end: number;
    length: number;
  } | null = null;

  for (const keyword of ICON_KEYWORDS) {
    for (const form of [
      keyword.words,
      `${keyword.words}s`,
      `${keyword.words}es`,
    ]) {
      const index: number = padded.lastIndexOf(` ${form} `);
      if (index < 0) {
        continue;
      }
      const end: number = index + form.length;
      if (
        !best ||
        end > best.end ||
        (end === best.end && form.length > best.length)
      ) {
        best = { icon: keyword.icon, end: end, length: form.length };
      }
    }
  }

  return best ? best.icon : undefined;
}
