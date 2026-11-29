import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../../Server/Utils/DataSource/HttpFetch";
import { readCrowdSecCertificates } from "../../../../../Server/Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecCertificates";
import CrowdSecConnector, {
  CROWDSEC_REACH_CHECK_NAME,
  CROWDSEC_SIGN_IN_CHECK_NAME,
  CrowdSecLapiSettings,
} from "../../../../../Server/Utils/SecurityEvent/Connectors/CrowdSec/CrowdSecConnector";
import { SecurityConnectorSettings } from "../../../../../Server/Utils/SecurityEvent/Connectors/Types";
import CrowdSecLapiClient, {
  CROWDSEC_LOGIN_HINTS,
  CrowdSecCertificateException,
  CrowdSecHeldDecision,
  CrowdSecLapiTls,
  describeCrowdSecCertificateFailure,
  readCrowdSecTokenMachineId,
} from "../../../../../Server/Utils/SecurityEvent/Response/CrowdSecLapiClient";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { withRequestErrorCause } from "../../../../../Utils/RequestErrorCode";
import { SecurityConnectorCheck } from "../../../../../Types/SecurityEvent/Connectors/ConnectorDiagnostics";
import { BLOCK_INDICATORS_KEY } from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  CROWDSEC_CA_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_CERTIFICATE_KEY,
  CROWDSEC_CLIENT_KEY_KEY,
} from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecConnectionSettings";
import {
  CROWDSEC_META_CONNECTION,
  CrowdSecScope,
} from "../../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import {
  CrowdSecTestCertificates,
  generateCrowdSecTestCertificates,
  removeCrowdSecTestCertificates,
} from "./CrowdSecTestCertificates";
import FakeCrowdSecLapi, {
  FakeLapiClientVerification,
  loopbackTransport,
} from "./FakeCrowdSecLapi";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * A CROWDSEC LOCAL API BEHIND THE ORGANIZATION'S OWN CA, AND A MACHINE
 * THAT SIGNS IN WITH A TLS CERTIFICATE (#11517), over real TLS on loopback
 * against a Local API that answers as v1.8.2 does (FakeCrowdSecLapi):
 *
 *   - its certificate is refused without the CA that signed it, taken with
 *     it - and still checked: a wrong CA, or a certificate for another
 *     name, is refused, and nothing ever asks for no check;
 *   - a machine signs in with its client certificate as LAPI names it
 *     ("oneuptime@127.0.0.1"), made at its first sign-in; one of the wrong
 *     OU, or one another CA signed, is refused, saying which;
 *   - what a connection holds is checked before it is saved: a key behind a
 *     passphrase, a key that is not the certificate's, a certificate where
 *     the key goes, either over http;
 *   - Test connection names which certificate failed.
 *
 * The real Local API, in Docker, is CrowdSecLapiRealLapi.test.ts.
 */

const HOST: string = "crowdsec-lapi.example.test";

/*
 * How Node reported CrowdSec v1.8.2's Local API refusing a client
 * certificate another CA signed, recorded against it in Docker: its TLS
 * alert as a code over TLS 1.3, and as EPROTO with the alert in its words
 * over TLS 1.2. (A Node server drops such a client without an alert, so
 * the fake cannot answer as LAPI does.)
 */
interface RecordedFailure {
  code: string;
  message: string;
}

const LAPI_UNKNOWN_CA_TLS13: RecordedFailure = {
  code: "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA",
  message:
    "C01430034E730000:error:0A000418:SSL routines:ssl3_read_bytes:tlsv1 alert unknown ca:../deps/openssl/openssl/ssl/record/rec_layer_s3.c:918:SSL alert number 48",
};

const LAPI_UNKNOWN_CA_TLS12: RecordedFailure = {
  code: "EPROTO",
  message:
    "write EPROTO C01430034E730000:error:0A000418:SSL routines:ssl3_read_bytes:tlsv1 alert unknown ca:../deps/openssl/openssl/ssl/record/rec_layer_s3.c:918:SSL alert number 48",
};

// A transport that fails every request as DataSourceHttpFetch does on `failure`.
function refusedBy(
  failure: RecordedFailure,
): (request: DataSourceHttpRequest) => Promise<DataSourceHttpResponse> {
  return async (): Promise<DataSourceHttpResponse> => {
    const error: NodeJS.ErrnoException = new Error(failure.message);
    error.code = failure.code;

    throw withRequestErrorCause(
      new BadDataException(`Could not reach data source: ${failure.message}`),
      error,
    );
  };
}

const MACHINE: string = "oneuptime";
const PASSWORD: string = "Rv8n2Qw7xKp4Lm9ZtY3sB6dF";
const CONNECTION: string = "6d0c1d4e-1f6e-4c1d-9a3b-111111111111";

let certificates: CrowdSecTestCertificates;
const started: Array<FakeCrowdSecLapi> = [];

beforeAll(() => {
  certificates = generateCrowdSecTestCertificates(HOST);
});

afterAll(() => {
  removeCrowdSecTestCertificates(certificates);
});

afterEach(async () => {
  while (started.length > 0) {
    await started.pop()!.stop();
  }
});

// A Local API over TLS, its certificate the organization's CA signed.
async function serve(options?: {
  server?: { certificate: string; key: string } | undefined;
  asksForCertificates?: boolean | undefined;
  clientVerification?: FakeLapiClientVerification | undefined;
}): Promise<{ lapi: FakeCrowdSecLapi; url: string }> {
  const lapi: FakeCrowdSecLapi = new FakeCrowdSecLapi();
  lapi.addMachine(MACHINE, { password: PASSWORD });

  const url: string = await lapi.start({
    host: HOST,
    tls: {
      certificate: options?.server || certificates.server,
      ...(options?.asksForCertificates === false
        ? {}
        : {
            clientCa: certificates.ca,
            clientVerification:
              options?.clientVerification || "VerifyClientCertIfGiven",
          }),
    },
  });

  started.push(lapi);

  return { lapi, url };
}

// The requests a client sent, as its transport saw them.
function recordingTransport(
  seen: Array<DataSourceHttpRequest>,
): (request: DataSourceHttpRequest) => Promise<DataSourceHttpResponse> {
  return (request: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
    seen.push(request);
    return loopbackTransport(request);
  };
}

function client(data: {
  url: string;
  tls?: CrowdSecLapiTls | undefined;
  withPassword?: boolean | undefined;
  seen?: Array<DataSourceHttpRequest> | undefined;
}): CrowdSecLapiClient {
  return new CrowdSecLapiClient({
    lapiUrl: data.url,
    ...(data.withPassword ? { machineId: MACHINE, password: PASSWORD } : {}),
    tls: data.tls,
    transport: data.seen ? recordingTransport(data.seen) : loopbackTransport,
  });
}

describe("a Local API whose certificate the organization's own CA signed", () => {
  test("is refused without that CA, naming the Local API's certificate and the CA certificate to paste", async () => {
    const { lapi, url } = await serve();

    const failure: Error = (await client({ url, withPassword: true })
      .readHealth()
      .catch((error: Error) => {
        return error;
      })) as Error;

    expect(failure.message).toContain(
      "CrowdSec Local API health check could not be completed: The Local API's certificate is signed by a CA OneUptime does not trust",
    );
    expect(failure.message).toContain(
      "Paste your CA's certificate in CA certificate",
    );
    // Refused at the handshake: nothing reached the Local API.
    expect(lapi.requests).toEqual([]);
  });

  test("is reached with that CA, and a machine signs in with its password over it", async () => {
    const { url } = await serve();
    const lapiClient: CrowdSecLapiClient = client({
      url,
      withPassword: true,
      tls: { caCertificate: certificates.ca },
    });

    await expect(lapiClient.readHealth()).resolves.toBeUndefined();
    await expect(lapiClient.login()).resolves.toBeUndefined();
    expect(lapiClient.getSignedInMachineId()).toBe(MACHINE);
  });

  test("another organization's CA is refused: the certificate is not the one the connection holds", async () => {
    const { url } = await serve();

    await expect(
      client({
        url,
        withPassword: true,
        tls: { caCertificate: certificates.otherCa },
      }).readHealth(),
    ).rejects.toThrow(
      "The Local API's certificate is not signed by the CA certificate the connection holds",
    );
  });

  test("a certificate for another name is refused, even from the right CA: its name is still checked", async () => {
    const { url } = await serve({ server: certificates.otherHost });

    await expect(
      client({
        url,
        withPassword: true,
        tls: { caCertificate: certificates.ca },
      }).readHealth(),
    ).rejects.toThrow(`The Local API's certificate is not for ${HOST}`);
  });

  test("every request checks the certificate: none ever asks for no check", async () => {
    const { url } = await serve();
    const seen: Array<DataSourceHttpRequest> = [];
    const lapiClient: CrowdSecLapiClient = client({
      url,
      withPassword: true,
      tls: { caCertificate: certificates.ca },
      seen,
    });

    await lapiClient.readHealth();
    await lapiClient.listOwnDecisions(CONNECTION);

    expect(seen.length).toBeGreaterThan(2);

    for (const request of seen) {
      expect(request.tls?.rejectUnauthorized).toBeUndefined();
      expect(request.tls?.ca).toBe(certificates.ca);
      // A password machine shows no certificate.
      expect(request.tls?.cert).toBeUndefined();
      expect(request.tls?.key).toBeUndefined();
    }
  });

  test("over http, no certificate is sent at all", async () => {
    const lapi: FakeCrowdSecLapi = new FakeCrowdSecLapi();
    lapi.addMachine(MACHINE, { password: PASSWORD });
    const url: string = await lapi.start();
    started.push(lapi);
    const seen: Array<DataSourceHttpRequest> = [];

    await client({
      url,
      withPassword: true,
      tls: { caCertificate: certificates.ca },
      seen,
    }).readHealth();

    expect(seen[0]?.tls).toBeUndefined();
  });
});

describe("a machine that signs in with a TLS client certificate", () => {
  function machineClient(
    url: string,
    seen?: Array<DataSourceHttpRequest>,
  ): CrowdSecLapiClient {
    return client({
      url,
      tls: {
        caCertificate: certificates.ca,
        clientCertificate: certificates.agent.certificate,
        clientKey: certificates.agent.key,
      },
      seen,
    });
  }

  test("signs in with it as the machine LAPI names it, made at its first sign-in, and makes decisions", async () => {
    const { lapi, url } = await serve();
    const seen: Array<DataSourceHttpRequest> = [];
    const lapiClient: CrowdSecLapiClient = machineClient(url, seen);

    expect(lapiClient.usesClientCertificate()).toBe(true);
    await lapiClient.login();

    // LAPI's own name for it: the certificate's CN at the address it signed in from.
    expect(lapiClient.getSignedInMachineId()).toBe("oneuptime@127.0.0.1");
    expect(lapi.machines.get("oneuptime@127.0.0.1")).toEqual(
      expect.objectContaining({ authType: "tls", isValidated: true }),
    );

    // The scenarios it runs, as LAPI asks of a TLS login: no ID, no password.
    const login: DataSourceHttpRequest | undefined = seen.find(
      (request: DataSourceHttpRequest): boolean => {
        return request.url.endsWith("/v1/watchers/login");
      },
    );
    expect(JSON.parse(String(login?.body))).toEqual({ scenarios: [] });
    expect(login?.tls?.cert).toBe(certificates.agent.certificate);
    expect(login?.tls?.key).toBe(certificates.agent.key);

    await lapiClient.addDecisions(
      [
        {
          scope: CrowdSecScope.Ip,
          value: "192.0.2.44",
          type: "ban",
          durationInSeconds: 3600,
          message: "OneUptime blocklist until lifted",
          meta: [{ key: CROWDSEC_META_CONNECTION, value: CONNECTION }],
        },
      ],
      lapi.getNow(),
    );

    const held: Array<CrowdSecHeldDecision> = await lapiClient.listOwnDecisions(
      CONNECTION,
      lapi.getNow(),
    );
    expect(held).toHaveLength(1);
    expect(lapi.alerts[0]?.machineId).toBe("oneuptime@127.0.0.1");
  });

  test("a machine that signs in with a password still does, over the same TLS, with no certificate", async () => {
    const { url } = await serve();
    const lapiClient: CrowdSecLapiClient = client({
      url,
      withPassword: true,
      tls: { caCertificate: certificates.ca },
    });

    await lapiClient.login();
    expect(lapiClient.getSignedInMachineId()).toBe(MACHINE);
  });

  test("a certificate of an OU LAPI keeps for bouncers is refused, saying which OU to use", async () => {
    const { url } = await serve();

    await expect(
      client({
        url,
        tls: {
          caCertificate: certificates.ca,
          clientCertificate: certificates.bouncerOu.certificate,
          clientKey: certificates.bouncerOu.key,
        },
      }).login(),
    ).rejects.toThrow(CROWDSEC_LOGIN_HINTS.certificateOu);
  });

  test("a password machine that holds the certificate's ID refuses it, saying which to delete", async () => {
    const { lapi, url } = await serve();
    lapi.addMachine("oneuptime@127.0.0.1", { password: "another-password" });

    await expect(machineClient(url).login()).rejects.toThrow(
      CROWDSEC_LOGIN_HINTS.certificateMachineTaken,
    );
  });

  test("a certificate another CA signed is refused at the handshake, naming the client certificate, over TLS 1.3 and 1.2", async () => {
    for (const refusal of [LAPI_UNKNOWN_CA_TLS13, LAPI_UNKNOWN_CA_TLS12]) {
      const failure: Error = (await new CrowdSecLapiClient({
        lapiUrl: `https://${HOST}:8443`,
        tls: {
          caCertificate: certificates.ca,
          clientCertificate: certificates.otherAgent.certificate,
          clientKey: certificates.otherAgent.key,
        },
        transport: refusedBy(refusal),
      })
        .readHealth()
        .catch((error: Error) => {
          return error;
        })) as Error;

      expect(failure).toBeInstanceOf(CrowdSecCertificateException);
      expect(failure.message).toBe(
        "CrowdSec Local API health check could not be completed: The Local API refused the client certificate: it is not signed by the CA the Local API trusts for machines (ERR_SSL_TLSV1_ALERT_UNKNOWN_CA). Sign it with the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml.",
      );
    }
  });

  test("against a Local API that requires certificates, one another CA signed reaches nothing", async () => {
    const { lapi, url } = await serve({
      clientVerification: "RequireAndVerifyClientCert",
    });

    await expect(
      client({
        url,
        tls: {
          caCertificate: certificates.ca,
          clientCertificate: certificates.otherAgent.certificate,
          clientKey: certificates.otherAgent.key,
        },
      }).readHealth(),
    ).rejects.toThrow("CrowdSec Local API health check could not be completed");
    expect(lapi.requests).toEqual([]);
  });

  test("a Local API that takes no client without a certificate says so to a machine with a password", async () => {
    const { url } = await serve({
      clientVerification: "RequireAndVerifyClientCert",
    });

    await expect(
      client({
        url,
        withPassword: true,
        tls: { caCertificate: certificates.ca },
      }).readHealth(),
    ).rejects.toThrow("The Local API takes no client without a certificate");
  });

  test("a Local API that never asks for a certificate signs nobody in, and says how to turn it on", async () => {
    const { url } = await serve({ asksForCertificates: false });

    await expect(machineClient(url).login()).rejects.toThrow(
      CROWDSEC_LOGIN_HINTS.certificateNotAsked,
    );
  });

  test("its key never leaves in a message", async () => {
    const { lapi, url } = await serve();
    lapi.failEveryRequestWith = 500;

    const failure: Error = (await machineClient(url)
      .login()
      .catch((error: Error) => {
        return error;
      })) as Error;

    expect(failure.message).not.toContain(certificates.agent.key.trim());
    expect(failure.message).not.toContain("PRIVATE KEY");
  });

  test("the token's machine is read for what to say, and nothing else", () => {
    expect(
      readCrowdSecTokenMachineId(
        `eyJhbGciOiJIUzI1NiJ9.${Buffer.from(JSON.stringify({ id: "oneuptime@10.0.0.5" })).toString("base64url")}.sig`,
      ),
    ).toBe("oneuptime@10.0.0.5");
    expect(readCrowdSecTokenMachineId("not-a-jwt")).toBeNull();
    expect(readCrowdSecTokenMachineId("a.%%%.c")).toBeNull();
    expect(
      readCrowdSecTokenMachineId(
        `x.${Buffer.from(JSON.stringify({ exp: 1 })).toString("base64url")}.y`,
      ),
    ).toBeNull();
  });
});

describe("which certificate failed, by the code the request failed with", () => {
  test("the Local API's, against the CA the connection holds or the CAs OneUptime trusts", () => {
    for (const code of [
      "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
      "SELF_SIGNED_CERT_IN_CHAIN",
      "DEPTH_ZERO_SELF_SIGNED_CERT",
      "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
    ]) {
      expect(
        describeCrowdSecCertificateFailure({
          code,
          host: HOST,
          hasCaCertificate: false,
          hasClientCertificate: false,
        }),
      ).toContain("signed by a CA OneUptime does not trust");
      expect(
        describeCrowdSecCertificateFailure({
          code,
          host: HOST,
          hasCaCertificate: true,
          hasClientCertificate: false,
        }),
      ).toContain("not signed by the CA certificate the connection holds");
    }

    expect(
      describeCrowdSecCertificateFailure({
        code: "CERT_HAS_EXPIRED",
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: false,
      }),
    ).toContain("has expired");
    expect(
      describeCrowdSecCertificateFailure({
        code: "ERR_TLS_CERT_ALTNAME_INVALID",
        host: HOST,
        hasCaCertificate: false,
        hasClientCertificate: false,
      }),
    ).toContain(`is not for ${HOST}`);
  });

  test("the client certificate, as the Local API refused it", () => {
    expect(
      describeCrowdSecCertificateFailure({
        code: "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA",
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: true,
      }),
    ).toContain("it is not signed by the CA the Local API trusts for machines");
    expect(
      describeCrowdSecCertificateFailure({
        code: "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED",
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: true,
      }),
    ).toContain("it has expired");
    expect(
      describeCrowdSecCertificateFailure({
        code: "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED",
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: false,
      }),
    ).toContain("takes no client without a certificate");
    expect(
      describeCrowdSecCertificateFailure({
        code: "ERR_OSSL_X509_KEY_VALUES_MISMATCH",
        host: HOST,
        hasCaCertificate: false,
        hasClientCertificate: true,
      }),
    ).toContain("could not use the client certificate and key");

    // Over TLS 1.2 the alert is in the words alone, under EPROTO.
    expect(
      describeCrowdSecCertificateFailure({
        code: LAPI_UNKNOWN_CA_TLS12.code,
        message: LAPI_UNKNOWN_CA_TLS12.message,
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: true,
      }),
    ).toContain("it is not signed by the CA the Local API trusts for machines");
    expect(
      describeCrowdSecCertificateFailure({
        code: "EPROTO",
        message: "write EPROTO ...:tlsv13 alert certificate required:...",
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: false,
      }),
    ).toContain("takes no client without a certificate");
    // An EPROTO that names no alert is no certificate's.
    expect(
      describeCrowdSecCertificateFailure({
        code: "EPROTO",
        message: "write EPROTO wrong version number",
        host: HOST,
        hasCaCertificate: true,
        hasClientCertificate: true,
      }),
    ).toBeNull();
  });

  test("anything else is no certificate's failure, and keeps its own words", () => {
    for (const code of [
      "ECONNREFUSED",
      "ETIMEDOUT",
      "ENOTFOUND",
      "",
      undefined,
    ]) {
      expect(
        describeCrowdSecCertificateFailure({
          code,
          host: HOST,
          hasCaCertificate: true,
          hasClientCertificate: true,
        }),
      ).toBeNull();
    }
  });
});

describe("the certificates a connection holds, checked before it is saved", () => {
  const titles: {
    caCertificate: string;
    clientCertificate: string;
    clientKey: string;
  } = {
    caCertificate: "CA certificate",
    clientCertificate: "Client certificate",
    clientKey: "Client key",
  };

  function check(data: {
    caCertificate?: string;
    clientCertificate?: string;
    clientKey?: string;
    isHttps?: boolean;
  }): ReturnType<typeof readCrowdSecCertificates> {
    return readCrowdSecCertificates({
      certificates: data,
      isHttps: data.isHttps !== false,
      titles,
    });
  }

  test("a CA, a bundle of CAs, and a client certificate with its key are taken", () => {
    expect(check({ caCertificate: certificates.ca })).toEqual({
      caCertificate: certificates.ca.trim(),
    });
    expect(
      check({ caCertificate: `${certificates.ca}\n${certificates.otherCa}` })
        .caCertificate,
    ).toContain("-----END CERTIFICATE-----");
    expect(
      check({
        clientCertificate: certificates.agent.certificate,
        clientKey: certificates.agent.key,
      }),
    ).toEqual({
      clientCertificate: certificates.agent.certificate.trim(),
      clientKey: certificates.agent.key.trim(),
    });
    expect(check({})).toEqual({});
  });

  test("a key behind a passphrase is refused, with how to save it without one", () => {
    expect(() => {
      return check({
        clientCertificate: certificates.agent.certificate,
        clientKey: certificates.encryptedKey,
      });
    }).toThrow(
      "Client key is protected with a passphrase, which OneUptime cannot give it.",
    );
  });

  test("a key that is not the certificate's is refused", () => {
    expect(() => {
      return check({
        clientCertificate: certificates.agent.certificate,
        clientKey: certificates.strangerKey,
      });
    }).toThrow("Client key is not the key of the Client certificate.");
  });

  test("a certificate with no key, or a key with no certificate, is refused", () => {
    expect(() => {
      return check({ clientCertificate: certificates.agent.certificate });
    }).toThrow("Give both, or neither.");
    expect(() => {
      return check({ clientKey: certificates.agent.key });
    }).toThrow("Give both, or neither.");
  });

  test("a private key where a certificate goes, and a certificate with the key, are refused", () => {
    expect(() => {
      return check({ caCertificate: certificates.agent.key });
    }).toThrow("CA certificate holds a private key.");
    expect(() => {
      return check({
        clientCertificate: certificates.agent.certificate,
        clientKey: `${certificates.agent.certificate}\n${certificates.agent.key}`,
      });
    }).toThrow("Client key holds a certificate as well as a key.");
  });

  test("what is no certificate, or no key, in PEM is refused, naming its field", () => {
    expect(() => {
      return check({ caCertificate: "my CA" });
    }).toThrow("CA certificate is not a certificate in PEM.");
    expect(() => {
      return check({
        caCertificate:
          "-----BEGIN CERTIFICATE-----\nnot base64 at all\n-----END CERTIFICATE-----",
      });
    }).toThrow("CA certificate is not a certificate in PEM.");
    expect(() => {
      return check({
        clientCertificate: certificates.agent.certificate,
        clientKey: "a key",
      });
    }).toThrow("Client key is not a private key in PEM.");
  });

  test("none of it is taken over http, where none of it would be used", () => {
    expect(() => {
      return check({ caCertificate: certificates.ca, isHttps: false });
    }).toThrow("CA certificate is used only over https");
    expect(() => {
      return check({
        clientCertificate: certificates.agent.certificate,
        clientKey: certificates.agent.key,
        isHttps: false,
      });
    }).toThrow("Client certificate is used only over https");
  });
});

describe("the connection's settings, with a certificate in place of the password", () => {
  function settings(data: {
    lapiUrl?: string;
    machineId?: string;
    password?: string;
    caCertificate?: string;
    clientCertificate?: string;
    clientKey?: string;
  }): SecurityConnectorSettings {
    return {
      provider: SecurityEventConnectorProvider.CrowdSec,
      config: {
        lapiUrl: data.lapiUrl ?? `https://${HOST}:8443`,
        ...(data.machineId !== undefined ? { machineId: data.machineId } : {}),
        [BLOCK_INDICATORS_KEY]: true,
      },
      secrets: {
        ...(data.password !== undefined ? { password: data.password } : {}),
        ...(data.caCertificate
          ? { [CROWDSEC_CA_CERTIFICATE_KEY]: data.caCertificate }
          : {}),
        ...(data.clientCertificate
          ? { [CROWDSEC_CLIENT_CERTIFICATE_KEY]: data.clientCertificate }
          : {}),
        ...(data.clientKey
          ? { [CROWDSEC_CLIENT_KEY_KEY]: data.clientKey }
          : {}),
      },
      alertingOnly: true,
    };
  }

  test("a client certificate and its key are a machine: no ID or password is asked", () => {
    const read: CrowdSecLapiSettings | null =
      CrowdSecConnector.readLapiSettings(
        settings({
          caCertificate: certificates.ca,
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }),
      );

    expect(read).toEqual({
      lapiUrl: `https://${HOST}:8443`,
      machineId: "",
      password: "",
      caCertificate: certificates.ca.trim(),
      clientCertificate: certificates.agent.certificate.trim(),
      clientKey: certificates.agent.key.trim(),
    });
  });

  test("a password and a certificate together are refused, saying how to keep one", () => {
    expect(() => {
      return CrowdSecConnector.readLapiSettings(
        settings({
          machineId: MACHINE,
          password: PASSWORD,
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }),
      );
    }).toThrow(
      "A machine signs in with its Machine password or with a Client certificate, not both. Remove the stored Machine password to sign in with the certificate, or remove the certificate and its key.",
    );
  });

  test("a CA beside a password machine is kept for the Local API's certificate", () => {
    expect(
      CrowdSecConnector.readLapiSettings(
        settings({
          machineId: MACHINE,
          password: PASSWORD,
          caCertificate: certificates.ca,
        }),
      ),
    ).toEqual({
      lapiUrl: `https://${HOST}:8443`,
      machineId: MACHINE,
      password: PASSWORD,
      caCertificate: certificates.ca.trim(),
    });
  });

  test("a URL with no machine, or a machine with no URL, is refused", () => {
    expect(() => {
      return CrowdSecConnector.readLapiSettings(settings({}));
    }).toThrow("Missing: Machine ID, Machine password.");
    expect(() => {
      return CrowdSecConnector.readLapiSettings(
        settings({
          lapiUrl: "",
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }),
      );
    }).toThrow("Missing: Local API URL.");
  });
});

describe("Test connection names which certificate failed", () => {
  const connector: CrowdSecConnector = new CrowdSecConnector(loopbackTransport);

  function tlsSettings(
    url: string,
    tls: CrowdSecLapiTls,
  ): SecurityConnectorSettings {
    return {
      provider: SecurityEventConnectorProvider.CrowdSec,
      config: { lapiUrl: url },
      secrets: {
        ...(tls.caCertificate
          ? { [CROWDSEC_CA_CERTIFICATE_KEY]: tls.caCertificate }
          : {}),
        ...(tls.clientCertificate
          ? { [CROWDSEC_CLIENT_CERTIFICATE_KEY]: tls.clientCertificate }
          : {}),
        ...(tls.clientKey ? { [CROWDSEC_CLIENT_KEY_KEY]: tls.clientKey } : {}),
      },
      alertingOnly: true,
    };
  }

  function byName(
    checks: Array<SecurityConnectorCheck>,
    name: string,
  ): SecurityConnectorCheck | undefined {
    return checks.find((check: SecurityConnectorCheck): boolean => {
      return check.name === name;
    });
  }

  test("the Local API's certificate, with no CA given: the CA to paste, and no advice on reaching it", async () => {
    const { url } = await serve();
    const checks: Array<SecurityConnectorCheck> =
      await connector.testConnection(
        tlsSettings(url, {
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }),
        { requestTimeoutInMs: 20000 },
      );
    const reach: SecurityConnectorCheck | undefined = byName(
      checks,
      CROWDSEC_REACH_CHECK_NAME,
    );

    expect(reach?.status).toBe("fail");
    expect(reach?.message).toContain(
      "The Local API's certificate is signed by a CA OneUptime does not trust",
    );
    expect(reach?.remediation).toBeUndefined();
    expect(byName(checks, CROWDSEC_SIGN_IN_CHECK_NAME)?.status).toBe("skip");
  });

  test("with the CA and the machine's certificate, it reaches the Local API and names the machine it signed in as", async () => {
    const { url } = await serve();
    const checks: Array<SecurityConnectorCheck> =
      await connector.testConnection(
        tlsSettings(url, {
          caCertificate: certificates.ca,
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }),
        { requestTimeoutInMs: 20000 },
      );

    expect(byName(checks, CROWDSEC_REACH_CHECK_NAME)).toEqual(
      expect.objectContaining({
        status: "pass",
        message: `https://${HOST}:${new URL(url).port} answers, over https with a certificate your CA certificate signed.`,
      }),
    );
    expect(byName(checks, CROWDSEC_SIGN_IN_CHECK_NAME)).toEqual(
      expect.objectContaining({
        status: "pass",
        message:
          "Signed in with the client certificate, as the machine oneuptime@127.0.0.1.",
      }),
    );
  });

  test("the client certificate, when another CA signed it: no advice on reaching the Local API", async () => {
    const refused: CrowdSecConnector = new CrowdSecConnector(
      refusedBy(LAPI_UNKNOWN_CA_TLS12),
    );
    const checks: Array<SecurityConnectorCheck> = await refused.testConnection(
      tlsSettings(`https://${HOST}:8443`, {
        caCertificate: certificates.ca,
        clientCertificate: certificates.otherAgent.certificate,
        clientKey: certificates.otherAgent.key,
      }),
      { requestTimeoutInMs: 20000 },
    );
    const reach: SecurityConnectorCheck | undefined = byName(
      checks,
      CROWDSEC_REACH_CHECK_NAME,
    );

    expect(reach?.status).toBe("fail");
    expect(reach?.message).toContain(
      "The Local API refused the client certificate: it is not signed by the CA the Local API trusts for machines",
    );
    expect(reach?.remediation).toBeUndefined();
    expect(byName(checks, CROWDSEC_SIGN_IN_CHECK_NAME)?.status).toBe("skip");
  });

  test("an unreachable Local API keeps its advice on reaching it", async () => {
    const unreachable: CrowdSecConnector = new CrowdSecConnector(
      refusedBy({
        code: "ECONNREFUSED",
        message: "connect ECONNREFUSED 127.0.0.1:8443",
      }),
    );
    const checks: Array<SecurityConnectorCheck> =
      await unreachable.testConnection(
        tlsSettings(`https://${HOST}:8443`, {
          caCertificate: certificates.ca,
          clientCertificate: certificates.agent.certificate,
          clientKey: certificates.agent.key,
        }),
        { requestTimeoutInMs: 20000 },
      );

    expect(byName(checks, CROWDSEC_REACH_CHECK_NAME)?.remediation).toContain(
      "LAPI listens on 127.0.0.1:8080 unless told otherwise.",
    );
  });

  test("the client certificate's OU, at the sign-in", async () => {
    const { url } = await serve();
    const checks: Array<SecurityConnectorCheck> =
      await connector.testConnection(
        tlsSettings(url, {
          caCertificate: certificates.ca,
          clientCertificate: certificates.bouncerOu.certificate,
          clientKey: certificates.bouncerOu.key,
        }),
        { requestTimeoutInMs: 20000 },
      );

    expect(byName(checks, CROWDSEC_REACH_CHECK_NAME)?.status).toBe("pass");
    expect(byName(checks, CROWDSEC_SIGN_IN_CHECK_NAME)?.status).toBe("fail");
    expect(byName(checks, CROWDSEC_SIGN_IN_CHECK_NAME)?.message).toContain(
      "client certificate OU [bouncer-ou] doesn't match expected OU [agent-ou]",
    );
    expect(byName(checks, CROWDSEC_SIGN_IN_CHECK_NAME)?.message).toContain(
      CROWDSEC_LOGIN_HINTS.certificateOu,
    );
  });
});
