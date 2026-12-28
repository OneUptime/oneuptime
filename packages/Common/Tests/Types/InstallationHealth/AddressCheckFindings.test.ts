import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
  AddressCheckStepResult,
} from "../../../Types/InstallationHealth/AddressCheck";
import AddressCheckFindings, {
  ADDRESS_CHECK_FINDING_WORDS,
  ADDRESS_CHECK_STEP_FINDINGS,
  describeAddressCheckBytes,
} from "../../../Types/InstallationHealth/AddressCheckFindings";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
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
 * WHAT THE ADDRESS CHECK FOUND, IN ONEUPTIME HEALTH'S WORDS (#12976).
 *
 * Each step that did not get through is a finding of OneUptime Health's
 * catalogue - its id, its title, its guide, "The proxy in front of
 * OneUptime" - in words for what the check saw, with the fix of the proxy
 * the answers named: Nginx's two Upgrade lines, its client_max_body_size
 * 50M. `npm run doctor`, diagnose.sh and Admin > Health > Network &
 * domains say these words as the server built them.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const ADDRESS: string = "https://oneuptime.example.com";

const resultOf: (
  steps: Array<AddressCheckStepResult>,
  proxy?: AddressCheckProxy | null,
) => AddressCheckResult = (
  steps: Array<AddressCheckStepResult>,
  proxy: AddressCheckProxy | null = null,
): AddressCheckResult => {
  return {
    checkedAt: "2026-12-06T10:00:00.000Z",
    address: ADDRESS,
    proxy: proxy,
    server: null,
    proxyHeaders: [],
    forwardedForCount: 2,
    steps: [
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Dns,
        outcome: AddressCheckOutcome.Ok,
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Reach,
        outcome: AddressCheckOutcome.Ok,
        status: 200,
      }),
      ...steps,
    ],
  };
};

const onlyFinding: (result: AddressCheckResult) => InstallationHealthFinding = (
  result: AddressCheckResult,
): InstallationHealthFinding => {
  const findings: Array<InstallationHealthFinding> =
    AddressCheckFindings.getFindings(result);

  expect(findings).toHaveLength(1);

  return findings[0]!;
};

const NGINX_WEBSOCKET_FIX: string =
  'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.';

const NGINX_BODY_FIX: string =
  "In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.";

