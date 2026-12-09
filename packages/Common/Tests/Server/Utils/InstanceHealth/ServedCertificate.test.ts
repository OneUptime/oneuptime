import ServedCertificate, {
  ServedPeerCertificate,
} from "../../../../Server/Utils/InstanceHealth/ServedCertificate";
import SelfSignedCertificate, {
  SelfSignedKeyPair,
} from "../../../../Server/Utils/SelfSignedCertificate";
import Protocol from "../../../../Types/API/Protocol";
import {
  ServedCertificateFact,
  ServedCertificateState,
} from "../../../../Types/InstallationHealth/ServedCertificate";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import net from "net";
import tls from "tls";

/*
 * The certificate people get at HOST (#12970), read from fixtures - the
 * ingress's temporary one, one for another name, an untrusted one, an
 * expired one, one expiring soon and a fine one - and once from a server
 * this test runs, as Admin Health reads it.
 */

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const HOST: string = "oneuptime.example.com";

const dateIn: (days: number) => string = (days: number): string => {
  // As Node writes a certificate's dates: "Dec 18 10:00:00 2026 GMT".
  return new Date(NOW.getTime() + days * 24 * 60 * 60 * 1000).toUTCString();
};

function certificate(
  overrides: Partial<ServedPeerCertificate> = {},
): ServedPeerCertificate {
  return {
    subject: { CN: HOST },
    issuer: { C: "US", O: "Let's Encrypt", CN: "R11" },
    subjectaltname: `DNS:${HOST}`,
    valid_from: dateIn(-60),
    valid_to: dateIn(30),
    ...overrides,
  };
}

function classify(
  peer: ServedPeerCertificate,
  authorizationError: string | null = null,
): ServedCertificateFact {
  return ServedCertificate.classify({
    hostname: HOST,
    address: HOST,
    certificate: peer,
    authorizationError: authorizationError,
    now: NOW,
  });
}

