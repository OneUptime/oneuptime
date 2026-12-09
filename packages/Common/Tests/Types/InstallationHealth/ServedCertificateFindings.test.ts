/**
 * The certificate people get at HOST, on Admin Health (#12970): HOST's
 * failed first order as a finding to fix, with Let's Encrypt's reason; a
 * certificate at the operator's proxy that expires soon, with its issuer
 * and date; one browsers refuse; one the server could not read from inside
 * its own network, which is never to fix. And the setup checklist's HTTPS
 * step, done only while browsers take it.
 */

import InstallationHealthUtil, {
  INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS,
  INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthTlsCertificateIssue,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  ServedCertificateFact,
  ServedCertificateState,
} from "../../../Types/InstallationHealth/ServedCertificate";
import { CertificateOrderFailureCause } from "../../../Types/CustomDomain/CertificateOrderFailureCause";
import ServerSetupChecklistUtil, {
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, test } from "@jest/globals";

const HOST: string = "oneuptime.example.com";

const CAA_REASON: string =
  "Let's Encrypt refused the certificate for oneuptime.example.com: CAA record for example.com prevents issuance. Add letsencrypt.org to that CAA record, or remove the record.";

const hostNotIssued: InstallationHealthTlsCertificateIssue = {
  domain: HOST,
  status: "not_issued",
  daysUntilExpiry: 0,
  recentOrderFailures: 1,
  lastOrderError: CAA_REASON,
  isPrimaryHost: true,
  lastOrderCause: CertificateOrderFailureCause.Caa,
};

function served(
  state: ServedCertificateState,
  overrides: Partial<ServedCertificateFact> = {},
): ServedCertificateFact {
  return {
    state: state,
    address: HOST,
    issuer: "Acme CA",
    expiresAt: "2026-12-14T10:00:00.000Z",
    daysUntilExpiry: 10,
    checkedAt: "2026-12-04T10:00:00.000Z",
    ...overrides,
  };
}

function tlsFindings(facts: {
  tlsCertificateIssues?: Array<InstallationHealthTlsCertificateIssue>;
  servedCertificate?: ServedCertificateFact | null;
}): Array<InstallationHealthFinding> {
  const all: InstallationHealthFacts =
    facts as unknown as InstallationHealthFacts;

  return [
    ...InstallationHealthUtil.tlsCertificateFindings(all),
    ...InstallationHealthUtil.servedCertificateFindings(all),
  ];
}

describe("HOST's first certificate, never issued", () => {
  test("is a TLS finding to fix for HOST, with the order's reason and HOST's fix by it", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      tlsCertificateIssues: [hostNotIssued],
      servedCertificate: served(ServedCertificateState.Placeholder, {
        issuer: "OneUptime",
        daysUntilExpiry: 2,
      }),
    });

    // The ingress's temporary certificate says the same: told once.
    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `${InstallationHealthFindingId.TlsCertificateExpiry}-${HOST}`,
      level: InstallationHealthLevel.Fix,
      words: INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS,
    });
    expect(findings[0]!.sentence).toBe(
      `People who open https://${HOST} get a temporary certificate: Let's Encrypt has not issued one yet: ${CAA_REASON}`,
    );
    expect(findings[0]!.fixSentence).toContain(
      `Add letsencrypt.org to the CAA record of ${HOST}`,
    );
    expect(findings[0]!.fixSentence).toContain("CoreSSL");
  });

  test("the setup checklist's failing HTTPS step is not said again on Health: the TLS finding speaks for it", () => {
    const https: ServerSetupCheckResult = {
      id: ServerSetupCheckId.Https,
      tier: ServerSetupChecklistUtil.getDefinition(ServerSetupCheckId.Https)
        .tier,
      status: ServerSetupStatus.Failing,
      isFinished: false,
    } as unknown as ServerSetupCheckResult;

    expect(
      InstallationHealthUtil.setupFindings({
        serverSetup: { checks: [https] },
      } as unknown as InstallationHealthFacts),
    ).toEqual([]);

    // Not set up at all (plain HTTP) is still the step's own finding.
    expect(
      InstallationHealthUtil.setupFindings({
        serverSetup: {
          checks: [{ ...https, status: ServerSetupStatus.NotSetUp }],
        },
      } as unknown as InstallationHealthFacts).map(
        (finding: InstallationHealthFinding): string => {
          return finding.id;
        },
      ),
    ).toEqual([`setup-${ServerSetupCheckId.Https}`]);
  });
});

