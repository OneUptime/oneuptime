import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { getInstallKindWords } from "../../../Types/InstallationHealth/InstallKindWords";
import NetworkPageUtil, {
  NETWORK_PAGE_AROUND_THE_PROXY_ON,
  NETWORK_PAGE_WORDS,
  NetworkPageAnswer,
  NetworkPageFacts,
  NetworkPageRow,
  NetworkPageRowState,
} from "../../../Types/InstallationHealth/NetworkPage";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * ADMIN > HEALTH > NETWORK & DOMAINS ON THE STANDALONE QUICKSTART (#13059).
 *
 * Whether OneUptime's gateway can be opened around the proxy is checked
 * where OneUptime runs: npm run doctor on Docker Compose, diagnose.sh on
 * Kubernetes. The quickstart has neither, and its own doctor
 * (docker compose -f compose.quickstart.yml run --rm doctor) reads neither
 * its ports nor TRUSTED_PROXY_HOPS, so its row says so, with the
 * quickstart's step that keeps the gateway behind a proxy on the same
 * server: its ports on 127.0.0.1, in the .env beside compose.quickstart.yml.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const READ_AT: Date = new Date("2026-12-08T10:00:00.000Z");

// What the quickstart does not have (QuickstartFixes.test.ts says why each).
const NOT_ON_THE_QUICKSTART: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

const QUICKSTART_COMPOSE: string = fs.readFileSync(
  path.join(REPOSITORY_ROOT, "compose.quickstart.yml"),
  "utf8",
);

// A setting compose.quickstart.yml hands on from .env: ${NAME...}, or NAME: null.
const isReadFromDotEnv: (name: string) => boolean = (name: string): boolean => {
  return (
    QUICKSTART_COMPOSE.includes(`\${${name}:`) ||
    QUICKSTART_COMPOSE.includes(`\${${name}}`) ||
    new RegExp(`^\\s+${name}: null$`, "m").test(QUICKSTART_COMPOSE)
  );
};

// As the page reads it: through JSON, as the API sends it.
const pageOn: (installKind: ServerInstallKind | null) => NetworkPageAnswer = (
  installKind: ServerInstallKind | null,
): NetworkPageAnswer => {
  const facts: NetworkPageFacts = {
    installKind: installKind,
    publicAddress: "https://oneuptime.example.com",
    address: null,
    servedCertificate: null,
    visitors: null,
    customDomainCounts: null,
    customDomainCertificates: null,
    tlsCertificateIssues: null,
    network: null,
  };
  const page: NetworkPageAnswer | null = NetworkPageUtil.parse(
    JSON.parse(
      JSON.stringify(NetworkPageUtil.build({ facts: facts, readAt: READ_AT })),
    ),
  );

  expect(page).not.toBeNull();

  return page!;
};

const aroundTheProxyOn: (
  installKind: ServerInstallKind | null,
) => NetworkPageRow = (
  installKind: ServerInstallKind | null,
): NetworkPageRow => {
  const row: NetworkPageRow | undefined = NetworkPageUtil.getVisitorRows(
    pageOn(installKind),
  ).find((candidate: NetworkPageRow): boolean => {
    return candidate.key === "around-the-proxy";
  });

  expect(row).toBeDefined();

  return row!;
};

describe("the gateway around the proxy, on the quickstart", () => {
  test("says its doctor does not check it, and its own step to keep the gateway behind the proxy", () => {
    const row: NetworkPageRow = aroundTheProxyOn(QUICKSTART);

    expect(row.state).toBe(NetworkPageRowState.NotChecked);
    expect(row.detail).toEqual({
      words: NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart,
      values: {},
    });
    expect(row.detail!.words).toContain(
      "in .env beside compose.quickstart.yml",
    );
    expect(row.detail!.words).toContain(
      "then run docker compose -f compose.quickstart.yml up -d.",
    );
  });

  test("names none of what the quickstart does not have, and only settings it reads from .env", () => {
    const words: string = NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart;

    expect(NOT_ON_THE_QUICKSTART.exec(words)?.[0] || null).toBeNull();

    const settings: Array<string> =
      words.match(/\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g) || [];

    expect(settings).toEqual(["ONEUPTIME_HTTP_PORT", "STATUS_PAGE_HTTPS_PORT"]);

    for (const setting of settings) {
      expect({ setting, read: isReadFromDotEnv(setting) }).toEqual({
        setting,
        read: true,
      });
    }
  });

  test("has the placeholders of the words for both, and is a sentence the locales read", () => {
    expect(
      getTemplatePlaceholders(NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart),
    ).toEqual(getTemplatePlaceholders(NETWORK_PAGE_WORDS.aroundTheProxy));
    expect(NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart.endsWith(".")).toBe(
      true,
    );
    expect(Object.values(NETWORK_PAGE_WORDS)).toContain(
      NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart,
    );
  });

  test("is picked by the install kind: the quickstart's own, the words for both on the rest", () => {
    expect(
      getInstallKindWords({
        installKind: QUICKSTART,
        both: NETWORK_PAGE_WORDS.aroundTheProxy,
        byInstallKind: NETWORK_PAGE_AROUND_THE_PROXY_ON,
      }),
    ).toBe(NETWORK_PAGE_WORDS.aroundTheProxyOnQuickstart);

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      null,
    ]) {
      const row: NetworkPageRow = aroundTheProxyOn(installKind);

      expect({ installKind, detail: row.detail }).toEqual({
        installKind,
        detail: { words: NETWORK_PAGE_WORDS.aroundTheProxy, values: {} },
      });
      expect(row.state).toBe(NetworkPageRowState.NotChecked);
    }
  });
});
