/**
 * The certificate authorities of your own OneUptime trusts, as Admin Health
 * says them (#12974): a file it cannot use is to fix, a certificate that
 * expires within 30 days is worth a look and one that has expired is to fix,
 * each named by its subject and expiry; and every fix names the one setting
 * that trusts a certificate authority on the install it runs on:
 * TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on
 * Kubernetes, never NODE_EXTRA_CA_CERTS, which config.env does not pass.
 */

import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import TrustedCaCertificatesHealthUtil, {
  INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
  InstallationHealthTrustedCaCertificate,
  TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS,
  TrustedCaCertificateNotice,
  TrustedCaCertificateNoticeKind,
} from "../../../Types/InstallationHealth/TrustedCaCertificatesHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, test } from "@jest/globals";

const ROOT: InstallationHealthTrustedCaCertificate = {
  subject: "O=Example Corp, CN=Example Corp Root CA",
  expiresAt: "2027-01-01T00:00:00.000Z",
  daysUntilExpiry: 12,
  fingerprint:
    "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89",
};

const PROXY_CA: InstallationHealthTrustedCaCertificate = {
  subject: "CN=Example Proxy CA",
  expiresAt: "2026-11-30T00:00:00.000Z",
  daysUntilExpiry: -4,
  fingerprint:
    "01:02:03:04:05:06:07:08:09:0A:0B:0C:0D:0E:0F:10:11:12:13:14:15:16:17:18:19:1A:1B:1C:1D:1E:1F:20",
};

const LONG_LIVED: InstallationHealthTrustedCaCertificate = {
  subject: "CN=Example Long Lived CA",
  expiresAt: "2036-01-01T00:00:00.000Z",
  daysUntilExpiry: 3_300,
  fingerprint:
    "FF:EE:DD:CC:BB:AA:99:88:77:66:55:44:33:22:11:00:FF:EE:DD:CC:BB:AA:99:88:77:66:55:44:33:22:11:00",
};

const ids: (findings: Array<InstallationHealthFinding>) => Array<string> = (
  findings: Array<InstallationHealthFinding>,
): Array<string> => {
  return findings.map((finding: InstallationHealthFinding): string => {
    return finding.id;
  });
};

describe("Admin Health's findings of your own certificate authorities", () => {
  test("nothing where no file is named, or every certificate has longer than 30 days", () => {
    expect(
      InstallationHealthUtil.trustedCaCertificateFindings(undefined, null),
    ).toEqual([]);
    expect(
      InstallationHealthUtil.trustedCaCertificateFindings(
        {
          certificates: [
            LONG_LIVED,
            {
              ...ROOT,
              daysUntilExpiry: TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS + 1,
            },
          ],
        },
        null,
      ),
    ).toEqual([]);
  });

  test("one expired is to fix, one expiring within 30 days worth a look, the soonest first", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.trustedCaCertificateFindings(
        { certificates: [LONG_LIVED, ROOT, PROXY_CA], problem: null },
        ServerInstallKind.DockerCompose,
      );

    expect(ids(findings)).toEqual([
      `${InstallationHealthFindingId.TrustedCaCertificateExpiry}-0102030405060708`,
      `${InstallationHealthFindingId.TrustedCaCertificateExpiry}-abcdef0123456789`,
    ]);

    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TrustedCaCertificateExpiry
      ].words,
    );
    expect(findings[0]!.sentence).toContain(
      "CN=Example Proxy CA, a certificate authority OneUptime trusts as your own, expired on ",
    );

    expect(findings[1]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[1]!.words).toBe(
      INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
    );
    expect(findings[1]!.sentence).toContain(
      "O=Example Corp, CN=Example Corp Root CA, a certificate authority OneUptime trusts as your own, expires in 12 days, on ",
    );

    for (const finding of findings) {
      expect(finding.title).toBe("Your own certificate authority");
      expect(finding.fixSentence).toBe(
        "Put its renewed certificate in the file TRUSTED_CA_CERTIFICATES_FILE names in config.env, then restart OneUptime: npm stop, then npm start.",
      );
      // No page of the Admin Dashboard sets it: its guide says how (#12791).
      expect(finding.adminPath).toBeNull();
      // Its section of the OneUptime Health page, as every finding's (#12794).
      expect(finding.guidePath).toBe(
        ONEUPTIME_HEALTH_GUIDES.ownCertificateAuthority,
      );
      // Its subject and expiry, never anything of the certificate itself.
      expect(JSON.stringify(finding)).not.toContain("AB:CD");
    }
  });

  test("a file that cannot be read, or holds no certificate, is to fix", () => {
    const unreadable: Array<InstallationHealthFinding> =
      InstallationHealthUtil.trustedCaCertificateFindings(
        { certificates: [], problem: "unreadable", reason: "ENOENT" },
        ServerInstallKind.Kubernetes,
      );

    expect(ids(unreadable)).toEqual([
      InstallationHealthFindingId.TrustedCaCertificatesUnreadable,
    ]);
    expect(unreadable[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(unreadable[0]!.sentence).toBe(
      "OneUptime could not read the file of certificate authorities it was given to trust (ENOENT), so it refuses the servers your own certificate authority signed.",
    );
    expect(unreadable[0]!.fixSentence).toContain("ssl.trustedCaBundle");

    const empty: Array<InstallationHealthFinding> =
      InstallationHealthUtil.trustedCaCertificateFindings(
        { certificates: [], problem: "no-certificates" },
        ServerInstallKind.DockerCompose,
      );

    expect(empty[0]!.words).toBe(
      INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
    );
    expect(empty[0]!.fixSentence).toBe(
      "Put your certificate authorities' certificates, as PEM, in the file TRUSTED_CA_CERTIFICATES_FILE names in config.env, and let everyone read it (chmod 644). Then restart OneUptime: npm stop, then npm start.",
    );
  });

  test("the notices: kinds, and the id a certificate keeps", () => {
    expect(
      TrustedCaCertificatesHealthUtil.getNotices({
        certificates: [ROOT, PROXY_CA],
      }).map((notice: TrustedCaCertificateNotice) => {
        return notice.kind;
      }),
    ).toEqual([
      TrustedCaCertificateNoticeKind.Expired,
      TrustedCaCertificateNoticeKind.Expiring,
    ]);
    expect(TrustedCaCertificatesHealthUtil.getIdSuffix(ROOT)).toBe(
      "abcdef0123456789",
    );
  });
});

