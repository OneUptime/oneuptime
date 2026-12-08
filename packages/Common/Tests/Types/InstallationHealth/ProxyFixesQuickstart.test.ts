import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "../../../Types/InstallationHealth/AddressCheck";
import AddressCheckFindings from "../../../Types/InstallationHealth/AddressCheckFindings";
import {
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  PROXY_FIXES,
  PROXY_FIXES_ON_QUICKSTART,
  ProxyFixKind,
  ProxyFixWords,
  getProxyFix,
} from "../../../Types/InstallationHealth/ProxyFixes";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * THE FIX FOR THE PROXY IN FRONT OF THE STANDALONE QUICKSTART (#13059).
 *
 * A proxy's own lines read the same in front of every install. Two steps
 * differ on the quickstart: it opens OneUptime's port 4317 for OTLP over
 * gRPC only while the .env beside compose.quickstart.yml sets
 * ONEUPTIME_OTLP_GRPC_PORT, which the full install sets by default; and it
 * is no Helm release, so ingress-nginx in front of it is never told to run
 * helm upgrade. Docker Compose, Kubernetes and a server that cannot tell
 * read what they read before.
 */

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const ADDRESS: string = "https://oneuptime.example.com";

// What the quickstart does not have (QuickstartFixes.test.ts says why each).
const NOT_ON_THE_QUICKSTART: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

/*
 * The proxies' own words, which are neither a Helm value nor a step of an
 * install, and which every install reads alike: gRPC, OTLP over gRPC's
 * service path, Caddy's matcher, the annotations of ingress-nginx and of
 * F5's NGINX Ingress Controller, and Traefik's and HAProxy's settings.
 */
const PROXYS_OWN_WORDS: RegExp =
  /\bgRPC\b|\/opentelemetry\.proto\.collector\.\*?|@otlpGrpc\b|\bnginx\.ingress\.kubernetes\.io\/[a-z-]+|\bnginx\.org\/[a-z-]+|\bpassHostHeader\b|\bforwardedHeaders\.trustedIPs\b|\bmaxRequestBodyBytes\b|\breq\.body_size\b/g;

const namesWhatTheQuickstartLacks: (text: string) => string | null = (
  text: string,
): string | null => {
  return (
    NOT_ON_THE_QUICKSTART.exec(
      text.replace(PROXYS_OWN_WORDS, "<proxy's own>"),
    )?.[0] || null
  );
};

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

// Every proxy the answers can name, and none.
const PROXIES: Array<AddressCheckProxy | null> = [
  ...Object.values(AddressCheckProxy),
  null,
];

// Every sentence the quickstart reads of its own.
const QUICKSTART_WORDS: Array<string> = Array.from(
  new Set<string>(
    (Object.values(PROXY_FIXES_ON_QUICKSTART) as Array<ProxyFixWords>).flatMap(
      (words: ProxyFixWords): Array<string> => {
        return [words.any, ...(Object.values(words.byProxy) as Array<string>)];
      },
    ),
  ),
);

// An address check whose gRPC call got no grpc-status back, through this proxy.
const grpcNotPassedOnThrough: (
  proxy: AddressCheckProxy | null,
) => AddressCheckResult = (
  proxy: AddressCheckProxy | null,
): AddressCheckResult => {
  return {
    checkedAt: "2026-12-08T10:00:00.000Z",
    address: ADDRESS,
    proxy: proxy,
    server: null,
    proxyHeaders: [],
    forwardedForCount: 2,
    steps: [
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Reach,
        outcome: AddressCheckOutcome.Ok,
        status: 200,
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Grpc,
        outcome: AddressCheckOutcome.Info,
        reason: AddressCheckReason.NotPassedOn,
        status: 404,
      }),
    ],
  };
};

