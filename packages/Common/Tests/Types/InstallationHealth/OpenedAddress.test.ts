import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import OpenedAddressUtil, {
  InstallationHealthAddressMismatch,
} from "../../../Types/InstallationHealth/OpenedAddress";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * WHERE ONEUPTIME WAS OPENED, AGAINST HOST AND HTTP_PROTOCOL (#12777).
 *
 * An Admin Dashboard opened at https://oneuptime.example.com while HOST is
 * localhost and HTTP_PROTOCOL is http sends emails whose links point at
 * http://localhost. The browser's address is compared with HOST and
 * HTTP_PROTOCOL as a browser compares addresses - protocol, host and port,
 * the protocol's own port written or not - and a disagreement is one
 * warning, naming both, with the fix for how the server was installed.
 */

const mismatchOf: (
  openedAt: unknown,
  host: string,
  httpProtocol: string,
  installKind?: ServerInstallKind,
) => InstallationHealthAddressMismatch | null = (
  openedAt: unknown,
  host: string,
  httpProtocol: string,
  installKind?: ServerInstallKind,
): InstallationHealthAddressMismatch | null => {
  return OpenedAddressUtil.getMismatch({
    openedAt,
    host,
    httpProtocol,
    installKind,
  });
};

describe("the address a browser opened", () => {
  test("is an http or https origin, and nothing else", () => {
    expect(
      OpenedAddressUtil.readOrigin("https://oneuptime.example.com"),
    ).toEqual({
      protocol: "https",
      hostname: "oneuptime.example.com",
      port: null,
    });
    expect(OpenedAddressUtil.readOrigin("http://localhost:8080")).toEqual({
      protocol: "http",
      hostname: "localhost",
      port: 8080,
    });
    expect(
      OpenedAddressUtil.readOrigin("HTTPS://OneUptime.Example.com/"),
    ).toEqual({
      protocol: "https",
      hostname: "oneuptime.example.com",
      port: null,
    });
    expect(OpenedAddressUtil.readOrigin("http://[2001:db8::1]:8080")).toEqual({
      protocol: "http",
      hostname: "[2001:db8::1]",
      port: 8080,
    });

    for (const notAnOrigin of [
      "null",
      "",
      "oneuptime.example.com",
      "ftp://oneuptime.example.com",
      "https://oneuptime.example.com/admin",
      "https://user@oneuptime.example.com",
      "https://oneuptime.example.com?x=1",
      "https://oneuptime.example.com:99999",
      "https://[not-an-address]",
      `https://${"a".repeat(400)}.com`,
      42,
      null,
      undefined,
    ]) {
      expect({
        notAnOrigin,
        read: OpenedAddressUtil.readOrigin(notAnOrigin),
      }).toEqual({ notAnOrigin, read: null });
    }
  });

  test("writes the protocol's own port as no port at all", () => {
    expect(OpenedAddressUtil.readOrigin("https://example.com:443")).toEqual({
      protocol: "https",
      hostname: "example.com",
      port: null,
    });
    expect(OpenedAddressUtil.readOrigin("http://example.com:80")).toEqual({
      protocol: "http",
      hostname: "example.com",
      port: null,
    });
    expect(OpenedAddressUtil.readOrigin("http://example.com:443")).toEqual({
      protocol: "http",
      hostname: "example.com",
      port: 443,
    });
  });
});

describe("HOST and HTTP_PROTOCOL, against where OneUptime was opened", () => {
  test("opened over https while HTTP_PROTOCOL is http: a mismatch naming both", () => {
    expect(
      mismatchOf("https://oneuptime.example.com", "localhost", "http"),
    ).toEqual({
      openedAt: "https://oneuptime.example.com",
      host: "localhost",
      httpProtocol: "http",
      linksAt: "http://localhost",
      openedHost: "oneuptime.example.com",
      openedProtocol: "https",
    });

    expect(
      mismatchOf(
        "https://oneuptime.example.com",
        "oneuptime.example.com",
        "http",
      ),
    ).toEqual({
      openedAt: "https://oneuptime.example.com",
      host: "oneuptime.example.com",
      httpProtocol: "http",
      linksAt: "http://oneuptime.example.com",
      openedHost: "oneuptime.example.com",
      openedProtocol: "https",
    });
  });

  test("the same address, however it is written, is no mismatch", () => {
    for (const [openedAt, host, httpProtocol] of [
      ["https://oneuptime.example.com", "oneuptime.example.com", "https"],
      ["https://oneuptime.example.com", "OneUptime.Example.com.", "https"],
      ["https://oneuptime.example.com", "oneuptime.example.com:443", "https"],
      ["http://localhost", "localhost", "http"],
      ["http://localhost:8080", "localhost:8080", "http"],
      ["http://[2001:db8::1]:8080", "[2001:db8::1]:8080", "http"],
      ["http://[2001:db8::1]", "2001:db8::1", "http"],
      ["http://203.0.113.10", "203.0.113.10", "http"],
    ] as Array<[string, string, string]>) {
      expect({
        openedAt,
        host,
        mismatch: mismatchOf(openedAt, host, httpProtocol),
      }).toEqual({ openedAt, host, mismatch: null });
    }
  });

  test("another port, another host or another protocol is a mismatch", () => {
    expect(mismatchOf("http://localhost:8080", "localhost", "http")).toEqual(
      expect.objectContaining({
        openedAt: "http://localhost:8080",
        linksAt: "http://localhost",
        openedHost: "localhost:8080",
      }),
    );
    expect(
      mismatchOf(
        "https://status.example.com",
        "oneuptime.example.com",
        "https",
      ),
    ).toEqual(
      expect.objectContaining({
        openedAt: "https://status.example.com",
        linksAt: "https://oneuptime.example.com",
        openedHost: "status.example.com",
        openedProtocol: "https",
      }),
    );
    expect(
      mismatchOf(
        "http://oneuptime.example.com",
        "oneuptime.example.com",
        "https",
      ),
    ).toEqual(
      expect.objectContaining({
        httpProtocol: "https",
        openedProtocol: "http",
        linksAt: "https://oneuptime.example.com",
      }),
    );
  });

  test("HTTP_PROTOCOL is https only when it says https, as OneUptime reads it", () => {
    expect(
      mismatchOf(
        "https://oneuptime.example.com",
        "oneuptime.example.com",
        "HTTPS",
      ),
    ).toEqual(expect.objectContaining({ httpProtocol: "http" }));
    expect(
      mismatchOf("http://oneuptime.example.com", "oneuptime.example.com", ""),
    ).toBeNull();
  });

  test("opened on this computer, or through a tunnel to it, while HOST names the server: no mismatch", () => {
    for (const openedAt of [
      "http://localhost:8080",
      "http://127.0.0.1",
      "http://[::1]:3000",
      "http://oneuptime.localhost",
    ]) {
      expect({
        openedAt,
        mismatch: mismatchOf(openedAt, "oneuptime.example.com", "https"),
      }).toEqual({ openedAt, mismatch: null });
    }

    // HOST on this computer too: compared as any other.
    expect(mismatchOf("http://127.0.0.1", "localhost", "http")).not.toBeNull();
  });

  test("nothing to compare, nothing said: no address sent, or a HOST that is no host", () => {
    expect(mismatchOf(null, "localhost", "http")).toBeNull();
    expect(mismatchOf("not an address", "localhost", "http")).toBeNull();
    expect(mismatchOf("https://oneuptime.example.com", "", "http")).toBeNull();
    expect(
      mismatchOf("https://oneuptime.example.com", "<your-address>", "http"),
    ).toBeNull();
    expect(
      mismatchOf("https://oneuptime.example.com", "http://localhost", "http"),
    ).toBeNull();
  });

  test("how the server was installed goes with it, when it is known", () => {
    expect(
      mismatchOf(
        "https://oneuptime.example.com",
        "localhost",
        "http",
        ServerInstallKind.Kubernetes,
      )?.installKind,
    ).toBe(ServerInstallKind.Kubernetes);
    expect(
      mismatchOf("https://oneuptime.example.com", "localhost", "http"),
    ).not.toHaveProperty("installKind");
  });
});

describe("the finding", () => {
  const mismatch: InstallationHealthAddressMismatch = mismatchOf(
    "https://oneuptime.example.com",
    "localhost",
    "http",
  )!;

  test("is a warning that names where it was opened, HOST, HTTP_PROTOCOL and where the links point", () => {
    const finding: InstallationHealthFinding =
      InstallationHealthUtil.addressMismatchFinding(mismatch);

    expect(finding.id).toBe(InstallationHealthFindingId.AddressMismatch);
    expect(finding.id).toBe("address-mismatch");
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("Address");
    expect(finding.sentence).toBe(
      "You opened OneUptime at https://oneuptime.example.com (HOST oneuptime.example.com, HTTP_PROTOCOL https), but HOST is localhost and HTTP_PROTOCOL is http, so links in emails and SMS point to http://localhost.",
    );
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.address);
    expect(finding.guidePath).toBe(
      "/docs/installation/self-hosting-guide#turn-on-https",
    );
  });

  test("its fix is the one for how the server was installed, or both while that is unknown", () => {
    expect(
      InstallationHealthUtil.addressMismatchFinding({
        ...mismatch,
        installKind: ServerInstallKind.DockerCompose,
      }).fixSentence,
    ).toBe(
      "If people open OneUptime at https://oneuptime.example.com, set HOST=oneuptime.example.com and HTTP_PROTOCOL=https in config.env, then run npm start. Otherwise, open OneUptime at http://localhost.",
    );
    expect(
      InstallationHealthUtil.addressMismatchFinding({
        ...mismatch,
        installKind: ServerInstallKind.Kubernetes,
      }).fixSentence,
    ).toBe(
      "If people open OneUptime at https://oneuptime.example.com, set host to oneuptime.example.com and httpProtocol to https in your Helm values, then run helm upgrade. Otherwise, open OneUptime at http://localhost.",
    );

    for (const installKind of [ServerInstallKind.Unknown, undefined]) {
      expect(
        InstallationHealthUtil.addressMismatchFinding({
          ...mismatch,
          installKind,
        }).fix,
      ).toBe(
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch]
          .fix,
      );
    }

    expect(
      InstallationHealthUtil.addressMismatchFinding(mismatch).fixSentence,
    ).toBe(
      "If people open OneUptime at https://oneuptime.example.com, set HOST to oneuptime.example.com and HTTP_PROTOCOL to https: in config.env, then run npm start, on Docker Compose; as host and httpProtocol in the Helm values, then run helm upgrade, on Kubernetes. Otherwise, open OneUptime at http://localhost.",
    );
  });

  test("every fix has the same placeholders as the words it goes with", () => {
    const placeholders: (text: string) => Array<string> = (
      text: string,
    ): Array<string> => {
      return Array.from(text.matchAll(/\{\{(\w+)\}\}/g))
        .map((match: RegExpMatchArray): string => {
          return match[1] as string;
        })
        .sort();
    };

    const expected: Array<string> = placeholders(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch]
        .fix,
    );

    expect(
      placeholders(INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerCompose),
    ).toEqual(expected);
    expect(
      placeholders(INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.kubernetes),
    ).toEqual(expected);
  });

  test("the server's answer says it only when it was given a mismatch, and parses back whole", () => {
    const facts: InstallationHealthFacts = {
      isPostgresConnected: true,
      isClickhouseConnected: true,
      isValkeyConnected: true,
      migrations: { pending: 0, failure: null },
      clickhouseDisks: [],
      queues: [],
      version: {
        current: "1.0.0",
        latest: null,
        isUpdateAvailable: false,
        isUpdateCheckDisabled: false,
      },
      serverSetup: null,
    };

    expect(InstallationHealthUtil.evaluate(facts)).toEqual([]);
    expect(
      InstallationHealthUtil.evaluate({ ...facts, addressMismatch: null }),
    ).toEqual([]);

    const answer: unknown = JSON.parse(
      JSON.stringify(
        InstallationHealthUtil.getAnswer({
          facts: { ...facts, addressMismatch: mismatch },
          addressProof: null,
          checkedAt: "2026-12-04T10:00:00.000Z",
        }),
      ),
    );

    expect(
      InstallationHealthUtil.parseAnswer(answer)?.findings.map(
        (finding: InstallationHealthFinding): string => {
          return finding.id;
        },
      ),
    ).toEqual([InstallationHealthFindingId.AddressMismatch]);
    expect(
      InstallationHealthUtil.parseAnswer(answer)?.findings[0]?.values,
    ).toEqual({
      openedAt: "https://oneuptime.example.com",
      host: "localhost",
      httpProtocol: "http",
      linksAt: "http://localhost",
      openedHost: "oneuptime.example.com",
      openedProtocol: "https",
    });
  });
});
