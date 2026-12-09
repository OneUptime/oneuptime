"use strict";

/**
 * npm start's check of the PROXY protocol settings (#12980): the switch,
 * INGRESS_PROXY_PROTOCOL, and the load balancer's addresses,
 * INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  DOCS_URL,
  TRUSTED_ADDRESSES_SETTING,
  isAddressOrRange,
  proxyProtocolFindings,
  trustedAddressesOf,
} = require("../../Scripts/Install/ProxyProtocolCheck");
const { run } = require("../../Scripts/Install/Preflight");

const REPO_ROOT = path.resolve(__dirname, "../..");

const settingsOf = (entries) => {
  return new Map(Object.entries(entries));
};

describe("the load balancer's addresses", () => {
  test.each([
    "10.0.0.0/8",
    "192.0.2.10",
    "192.0.2.10/32",
    "0.0.0.0/0",
    "2001:db8::/32",
    "2001:db8::1",
    "::/0",
    "fd00::/8",
    "2001:db8:0:0:0:0:0:1",
    "1::2:3:4:5:6:7",
    "1:2:3:4:5:6:7::",
    "::2:3:4:5:6:7:8",
    "::",
  ])("%s is an address or a range", (entry) => {
    expect(isAddressOrRange(entry)).toBe(true);
  });

  test.each([
    "lb.example.com",
    "abc",
    "10.0.0.0/33",
    "2001:db8::/129",
    "300.0.0.1",
    "10.0.0",
    "10.0.0.0/8/8",
    "/8",
    "10.0.0.0/",
    "unix:",
    "*",
    ":::",
    "1::2::3",
    "2001:db8:0:0:0:0:0",
    "12345::",
    ":1::",
    "::1:",
    "1:2:3:4:5:6:7:8::",
    "::2:3:4:5:6:7:8:9",
    "1:2:3:4:5:6:7:8:9",
    "::ffff:10.0.0.1",
  ])("%s is not", (entry) => {
    expect(isAddressOrRange(entry)).toBe(false);
  });

  test("commas and spaces separate them, in the order written", () => {
    expect(
      trustedAddressesOf(" 10.0.0.0/8, 192.0.2.10  2001:db8::/32,,"),
    ).toEqual({
      valid: ["10.0.0.0/8", "192.0.2.10", "2001:db8::/32"],
      invalid: [],
    });
    expect(trustedAddressesOf("10.0.0.0/8,lb.example.com")).toEqual({
      valid: ["10.0.0.0/8"],
      invalid: ["lb.example.com"],
    });
    expect(trustedAddressesOf(undefined)).toEqual({ valid: [], invalid: [] });
  });
});

describe("what npm start says", () => {
  test.each([
    [{}],
    [{ INGRESS_PROXY_PROTOCOL: "" }],
    [{ INGRESS_PROXY_PROTOCOL: "false" }],
  ])("nothing while it is off: %o", (entries) => {
    expect(
      proxyProtocolFindings(
        settingsOf({ ...entries, [TRUSTED_ADDRESSES_SETTING]: "nonsense" }),
      ),
    ).toEqual([]);
  });

  test("nothing when it is on with the load balancer's addresses", () => {
    expect(
      proxyProtocolFindings(
        settingsOf({
          INGRESS_PROXY_PROTOCOL: " true ",
          [TRUSTED_ADDRESSES_SETTING]: "10.0.0.0/8",
        }),
      ),
    ).toEqual([]);
  });

  test("on without an address, it stops: every visitor would keep the load balancer's", () => {
    expect(
      proxyProtocolFindings(settingsOf({ INGRESS_PROXY_PROTOCOL: "true" })),
    ).toEqual([
      {
        id: "proxy-protocol-trusted-addresses-empty",
        level: "stop",
        message: `INGRESS_PROXY_PROTOCOL=true in config.env, but INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address to take visitors' addresses from, so every visitor would keep the load balancer's. Set it to the addresses your load balancer connects to this server from, such as INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8. See ${DOCS_URL}`,
      },
    ]);
  });

  test("an entry that is no address stops it, named", () => {
    const [found] = proxyProtocolFindings(
      settingsOf({
        INGRESS_PROXY_PROTOCOL: "true",
        [TRUSTED_ADDRESSES_SETTING]: "10.0.0.0/8, lb.example.com",
      }),
    );

    expect(found.id).toBe("proxy-protocol-trusted-address-invalid");
    expect(found.level).toBe("stop");
    expect(found.message).toContain(
      'INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES in config.env names "lb.example.com", which is no IP address or CIDR range.',
    );
  });

  test("trusting every address is a warning: anyone who reaches the ports directly can name any address", () => {
    for (const everyone of ["0.0.0.0/0", "::/0"]) {
      const findings = proxyProtocolFindings(
        settingsOf({
          INGRESS_PROXY_PROTOCOL: "true",
          [TRUSTED_ADDRESSES_SETTING]: `10.0.0.0/8,${everyone}`,
        }),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0].id).toBe("proxy-protocol-trusts-every-address");
      expect(findings[0].level).toBe("warn");
      expect(findings[0].message).toContain(
        `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES in config.env trusts every address (${everyone})`,
      );
    }
  });

  test("a switch that is not true is said to stay off", () => {
    expect(
      proxyProtocolFindings(settingsOf({ INGRESS_PROXY_PROTOCOL: "yes" })),
    ).toEqual([
      {
        id: "proxy-protocol-setting-invalid",
        level: "warn",
        message: `INGRESS_PROXY_PROTOCOL in config.env is "yes", and only true turns the PROXY protocol on, so it stays off. Write INGRESS_PROXY_PROTOCOL=true to turn it on, or leave it empty. See ${DOCS_URL}`,
      },
    ]);
  });
});

describe("npm start", () => {
  // npm start in a folder of its own, with config.example.env's settings and `values` in config.env.
  const start = async (values) => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-proxy-protocol-start-"),
    );
    const lines = [];
    const template = fs.readFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      "utf8",
    );
    let config = template;

    for (const [name, value] of Object.entries(values)) {
      expect(template).toContain(`\n${name}=\n`);
      config = config.replace(`\n${name}=\n`, `\n${name}=${value}\n`);
    }

    fs.writeFileSync(path.join(directory, "config.example.env"), template);
    fs.writeFileSync(path.join(directory, "config.env"), config, {
      mode: 0o600,
    });

    let code;

    try {
      code = await run({
        cwd: directory,
        env: { PATH: process.env.PATH },
        log: (message) => {
          lines.push.apply(lines, String(message).split("\n"));
        },
        runCommand: () => {
          return { status: 1, stdout: "", stderr: "no Docker here" };
        },
        isPortInUse: () => {
          return Promise.resolve(false);
        },
        lookupHost: () => {
          return Promise.resolve(null);
        },
        interfaces: {},
      });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }

    return { code: code, lines: lines };
  };

  test("stops while it is on without an address to trust, and says why", async () => {
    const result = await start({ INGRESS_PROXY_PROTOCOL: "true" });

    expect(result.code).toBe(1);
    expect(result.lines).toContain(
      `  ✗ INGRESS_PROXY_PROTOCOL=true in config.env, but INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address to take visitors' addresses from, so every visitor would keep the load balancer's. Set it to the addresses your load balancer connects to this server from, such as INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8. See ${DOCS_URL}`,
    );
  });

  test("says nothing of it with the load balancer's addresses, or while it is off", async () => {
    for (const values of [
      {
        INGRESS_PROXY_PROTOCOL: "true",
        INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES: "10.0.0.0/8,192.0.2.10",
      },
      {},
    ]) {
      const result = await start(values);

      expect(
        result.lines.filter((line) => {
          return line.includes("INGRESS_PROXY_PROTOCOL");
        }),
      ).toEqual([]);
    }
  });
});