describe("what the address check found, as findings", () => {
  test("Nginx that does not pass the Upgrade header on: WebSockets do not get through, and the two lines to add", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf(
        [
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.WebSocket,
            outcome: AddressCheckOutcome.Failed,
            reason: AddressCheckReason.UpgradeDropped,
            status: 400,
          }),
        ],
        AddressCheckProxy.Nginx,
      ),
    );

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.ProxyBlocksWebSocket,
      level: InstallationHealthLevel.Warn,
      title: "Proxy",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ProxyBlocksWebSocket
        ].words,
      fix: NGINX_WEBSOCKET_FIX,
      values: { address: ADDRESS, path: "/realtime/" },
      guidePath: ONEUPTIME_HEALTH_GUIDES.proxyInFront,
    });
    expect(finding.fix).toContain("proxy_set_header Upgrade $http_upgrade;");
    expect(finding.fix).toContain('proxy_set_header Connection "upgrade";');
  });

  test("a WebSocket request a proxy answered itself says the status it answered with", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf([
        AddressCheckUtil.stepOf({
          step: AddressCheckStep.WebSocket,
          outcome: AddressCheckOutcome.Failed,
          reason: AddressCheckReason.NotPassedOn,
          status: 502,
        }),
      ]),
    );

    expect(finding.words).toBe(
      ADDRESS_CHECK_FINDING_WORDS.webSocketAnsweredByProxy,
    );
    expect(finding.values).toMatchObject({ status: "502" });
    // No proxy named: the fix names the usual ones' settings.
    expect(finding.fix).toBe(PROXY_FIXES[ProxyFixKind.WebSocket].any);
  });

  test("Nginx that refuses 5 MB: the size it refused, its answer, and client_max_body_size 50M - to fix", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf(
        [
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.RequestSize,
            outcome: AddressCheckOutcome.Failed,
            reason: AddressCheckReason.TooLarge,
            status: 413,
            bytes: 5000000,
          }),
        ],
        AddressCheckProxy.Nginx,
      ),
    );

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.ProxyLimitsRequestSize,
      level: InstallationHealthLevel.Fix,
      fix: NGINX_BODY_FIX,
      values: { address: ADDRESS, size: "5 MB", answer: "HTTP 413" },
    });
  });

  test("one that takes 5 MB and refuses 50 MB: only the largest uploads fail, a warning", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      resultOf(
        [
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.RequestSize,
            outcome: AddressCheckOutcome.Failed,
            reason: AddressCheckReason.ClosedWhileSending,
            error: "EPIPE",
            bytes: 50000000,
          }),
        ],
        AddressCheckProxy.IngressNginx,
      ),
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Warn,
      values: { size: "50 MB", answer: "EPIPE" },
      fix: PROXY_FIXES[ProxyFixKind.RequestSize].byProxy[
        AddressCheckProxy.IngressNginx
      ],
    });
    expect(finding.fix).toContain(
      "nginx.ingress.kubernetes.io/proxy-body-size: 50m",
    );
  });

  test("a host name changed to another is to fix; to the ingress's own, the dashboard still opens", () => {
    const other: InstallationHealthFinding = onlyFinding(
      resultOf(
        [
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.Host,
            outcome: AddressCheckOutcome.Failed,
            value: "10.0.0.5",
          }),
        ],
        AddressCheckProxy.Apache,
      ),
    );

    expect(other).toMatchObject({
      id: InstallationHealthFindingId.ProxyRewritesHost,
      level: InstallationHealthLevel.Fix,
      values: { seen: "10.0.0.5" },
      fix: "In Apache, add ProxyPreserveHost On to the virtual host that passes requests on to OneUptime, then reload Apache.",
    });

    const ingress: InstallationHealthFinding = onlyFinding(
      resultOf([
        AddressCheckUtil.stepOf({
          step: AddressCheckStep.Host,
          outcome: AddressCheckOutcome.Failed,
          value: "localhost",
        }),
      ]),
    );

    expect(ingress).toMatchObject({
      level: InstallationHealthLevel.Warn,
      words: ADDRESS_CHECK_FINDING_WORDS.hostOfTheIngress,
    });
  });

  test("HTTPS taken for HTTP: X-Forwarded-Proto", () => {
    expect(
      onlyFinding(
        resultOf([
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.ForwardedProto,
            outcome: AddressCheckOutcome.Failed,
          }),
        ]),
      ),
    ).toMatchObject({
      id: InstallationHealthFindingId.ProxyDropsForwardedProto,
      level: InstallationHealthLevel.Warn,
    });
  });

  test("OTLP over gRPC that does not get through is said, never as something to fix", () => {
    const noHttp2: InstallationHealthFinding = onlyFinding(
      resultOf([
        AddressCheckUtil.stepOf({
          step: AddressCheckStep.Grpc,
          outcome: AddressCheckOutcome.Info,
          reason: AddressCheckReason.NoHttp2,
          value: "http/1.1",
        }),
      ]),
    );

    expect(noHttp2).toMatchObject({
      id: InstallationHealthFindingId.ProxyBlocksGrpc,
      level: InstallationHealthLevel.Info,
      words: ADDRESS_CHECK_FINDING_WORDS.grpcWithoutHttp2,
    });
    expect(InstallationHealthUtil.needsAttention(noHttp2)).toBe(false);

    expect(
      onlyFinding(
        resultOf([
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.Grpc,
            outcome: AddressCheckOutcome.Info,
            reason: AddressCheckReason.NotPassedOn,
            status: 404,
          }),
        ]),
      ),
    ).toMatchObject({
      level: InstallationHealthLevel.Info,
      words:
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProxyBlocksGrpc]
          .words,
      values: { status: "404" },
    });
  });

  test("steps that passed, were not checked, or have no finding of their own say nothing", () => {
    expect(
      AddressCheckFindings.getFindings(
        resultOf([
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.WebSocket,
            outcome: AddressCheckOutcome.Ok,
            status: 101,
          }),
          AddressCheckUtil.notChecked(
            AddressCheckStep.RequestSize,
            AddressCheckReason.TimedOut,
          ),
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.Hsts,
            outcome: AddressCheckOutcome.Info,
          }),
          AddressCheckUtil.stepOf({
            step: AddressCheckStep.Reach,
            outcome: AddressCheckOutcome.Failed,
            reason: AddressCheckReason.NotPassedOn,
            status: 404,
          }),
        ]),
      ),
    ).toEqual([]);
    expect(AddressCheckFindings.getFindings(null)).toEqual([]);
  });

  test("a step's finding by its step, for the page that shows each", () => {
    const result: AddressCheckResult = resultOf([
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.WebSocket,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.UpgradeDropped,
        status: 400,
      }),
    ]);

    expect(
      AddressCheckFindings.getFindingOf(result, AddressCheckStep.WebSocket)?.id,
    ).toBe(InstallationHealthFindingId.ProxyBlocksWebSocket);
    expect(
      AddressCheckFindings.getFindingOf(result, AddressCheckStep.Grpc),
    ).toBeNull();
    expect(
      AddressCheckFindings.getFindingOf(null, AddressCheckStep.WebSocket),
    ).toBeNull();
  });

  test("the guide is the proxy's section of the OneUptime Health page, on both installs", () => {
    for (const id of Object.values(ADDRESS_CHECK_STEP_FINDINGS)) {
      expect(INSTALLATION_HEALTH_WORDS[id!].guide).toBe(
        ONEUPTIME_HEALTH_GUIDES.proxyInFront,
      );

      for (const install of [
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
      ]) {
        expect(InstallationHealthUtil.getGuide(id!, install)).toBe(
          ONEUPTIME_HEALTH_GUIDES.proxyInFront,
        );
      }
    }
  });

  test("sizes as the findings say them", () => {
    expect(describeAddressCheckBytes(5000000)).toBe("5 MB");
    expect(describeAddressCheckBytes(52428800)).toBe("52.4 MB");
    expect(describeAddressCheckBytes(null)).toBe("0 MB");
  });
});