describe("each fix names the setting that trusts a certificate authority on its install", () => {
  test.each([
    [
      InstallationHealthFindingId.InsecureTlsBypass,
      ServerInstallKind.DockerCompose,
      "Remove NODE_TLS_REJECT_UNAUTHORIZED=0 from the Docker Compose override file that sets it: config.env passes it to no container. To trust your own certificate authority, name its PEM file in TRUSTED_CA_CERTIFICATES_FILE in config.env, then run npm start.",
    ],
    [
      InstallationHealthFindingId.InsecureTlsBypass,
      ServerInstallKind.Kubernetes,
      "Set ssl.skipVerification to false and remove any NODE_TLS_REJECT_UNAUTHORIZED from extraEnv. To trust your own certificate authority, give it in ssl.trustedCaBundle, then run helm upgrade.",
    ],
    [
      InstallationHealthFindingId.InsecureTlsBypass,
      null,
      "Remove NODE_TLS_REJECT_UNAUTHORIZED=0, and have OneUptime trust your own certificate authority instead: TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes.",
    ],
    [
      InstallationHealthFindingId.NetworkTlsFailed,
      ServerInstallKind.DockerCompose,
      "If this network inspects TLS, name its certificate authority's PEM file in TRUSTED_CA_CERTIFICATES_FILE in config.env and run npm start. Otherwise check that {{host}} is the right address.",
    ],
    [
      InstallationHealthFindingId.NetworkTlsFailed,
      ServerInstallKind.Kubernetes,
      "If this network inspects TLS, give its certificate authority in ssl.trustedCaBundle and run helm upgrade. Otherwise check that {{host}} is the right address.",
    ],
  ])(
    "%s on %s",
    (
      id: InstallationHealthFindingId,
      installKind: ServerInstallKind | null,
      fix: string,
    ) => {
      expect(InstallationHealthUtil.getFix(id, installKind)).toBe(fix);
    },
  );

  test("none of them sends anyone to NODE_EXTRA_CA_CERTS, which config.env does not pass", () => {
    for (const id of [
      InstallationHealthFindingId.InsecureTlsBypass,
      InstallationHealthFindingId.NetworkTlsFailed,
      InstallationHealthFindingId.TrustedCaCertificatesUnreadable,
      InstallationHealthFindingId.TrustedCaCertificateExpiry,
    ]) {
      for (const installKind of [
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
        null,
      ]) {
        expect(InstallationHealthUtil.getFix(id, installKind)).not.toContain(
          "NODE_EXTRA_CA_CERTS",
        );
      }
    }
  });
});
