import NoProxyList, { NoProxyNotice } from "../../Utils/NoProxyList";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW A PROBE READS NO_PROXY (#12965).
 *
 * The chart's example for a probe's noProxy is
 * "localhost,.internal.example.com,10.0.0.0/8", but the probe read host
 * names alone for its Website, API and SSL monitors: a monitor of
 * https://10.1.2.3 went to the proxy, which usually cannot reach it, while a
 * Synthetic monitor of the same address went directly. Now every monitor
 * asks NoProxyList: the probe's own reading, and the server's, which reads
 * addresses and ranges. An entry that can name no host is ignored, and the
 * probe says so when it starts.
 */

function goesDirect(entries: Array<string>, target: string): boolean {
  return NoProxyList.findEntry(new URL(target), entries) !== null;
}

describe("a NO_PROXY value", () => {
  test("is split at commas and white space, and blanks are dropped", () => {
    expect(
      NoProxyList.parse(
        " localhost, .internal.example.com,,10.0.0.0/8  fd00::/8 ",
      ),
    ).toEqual(["localhost", ".internal.example.com", "10.0.0.0/8", "fd00::/8"]);
    expect(NoProxyList.parse(undefined)).toEqual([]);
    expect(NoProxyList.parse("")).toEqual([]);
  });
});

describe("an address range", () => {
  test.each([
    ["10.0.0.0/8", "https://10.1.2.3/health", true],
    ["10.0.0.0/8", "http://10.255.255.255:8080/", true],
    ["10.0.0.0/8", "https://11.0.0.1/", false],
    ["172.16.0.0/12", "https://172.31.0.1/", true],
    ["172.16.0.0/12", "https://172.32.0.1/", false],
    ["192.168.0.0/16", "https://192.168.4.20/", true],
    ["fd00::/8", "https://[fd12:3456::1]/", true],
    ["fd00::/8", "https://[fe80::1]/", false],
    // An IPv4 address written as IPv6 is the IPv4 address it is.
    ["10.0.0.0/8", "https://[::ffff:10.0.0.7]/", true],
  ])(
    "%p, for %p, sends it directly: %p",
    (entry: string, target: string, direct: boolean) => {
      expect(goesDirect([entry], target)).toBe(direct);
    },
  );

  test("names addresses, not a host name that resolves into it", () => {
    expect(goesDirect(["10.0.0.0/8"], "https://api.internal/")).toBe(false);
  });
});

describe("the entries the probe always read", () => {
  test.each([
    ["internal.example.com", "https://internal.example.com/path", true],
    ["internal.example.com", "https://external.example.com/", false],
    ["Internal.Example.COM", "https://INTERNAL.example.com/", true],
    ["*", "https://anything.example.com/", true],
    // A leading dot names the domain itself and every name under it.
    [".example.com", "https://a.example.com/", true],
    [".example.com", "https://example.com/", true],
    ["*.example.com", "https://deep.nested.example.com/", true],
    ["*.example.com", "https://notexample.com/", false],
    ["example.com", "https://a.example.com/", false],
    ["internal.example.com:8443", "https://internal.example.com:8443/", true],
    ["internal.example.com:8443", "https://internal.example.com:9443/", false],
    // A port is compared with the scheme's when the URL names none.
    ["internal.example.com:443", "https://internal.example.com/", true],
    ["internal.example.com:80", "https://internal.example.com/", false],
    ["https://internal.example.com", "https://internal.example.com/", true],
    ["10.0.0.5", "http://10.0.0.5:8080/", true],
    ["fd00::5", "https://[fd00::5]/", true],
    ["[fd00::5]:8443", "https://[fd00::5]:8443/", true],
    ["https://[fd00::5]:8443", "https://[fd00::5]:8443/", true],
  ])(
    "%p, for %p, sends it directly: %p",
    (entry: string, target: string, direct: boolean) => {
      expect(goesDirect([entry], target)).toBe(direct);
    },
  );
});

describe("the entries the server reads too", () => {
  test.each([
    // Every loopback address, for "localhost".
    ["localhost", "http://127.0.0.1:3000/", true],
    ["localhost", "http://[::1]:3000/", true],
    // A name with a trailing dot.
    ["example.com.", "https://example.com/", true],
    // A leading "*" alone: every name that ends so.
    ["*example.com", "https://www.example.com/", true],
  ])(
    "%p, for %p, sends it directly: %p",
    (entry: string, target: string, direct: boolean) => {
      expect(goesDirect([entry], target)).toBe(direct);
    },
  );
});

describe("the entry that names a host", () => {
  test("is the one handed back, for the probe's log", () => {
    expect(
      NoProxyList.findEntry(new URL("https://10.1.2.3/health"), [
        "localhost",
        " 10.0.0.0/8 ",
        "*",
      ]),
    ).toBe(" 10.0.0.0/8 ");
    expect(
      NoProxyList.findEntry(new URL("https://example.com/"), ["", "   "]),
    ).toBeNull();
  });

  test("is found by the probe's own reading for a target no URL parser reads", () => {
    expect(
      NoProxyList.findEntryForTarget({ hostname: "api.internal", port: "x" }, [
        "10.0.0.0/8",
        ".internal",
      ]),
    ).toBe(".internal");
  });
});

describe("what the probe says of its NO_PROXY when it starts", () => {
  test("nothing, for the entries it reads", () => {
    expect(
      NoProxyList.describe([
        "localhost",
        ".internal.example.com",
        "*.corp.example",
        "api.internal:8443",
        "10.0.0.5",
        "fd00::5",
        "[fd00::5]:8443",
        "https://api.internal:8443",
        "*",
        "*example.com",
        "example.com.",
        "",
      ]),
    ).toEqual([]);
  });

  test.each([
    [
      "10.*",
      'a "*" stands for every name only at the start of an entry, as in *.example.com. Write addresses as a range, such as 10.0.0.0/8.',
      "https://10.1.2.3/",
    ],
    [
      "10.0.0.0/33",
      'it is neither a host name nor an address range: a host name has no "/", and a range is an address and a prefix length, such as 10.0.0.0/8 or fd00::/8.',
      "https://10.0.0.0/",
    ],
    [
      "api.internal/health",
      'it is neither a host name nor an address range: a host name has no "/", and a range is an address and a prefix length, such as 10.0.0.0/8 or fd00::/8.',
      "https://api.internal/health",
    ],
    [
      "api.internal:http",
      '"http" is not a port number from 1 to 65535.',
      "https://api.internal/",
    ],
    [
      "api.internal:70000",
      '"70000" is not a port number from 1 to 65535.',
      "https://api.internal/",
    ],
    [
      "http://[bad",
      'it holds "://" but is not a URL. Write the host alone, such as api.internal or api.internal:8443.',
      "http://bad/",
    ],
    ["*.", "it names no host.", "https://example.com/"],
    [
      "exa$mple.com",
      "it is not a host name, an address or an address range.",
      "https://example.com/",
    ],
  ])(
    "a warning for %p, which names no host and is ignored",
    (entry: string, problem: string, target: string) => {
      expect(NoProxyList.describe([` ${entry} `])).toEqual([
        {
          entry,
          level: "warn",
          message: `Ignoring NO_PROXY entry "${entry}": ${problem}`,
        },
      ]);
      expect(goesDirect([entry], target)).toBe(false);
    },
  );

  test("a note for each range: it names addresses, not names", () => {
    const notices: Array<NoProxyNotice> = NoProxyList.describe([
      "10.0.0.0/8",
      "fd00::/8",
      "localhost",
    ]);

    expect(notices).toEqual([
      {
        entry: "10.0.0.0/8",
        level: "info",
        message:
          'NO_PROXY entry "10.0.0.0/8" is an address range: it matches a monitor whose URL holds an address in it, not a host name that resolves into it. List such names too.',
      },
      {
        entry: "fd00::/8",
        level: "info",
        message:
          'NO_PROXY entry "fd00::/8" is an address range: it matches a monitor whose URL holds an address in it, not a host name that resolves into it. List such names too.',
      },
    ]);
  });
});