describe("OTLP over gRPC through a proxy, on the quickstart", () => {
  test("opens OneUptime's port 4317 first, in .env beside compose.quickstart.yml", () => {
    for (const proxy of PROXIES) {
      const fix: string = getProxyFix(ProxyFixKind.Grpc, proxy, QUICKSTART);

      // Cloudflare passes gRPC on to the HTTPS the ingress serves itself: nothing to open.
      if (proxy === AddressCheckProxy.Cloudflare) {
        expect(fix).toBe(
          PROXY_FIXES[ProxyFixKind.Grpc].byProxy[AddressCheckProxy.Cloudflare],
        );
        continue;
      }

      expect({ proxy, fix }).toEqual({
        proxy,
        fix: expect.stringContaining(
          "ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in .env beside compose.quickstart.yml",
        ),
      });
      expect(fix).toContain(
        "then run docker compose -f compose.quickstart.yml up -d.",
      );
    }
  });

  test("then says each proxy's own lines, as every install reads them", () => {
    for (const proxy of [
      AddressCheckProxy.Nginx,
      AddressCheckProxy.Caddy,
      AddressCheckProxy.Traefik,
    ]) {
      const fix: string = getProxyFix(ProxyFixKind.Grpc, proxy, QUICKSTART);

      expect(fix).toBe(
        PROXY_FIXES_ON_QUICKSTART[ProxyFixKind.Grpc]!.byProxy[proxy],
      );
      expect(
        fix.endsWith(` ${PROXY_FIXES[ProxyFixKind.Grpc].byProxy[proxy]}`),
      ).toBe(true);
    }

    // A proxy with no line of its own: the words for any proxy, the port opened first.
    expect(
      getProxyFix(ProxyFixKind.Grpc, AddressCheckProxy.Envoy, QUICKSTART),
    ).toBe(PROXY_FIXES_ON_QUICKSTART[ProxyFixKind.Grpc]!.any);
  });

  test("the address check's finding on the quickstart names its step, and on Docker Compose as before", () => {
    const fixOf: (
      installKind: ServerInstallKind | null | undefined,
    ) => string | null = (
      installKind: ServerInstallKind | null | undefined,
    ): string | null => {
      const findings: Array<InstallationHealthFinding> =
        AddressCheckFindings.getFindings(
          grpcNotPassedOnThrough(AddressCheckProxy.Nginx),
          installKind,
        );

      expect(
        findings.map((finding: InstallationHealthFinding) => {
          return finding.id;
        }),
      ).toEqual([InstallationHealthFindingId.ProxyBlocksGrpc]);

      return findings[0]!.fix;
    };

    expect(fixOf(QUICKSTART)).toBe(
      PROXY_FIXES_ON_QUICKSTART[ProxyFixKind.Grpc]!.byProxy[
        AddressCheckProxy.Nginx
      ],
    );

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      null,
      undefined,
    ]) {
      expect(fixOf(installKind)).toBe(
        PROXY_FIXES[ProxyFixKind.Grpc].byProxy[AddressCheckProxy.Nginx],
      );
    }
  });
});

describe("ingress-nginx's limit on request bodies, on the quickstart", () => {
  test("reads the words that name its annotation among the usual proxies', never the chart's helm upgrade", () => {
    const fix: string = getProxyFix(
      ProxyFixKind.RequestSize,
      AddressCheckProxy.IngressNginx,
      QUICKSTART,
    );

    expect(fix).toBe(PROXY_FIXES[ProxyFixKind.RequestSize].any);
    expect(fix).toContain("nginx.ingress.kubernetes.io/proxy-body-size: 50m");
    expect(fix).not.toMatch(/helm/i);
    // Every other proxy's own line holds there as it is.
    expect(
      getProxyFix(
        ProxyFixKind.RequestSize,
        AddressCheckProxy.Nginx,
        QUICKSTART,
      ),
    ).toBe(
      PROXY_FIXES[ProxyFixKind.RequestSize].byProxy[AddressCheckProxy.Nginx],
    );
  });
});

describe("every proxy fix the quickstart reads", () => {
  test("names none of what the quickstart does not have, and nothing to fill in, as the fix for any proxy", () => {
    for (const kind of Object.values(ProxyFixKind)) {
      for (const proxy of PROXIES) {
        const fix: string = getProxyFix(kind, proxy, QUICKSTART);

        expect({
          kind,
          proxy,
          names: namesWhatTheQuickstartLacks(fix),
        }).toEqual({
          kind,
          proxy,
          names: null,
        });
        expect(getTemplatePlaceholders(fix)).toEqual(
          getTemplatePlaceholders(PROXY_FIXES[kind].any),
        );
      }
    }
  });

  test("its own words are sentences, name only settings compose.quickstart.yml reads, and name its file", () => {
    expect(QUICKSTART_WORDS.length).toBeGreaterThan(0);

    for (const words of QUICKSTART_WORDS) {
      expect(words.endsWith(".")).toBe(true);

      for (const setting of words.match(/\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g) ||
        []) {
        expect({ setting, read: isReadFromDotEnv(setting) }).toEqual({
          setting,
          read: true,
        });
      }
    }

    // The words it reads that are its own, not those of every install.
    for (const words of QUICKSTART_WORDS) {
      if (words === PROXY_FIXES[ProxyFixKind.RequestSize].any) {
        continue;
      }

      expect(words).toContain("compose.quickstart.yml");
    }
  });
});

describe("Docker Compose, Kubernetes and a server that cannot tell", () => {
  test("read what they read before", () => {
    for (const kind of Object.values(ProxyFixKind)) {
      for (const proxy of PROXIES) {
        const before: string =
          (proxy && PROXY_FIXES[kind].byProxy[proxy]) || PROXY_FIXES[kind].any;

        expect(getProxyFix(kind, proxy)).toBe(before);

        for (const installKind of [
          ServerInstallKind.DockerCompose,
          ServerInstallKind.Kubernetes,
          ServerInstallKind.Unknown,
          null,
        ]) {
          expect({
            kind,
            proxy,
            installKind,
            fix: getProxyFix(kind, proxy, installKind),
          }).toEqual({
            kind,
            proxy,
            installKind,
            fix: before,
          });
        }
      }
    }
  });
});