describe("the fix for the proxy in front", () => {
  test("names the proxy's own setting, or the usual proxies' when the answers named none", () => {
    expect(getProxyFix(ProxyFixKind.RequestSize, AddressCheckProxy.Nginx)).toBe(
      NGINX_BODY_FIX,
    );
    expect(getProxyFix(ProxyFixKind.WebSocket, AddressCheckProxy.Nginx)).toBe(
      NGINX_WEBSOCKET_FIX,
    );
    // Envoy has no line of its own.
    expect(getProxyFix(ProxyFixKind.WebSocket, AddressCheckProxy.Envoy)).toBe(
      PROXY_FIXES[ProxyFixKind.WebSocket].any,
    );
    expect(getProxyFix(ProxyFixKind.Grpc, null)).toBe(
      PROXY_FIXES[ProxyFixKind.Grpc].any,
    );
  });

  test("the usual proxies' fix names Nginx's lines, and each is a sentence", () => {
    expect(PROXY_FIXES[ProxyFixKind.WebSocket].any).toContain(
      "proxy_set_header Upgrade $http_upgrade;",
    );
    expect(PROXY_FIXES[ProxyFixKind.RequestSize].any).toContain(
      "client_max_body_size 50M;",
    );

    for (const words of Object.values(PROXY_FIXES) as Array<ProxyFixWords>) {
      for (const fix of [words.any, ...Object.values(words.byProxy)]) {
        expect({ fix, isSentence: fix!.endsWith(".") }).toEqual({
          fix,
          isSentence: true,
        });
        // Said as it is: no placeholder to fill.
        expect(getTemplatePlaceholders(fix!)).toEqual([]);
      }
    }
  });

  test.each(
    fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      }),
  )(
    "%s has each title, sentence and fix, with its placeholders",
    (locale: string) => {
      const words: Record<string, unknown> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
      ) as Record<string, unknown>;
      const keys: Array<string> = [
        ...[
          ...Object.values(ADDRESS_CHECK_STEP_FINDINGS),
          InstallationHealthFindingId.LiveUpdatesLongPollingOnly,
        ].flatMap(
          (id: InstallationHealthFindingId | undefined): Array<string> => {
            const catalogue: { title: string; words: string; fix: string } =
              INSTALLATION_HEALTH_WORDS[id!];

            return [catalogue.title, catalogue.words, catalogue.fix];
          },
        ),
        ...Object.values(ADDRESS_CHECK_FINDING_WORDS),
        // The standalone quickstart's own words too (#13059).
        ...[
          ...(Object.values(PROXY_FIXES) as Array<ProxyFixWords>),
          ...(Object.values(PROXY_FIXES_ON_QUICKSTART) as Array<ProxyFixWords>),
        ].flatMap((fix: ProxyFixWords): Array<string> => {
          return [fix.any, ...(Object.values(fix.byProxy) as Array<string>)];
        }),
      ];

      for (const key of keys) {
        expect({ locale, key, has: typeof words[key] }).toEqual({
          locale,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
          getTemplatePlaceholders(key).sort(),
        );
      }
    },
  );
});