describe("what the certificate people get means", () => {
  test("the ingress's temporary certificate: Let's Encrypt has not issued HOST's yet", () => {
    const fact: ServedCertificateFact = classify(
      certificate({
        subject: { O: "OneUptime", OU: "Ingress", CN: HOST },
        issuer: {
          C: "US",
          ST: "CA",
          L: "San Francisco",
          O: "OneUptime",
          OU: "Ingress",
          CN: HOST,
        },
        valid_to: dateIn(3),
      }),
      "DEPTH_ZERO_SELF_SIGNED_CERT",
    );

    expect(fact.state).toBe(ServedCertificateState.Placeholder);
    expect(fact.issuer).toBe("OneUptime");
  });

  test("a certificate for another name", () => {
    const fact: ServedCertificateFact = classify(
      certificate({
        subject: { CN: "status.example.com" },
        subjectaltname: "DNS:status.example.com, DNS:www.example.com",
      }),
      "ERR_TLS_CERT_ALTNAME_INVALID",
    );

    expect(fact.state).toBe(ServedCertificateState.WrongName);
    expect(fact.issuer).toBe("Let's Encrypt");
  });

  test("a wildcard that covers HOST is its name", () => {
    expect(
      classify(certificate({ subjectaltname: "DNS:*.example.com" })).state,
    ).toBe(ServedCertificateState.Ok);
  });

  test("a certificate browsers do not trust, with Node's reason", () => {
    const fact: ServedCertificateFact = classify(
      certificate({ issuer: { O: "Acme Internal CA", CN: "Acme Root" } }),
      "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    );

    expect(fact).toEqual({
      state: ServedCertificateState.Untrusted,
      address: HOST,
      issuer: "Acme Internal CA",
      expiresAt: new Date(dateIn(30)).toISOString(),
      daysUntilExpiry: 30,
      reason: "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
      checkedAt: NOW.toISOString(),
    });
  });

  test("an expired certificate", () => {
    const fact: ServedCertificateFact = classify(
      certificate({ valid_to: dateIn(-2) }),
      "CERT_HAS_EXPIRED",
    );

    expect(fact.state).toBe(ServedCertificateState.Expired);
    expect(fact.daysUntilExpiry).toBe(-2);
  });

  test("a certificate that expires within two weeks, with its issuer and date", () => {
    const fact: ServedCertificateFact = classify(
      certificate({ valid_to: dateIn(10) }),
    );

    expect(fact.state).toBe(ServedCertificateState.ExpiringSoon);
    expect(fact.issuer).toBe("Let's Encrypt");
    expect(fact.expiresAt).toBe(new Date(dateIn(10)).toISOString());
    expect(fact.daysUntilExpiry).toBe(10);
  });

  test("a trusted certificate for HOST with weeks to go is fine", () => {
    expect(classify(certificate()).state).toBe(ServedCertificateState.Ok);
  });

  /*
   * An ACME server of your own may issue HOST's for a day (step-ca's
   * default, #12984): it expires soon in the same share of its life as a
   * 90-day certificate does in two weeks, not all its life.
   */
  test("a certificate that lives a day expires soon only in the last share of its life", () => {
    const hoursIn: (hours: number) => string = (hours: number): string => {
      return new Date(NOW.getTime() + hours * 60 * 60 * 1000).toUTCString();
    };

    expect(
      classify(certificate({ valid_from: hoursIn(-12), valid_to: hoursIn(12) }))
        .state,
    ).toBe(ServedCertificateState.Ok);
    expect(
      classify(certificate({ valid_from: hoursIn(-21), valid_to: hoursIn(3) }))
        .state,
    ).toBe(ServedCertificateState.ExpiringSoon);
  });
});

describe("what is opened", () => {
  test("HOST's name on 443, or the port HOST names; nothing over plain HTTP", () => {
    expect(
      ServedCertificate.targetOf({ host: HOST, protocol: Protocol.HTTPS }),
    ).toEqual({ hostname: HOST, port: 443 });
    expect(
      ServedCertificate.targetOf({
        host: `${HOST}:8443`,
        protocol: Protocol.HTTPS,
      }),
    ).toEqual({ hostname: HOST, port: 8443 });
    expect(
      ServedCertificate.targetOf({ host: HOST, protocol: Protocol.HTTP }),
    ).toBeNull();
    expect(
      ServedCertificate.targetOf({ host: " ", protocol: Protocol.HTTPS }),
    ).toBeNull();
  });
});

describe("read from a server, as Admin Health reads it", () => {
  let pair: SelfSignedKeyPair;
  let server: tls.Server;
  let port: number = 0;

  beforeAll(async () => {
    pair = await SelfSignedCertificate.create({
      commonName: "localhost",
      validForDays: 90,
    });

    server = tls.createServer({ cert: pair.certificate, key: pair.privateKey });

    await new Promise<void>((resolve: () => void): void => {
      server.listen(0, "127.0.0.1", resolve);
    });

    port = (server.address() as net.AddressInfo).port;
  }, 60_000);

  afterAll(async () => {
    await new Promise<void>((resolve: () => void): void => {
      server.close((): void => {
        resolve();
      });
    });
  });

  test("a self-signed certificate is not trusted", async () => {
    const fact: ServedCertificateFact = await ServedCertificate.read({
      target: { hostname: "localhost", port: port },
      now: new Date(),
    });

    expect(fact.state).toBe(ServedCertificateState.Untrusted);
    expect(fact.address).toBe(`localhost:${port}`);
    expect(fact.reason).toBe("DEPTH_ZERO_SELF_SIGNED_CERT");
  });

  test("the same, trusted, is fine", async () => {
    const fact: ServedCertificateFact = await ServedCertificate.read({
      target: { hostname: "localhost", port: port },
      now: new Date(),
      ca: pair.certificate,
    });

    expect(fact.state).toBe(ServedCertificateState.Ok);
  });

  test("a server that cannot be opened could not be checked, which is no failure", async () => {
    const closed: net.Server = net.createServer();

    await new Promise<void>((resolve: () => void): void => {
      closed.listen(0, "127.0.0.1", resolve);
    });

    const closedPort: number = (closed.address() as net.AddressInfo).port;

    await new Promise<void>((resolve: () => void): void => {
      closed.close((): void => {
        resolve();
      });
    });

    const fact: ServedCertificateFact = await ServedCertificate.read({
      target: { hostname: "127.0.0.1", port: closedPort },
      now: new Date(),
    });

    expect(fact.state).toBe(ServedCertificateState.Unreachable);
    expect(fact.reason).toBe("ECONNREFUSED");
  });
});
