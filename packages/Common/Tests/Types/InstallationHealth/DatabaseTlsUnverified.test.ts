import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthRuntimeConfig,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";

/*
 * POSTGRESQL REACHED OVER TLS WITHOUT CHECKING ITS CERTIFICATE (#12856).
 *
 * A CA given with DATABASE_SSL_REJECT_UNAUTHORIZED unset (externalPostgres.ssl
 * with a CA and no verify, in the Helm chart) still encrypts without checking
 * the certificate, as it did before: whoever can get between OneUptime and
 * PostgreSQL can pose as the database. OneUptime Health says so, as a warning
 * on the PostgreSQL page, with the setting of the install it runs on.
 */

const EARLIER: string = "2026-11-10T09:30:00.000Z";

// A server with nothing else to say.
function facts(
  runtimeConfig: InstallationHealthRuntimeConfig,
  installKind?: ServerInstallKind | undefined,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "Worker", waiting: 0, workers: 1, overdue: 0 }],
    ownChecks: { alertsLateSince: null, capacityLateSince: null },
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    runtimeConfig: runtimeConfig,
    installKind: installKind,
  };
}

function unverifiedFinding(
  data: InstallationHealthFacts,
): InstallationHealthFinding | undefined {
  return InstallationHealthUtil.evaluate(data).find(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id === InstallationHealthFindingId.DatabaseTlsUnverified;
    },
  );
}

describe("OneUptime Health on PostgreSQL's certificate", () => {
  test("TLS with the certificate not checked is a warning on the PostgreSQL page, naming both installs' setting", () => {
    const finding: InstallationHealthFinding | undefined = unverifiedFinding(
      facts({ isDatabaseTlsUnverified: true }),
    );

    expect(finding).toBeDefined();
    expect(finding!.id).toBe("database-tls-unverified");
    expect(finding!.level).toBe(InstallationHealthLevel.Warn);
    expect(finding!.title).toBe("PostgreSQL TLS certificate");
    expect(finding!.sentence).toBe(
      "OneUptime connects to PostgreSQL over TLS but does not check its certificate (DATABASE_SSL_REJECT_UNAUTHORIZED is not true), even against a CA it was given: whoever can get between them can pose as the database and read what OneUptime sends it.",
    );
    expect(finding!.fixSentence).toBe(
      "Have OneUptime check the certificate: DATABASE_SSL_REJECT_UNAUTHORIZED=true in config.env on Docker Compose, externalPostgres.ssl.verify: true in the Helm values on Kubernetes. Give the CA that signed it too, unless a public CA did.",
    );
    expect(finding!.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.postgres);
    // Its guide, with the steps for Docker Compose and Kubernetes (#12794).
    expect(finding!.guidePath).toBe(
      ONEUPTIME_HEALTH_GUIDES.postgresTlsCertificate,
    );
  });

  test("each install is told its own setting", () => {
    expect(
      unverifiedFinding(
        facts(
          { isDatabaseTlsUnverified: true },
          ServerInstallKind.DockerCompose,
        ),
      )!.fixSentence,
    ).toBe(
      "Set DATABASE_SSL_REJECT_UNAUTHORIZED=true in config.env, with the CA that signed the certificate in DATABASE_SSL_CA unless a public CA did, and run npm start.",
    );
    expect(
      unverifiedFinding(
        facts({ isDatabaseTlsUnverified: true }, ServerInstallKind.Kubernetes),
      )!.fixSentence,
    ).toBe(
      "Set externalPostgres.ssl.verify: true in the Helm values, with the CA that signed the certificate in externalPostgres.ssl.ca unless a public CA did, and run helm upgrade.",
    );
  });

  test("a certificate that is checked, no TLS, or a server from before #12856: nothing", () => {
    for (const isDatabaseTlsUnverified of [false, undefined]) {
      expect(
        unverifiedFinding(facts({ isDatabaseTlsUnverified })),
      ).toBeUndefined();
    }

    expect(
      InstallationHealthUtil.evaluate(
        facts({ isDatabaseTlsUnverified: false }),
      ),
    ).toEqual([]);
  });

  test("the answer carries it, and reads back", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts(
        { isDatabaseTlsUnverified: true },
        ServerInstallKind.Kubernetes,
      ),
      addressProof: null,
      checkedAt: EARLIER,
    });
    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(
      read!.findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toContain(InstallationHealthFindingId.DatabaseTlsUnverified);
    expect(read).toEqual(answer);
  });
});