describe("the certificate people get at HOST, read from the server", () => {
  test("one at the operator's proxy expiring in 10 days is worth a look, naming its issuer and date", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.ExpiringSoon),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.TlsServedCertificate,
      level: InstallationHealthLevel.Warn,
      times: { expiresAt: "2026-12-14T10:00:00.000Z" },
    });
    expect(findings[0]!.sentence).toBe(
      `The certificate people get at ${HOST}, issued by Acme CA, expires in 10 days, on 2026-12-14 10:00 UTC.`,
    );
    expect(findings[0]!.fixSentence).toBe(
      "Renew it where it is issued: your proxy, load balancer or cert-manager. OneUptime renews the certificates it orders by itself, and its CoreSSL log lines say why a renewal failed.",
    );
  });

  test("one the server could not open from inside its network says the check could not run, and is never to fix", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.Unreachable, {
        issuer: undefined,
        expiresAt: undefined,
        daysUntilExpiry: undefined,
        reason: "ETIMEDOUT",
      }),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.sentence).toBe(
      `OneUptime could not check the certificate people get at https://${HOST}: this server could not open it (ETIMEDOUT).`,
    );
    expect(findings[0]!.fixSentence).toContain("SSL Certificate monitor");
  });

  test.each([
    [
      ServedCertificateState.Untrusted,
      { reason: "UNABLE_TO_VERIFY_LEAF_SIGNATURE" },
      `People who open https://${HOST} get a certificate browsers do not trust, issued by Acme CA (UNABLE_TO_VERIFY_LEAF_SIGNATURE).`,
    ],
    [
      ServedCertificateState.WrongName,
      {},
      `People who open https://${HOST} get a certificate for another name, issued by Acme CA, so browsers refuse it.`,
    ],
    [
      ServedCertificateState.Expired,
      { expiresAt: "2026-12-01T10:00:00.000Z", daysUntilExpiry: -3 },
      `The certificate people get at ${HOST}, issued by Acme CA, expired on 2026-12-01 10:00 UTC, so browsers refuse it.`,
    ],
    [
      ServedCertificateState.Placeholder,
      { issuer: "OneUptime" },
      `People who open https://${HOST} get a temporary certificate, which browsers refuse: Let's Encrypt has not issued one yet.`,
    ],
  ])(
    "%s is to fix",
    (
      state: ServedCertificateState,
      overrides: Partial<ServedCertificateFact>,
      sentence: string,
    ) => {
      const findings: Array<InstallationHealthFinding> = tlsFindings({
        servedCertificate: served(state, overrides),
      });

      expect(findings).toHaveLength(1);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[0]!.sentence).toBe(sentence);
    },
  );

  test("a valid one, or none read (plain HTTP), says nothing", () => {
    expect(
      tlsFindings({
        servedCertificate: served(ServedCertificateState.Ok, {
          daysUntilExpiry: 60,
        }),
      }),
    ).toEqual([]);
    expect(tlsFindings({ servedCertificate: null })).toEqual([]);
    expect(tlsFindings({})).toEqual([]);
  });

  test("HOST's own certificate expiring is told once, with Let's Encrypt's reason, not again as the certificate people get", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      tlsCertificateIssues: [
        {
          domain: HOST,
          status: "expiring_soon",
          daysUntilExpiry: 10,
          recentOrderFailures: 1,
          lastOrderError: CAA_REASON,
          isPrimaryHost: true,
          lastOrderCause: CertificateOrderFailureCause.Caa,
        },
      ],
      servedCertificate: served(ServedCertificateState.ExpiringSoon),
    });

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([`${InstallationHealthFindingId.TlsCertificateExpiry}-${HOST}`]);
  });

  test("a certificate for another name is told beside HOST's own finding: it is not the one OneUptime holds", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      tlsCertificateIssues: [hostNotIssued],
      servedCertificate: served(ServedCertificateState.WrongName),
    });

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `${InstallationHealthFindingId.TlsCertificateExpiry}-${HOST}`,
      InstallationHealthFindingId.TlsServedCertificate,
    ]);
  });

  test("every state but a valid one has words and a fix", () => {
    for (const state of Object.values(ServedCertificateState)) {
      const variant: { words: string; fix: string } | null =
        INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS[state];

      expect([state, Boolean(variant)]).toEqual([
        state,
        state !== ServedCertificateState.Ok,
      ]);
    }
  });

  test("the finding survives the trip to the Admin Dashboard", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.ExpiringSoon),
    });

    const answer: unknown = JSON.parse(
      JSON.stringify({
        findings: findings,
        checked: [],
        version: {
          current: "1.0.0",
          latest: null,
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        products: null,
        addressProof: null,
        checkedAt: "2026-12-04T10:00:00.000Z",
      }),
    );

    expect(
      InstallationHealthUtil.parseAnswer(answer)?.findings[0],
    ).toMatchObject({
      id: InstallationHealthFindingId.TlsServedCertificate,
      times: { expiresAt: "2026-12-14T10:00:00.000Z" },
      plurals: { expiresIn: { count: 10 } },
    });
  });
});

/*
 * Your own certificate for HOST (SSL_CERTIFICATE_FILE, #12971): the
 * ingress serves it, so its temporary certificate means yours cannot be
 * served, and a certificate is renewed where its files or Secret are, never
 * at a proxy.
 */
describe("the certificate people get at HOST, when it is your own", () => {
  test("the ingress's temporary certificate says yours cannot be served, and where the reason is", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.Placeholder, {
        issuer: "OneUptime",
        daysUntilExpiry: 2,
        isOwnCertificate: true,
      }),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.TlsServedCertificate,
    );
    expect(findings[0]!.sentence).toBe(
      `People who open https://${HOST} get a temporary certificate, which browsers refuse: the ingress cannot serve your own certificate.`,
    );
    expect(findings[0]!.fixSentence).toBe(
      "The ingress's log says why, as npm run doctor (Docker Compose) and diagnose.sh (Kubernetes) do: a key that is not the certificate's, a certificate that does not cover HOST or has expired, or a file it cannot read. Fix that, and the ingress serves your certificate within a minute or two, with no restart.",
    );
  });

  test("one that expires soon is renewed where its files or Secret are, with the words of any other", () => {
    const own: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.ExpiringSoon, {
        isOwnCertificate: true,
      }),
    });
    const atAProxy: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.ExpiringSoon),
    });

    expect(own[0]!.sentence).toBe(atAProxy[0]!.sentence);
    expect(own[0]!.level).toBe(atAProxy[0]!.level);
    expect(own[0]!.fixSentence).toBe(
      "Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name (Docker Compose), or in the Secret ssl.certificate.existingSecret names (Kubernetes): the ingress serves them within a minute or two, with no restart.",
    );
  });

  test("one browsers refuse names the chain, and your own certificate authority", () => {
    const findings: Array<InstallationHealthFinding> = tlsFindings({
      servedCertificate: served(ServedCertificateState.Untrusted, {
        reason: "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
        isOwnCertificate: true,
      }),
    });

    expect(findings[0]!.fixSentence).toContain(
      "followed by its whole chain, in the file SSL_CERTIFICATE_FILE names",
    );
    expect(findings[0]!.fixSentence).toContain("TRUSTED_CA_CERTIFICATES_FILE");
  });

  test("a valid one says nothing, as any valid one", () => {
    expect(
      tlsFindings({
        servedCertificate: served(ServedCertificateState.Ok, {
          isOwnCertificate: true,
        }),
      }),
    ).toEqual([]);
  });

  test("each own wording is for a state that has a finding", () => {
    for (const state of Object.keys(
      INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS,
    ) as Array<ServedCertificateState>) {
      expect([
        state,
        Boolean(INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS[state]),
      ]).toEqual([state, true]);
    }
  });
});
