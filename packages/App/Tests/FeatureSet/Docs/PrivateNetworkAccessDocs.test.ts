import { SUPPORTED_DOCS_LANGUAGE_CODES } from "Common/Types/Docs/DocsLanguage";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import LlmType from "Common/Types/LLM/LlmType";
import API from "Common/Utils/API";
import LLMService from "Common/Server/Utils/LLM/LLMService";
import { OUTBOUND_PROXY_ENVIRONMENT_VARIABLES } from "Common/Server/Utils/DataSource/EgressGuard";
import { startEachTestOnSelfHostedEgressPolicy } from "Common/Tests/Server/Utils/EgressPolicyEnvironment";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import dns from "dns";
import fs from "fs";
import path from "path";

/*
 * The private network access guide's "Other outbound connections" section,
 * against LLMService, in every language the guide is written in.
 *
 * The section lists LLM providers among the connections
 * DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES refuses the private tier for, and that
 * switch is always on with BILLING_ENABLED=true. LLMService exempts a Global
 * LLM Provider no project owns, whose Base URL an administrator set
 * (LLMServiceGlobalProviderEgress.test.ts pins that for every wire format), so
 * the Helm chart's bundled vLLM keeps working with either switch on. The guide
 * says so right after the switch. These hold that paragraph to the switch it
 * qualifies, to the places it says a Global LLM Provider is configured, and to
 * what LLMService lets through and refuses.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "../../../..");
const REPOSITORY_ROOT: string = path.resolve(PACKAGES_ROOT, "..");
const CONTENT_DIR: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/Docs/Content",
);
const CHART_HELPERS: string = path.join(
  REPOSITORY_ROOT,
  "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
);

const PRIVATE_NETWORK_ACCESS_PAGE: string =
  "self-hosted/private-network-access.md";

// Where GLOBAL_LLM_PROVIDER_* become a provider at startup.
const GLOBAL_LLM_PROVIDER_SEED: string =
  "App/FeatureSet/Workers/StartupMigrations/SeedGlobalLlmProviderFromEnv.ts";

// Where the Admin Dashboard lists Global LLM Providers, and its labels.
const ADMIN_LLM_PROVIDERS_PAGE: string =
  "App/FeatureSet/AdminDashboard/src/Pages/Settings/LlmProviders/Index.tsx";
const ADMIN_DASHBOARD_LOCALES_DIR: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/AdminDashboard/src/Locales",
);

// How each language's guide names the ranges that stay refused.
const STILL_REFUSED: Record<string, string> = {
  en: "loopback and link-local",
  de: "Loopback und Link-Local",
  fr: "loopback et link-local",
  es: "loopback y link-local",
  it: "loopback e link-local",
  pt: "loopback e link-local",
  nl: "loopback en link-local",
  da: "loopback og link-local",
  no: "loopback og link-local",
  sv: "loopback och link-local",
  ru: "loopback и link-local",
  ja: "ループバックとリンクローカル",
  ko: "루프백과 링크 로컬",
  "zh-CN": "环回和链路本地",
  "zh-TW": "回送和連結本機",
  hi: "लूपबैक और लिंक-लोकल",
  fa: "بازگشتی و محلی-پیوند",
};

// The switch, as the guide sets it in config.env and in the Helm values.
const SWITCH_IN_CONFIG_ENV: string =
  '```bash title="config.env"\nDATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true\n```';
const SWITCH_IN_HELM_VALUES: string =
  "outboundConnections:\n  blockPrivateNetwork: true\n";

// The two settings that refuse private addresses, as the guard reads them.
const PRIVATE_ADDRESS_SWITCHES: Array<string> = [
  "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
  "BILLING_ENABLED",
];

// The chart's bundled vLLM, and a ClusterIP its Service name resolves to.
const BUNDLED_VLLM_BASE_URL: string =
  "http://oneuptime-vllm.oneuptime.svc.cluster.local:8000/v1";
const VLLM_CLUSTER_IP: string = "10.96.14.21";

// Loopback and link-local, the cloud metadata endpoint among them.
const LOOPBACK_AND_LINK_LOCAL_BASE_URLS: Array<string> = [
  "http://127.0.0.1:8000/v1",
  "http://[::1]:8000/v1",
  "http://169.254.169.254/v1",
  "http://[fe80::1]:8000/v1",
];

// The tails of LLMService's refusals.
const ADDRESS_REFUSAL: string =
  "points to an address OneUptime is not allowed to connect to";
const UNREACHABLE_REFUSAL: string = "could not be reached";

const LANGUAGES_WITH_PAGE: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return fs.existsSync(
      path.join(CONTENT_DIR, language, PRIVATE_NETWORK_ACCESS_PAGE),
    );
  },
);

function readPage(language: string): string {
  return fs.readFileSync(
    path.join(CONTENT_DIR, language, PRIVATE_NETWORK_ACCESS_PAGE),
    "utf8",
  );
}

function readSource(relativePath: string): string {
  return fs.readFileSync(path.join(PACKAGES_ROOT, relativePath), "utf8");
}

// What the Admin Dashboard draws for a label, by its key, in that language.
function adminDashboardLabel(language: string, key: string): string {
  let label: unknown = JSON.parse(
    fs.readFileSync(
      path.join(ADMIN_DASHBOARD_LOCALES_DIR, `${language}.json`),
      "utf8",
    ),
  );

  for (const part of key.split(".")) {
    label = (label as JSONObject | undefined)?.[part];
  }

  return typeof label === "string" ? label : "";
}

function completeWith(
  baseUrl: string,
  isGlobalProvider: boolean,
): Promise<unknown> {
  return LLMService.getCompletion({
    llmProviderConfig: {
      llmType: LlmType.OpenAICompatible,
      baseUrl: baseUrl,
      modelName: "Qwen/Qwen2.5-1.5B-Instruct",
      isGlobalProvider: isGlobalProvider,
    },
    messages: [{ role: "user", content: "hi" }],
  });
}

function resolveToClusterIp(): void {
  jest
    .spyOn(dns.promises, "lookup")
    .mockResolvedValue([{ address: VLLM_CLUSTER_IP, family: 4 }] as never);
}

function mockOpenAICompatibleReply(): ReturnType<typeof jest.spyOn> {
  return jest.spyOn(API, "post").mockResolvedValue({
    jsonData: {
      choices: [{ message: { content: "OK" }, finish_reason: "stop" }],
    },
  } as unknown as HTTPResponse<JSONObject>) as ReturnType<typeof jest.spyOn>;
}

function refuseEveryRequest(): ReturnType<typeof jest.spyOn> {
  return jest.spyOn(API, "post").mockImplementation(() => {
    throw new Error("No request may leave for a refused Base URL.");
  }) as ReturnType<typeof jest.spyOn>;
}

describe("the guide says, right after the switch, that a Global LLM Provider is exempt", () => {
  test("every language the guide is written in says how it names loopback and link-local", () => {
    expect(LANGUAGES_WITH_PAGE).toEqual(Object.keys(STILL_REFUSED));
  });

  test.each(LANGUAGES_WITH_PAGE)("%s", (language: string) => {
    const markdown: string = readPage(language);
    const paragraphs: Array<string> = markdown
      .split("\n")
      .filter((line: string): boolean => {
        return line.includes("`GLOBAL_LLM_PROVIDER_*`");
      });
    const globalProvidersPage: string = [
      adminDashboardLabel(language, "breadcrumbs.settings"),
      adminDashboardLabel(language, "breadcrumbs.globalLlmProviders"),
    ]
      .map((label: string): string => {
        return `**${label}**`;
      })
      .join(" > ");

    expect(paragraphs).toHaveLength(1);

    const paragraph: string = paragraphs[0]!;

    for (const fact of [
      "`vllm.globalProvider`",
      adminDashboardLabel(language, "breadcrumbs.adminDashboard"),
      globalProvidersPage,
      STILL_REFUSED[language]!,
    ]) {
      expect({ fact, inParagraph: paragraph.includes(fact) }).toEqual({
        fact,
        inParagraph: true,
      });
    }

    /*
     * Right after the switch: its config.env line and its Helm values, in
     * the tabs that set it, and then this paragraph.
     */
    const at: number = markdown.indexOf(paragraph);
    const tabsEnd: number = markdown.indexOf(
      "\n:::\n",
      markdown.indexOf(SWITCH_IN_HELM_VALUES),
    );

    expect(markdown.indexOf(SWITCH_IN_CONFIG_ENV)).toBeGreaterThan(-1);
    expect(markdown.indexOf(SWITCH_IN_CONFIG_ENV)).toBeLessThan(
      markdown.indexOf(SWITCH_IN_HELM_VALUES),
    );
    expect(tabsEnd).toBeGreaterThan(-1);
    expect(markdown.slice(tabsEnd, at).trim()).toBe(":::");
  });
});

describe("what the paragraph says is what LLMService does", () => {
  startEachTestOnSelfHostedEgressPolicy();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each(PRIVATE_ADDRESS_SWITCHES)(
    "with %s=true, a project's own provider cannot reach the bundled vLLM",
    async (variable: string) => {
      process.env[variable] = "true";
      resolveToClusterIp();
      const post: ReturnType<typeof jest.spyOn> = refuseEveryRequest();

      await expect(completeWith(BUNDLED_VLLM_BASE_URL, false)).rejects.toThrow(
        UNREACHABLE_REFUSAL,
      );

      expect(post).not.toHaveBeenCalled();
    },
  );

  test.each(PRIVATE_ADDRESS_SWITCHES)(
    "with %s=true, a Global LLM Provider still reaches it",
    async (variable: string) => {
      process.env[variable] = "true";
      resolveToClusterIp();
      const post: ReturnType<typeof jest.spyOn> = mockOpenAICompatibleReply();

      await completeWith(BUNDLED_VLLM_BASE_URL, true);

      expect(post).toHaveBeenCalledTimes(1);

      const request: { url: { toString: () => string } } = post.mock
        .calls[0]![0] as { url: { toString: () => string } };

      expect(request.url.toString()).toBe(
        `${BUNDLED_VLLM_BASE_URL}/chat/completions`,
      );
    },
  );

  test.each(LOOPBACK_AND_LINK_LOCAL_BASE_URLS)(
    "with the switch on, a Global LLM Provider is refused %s all the same",
    async (baseUrl: string) => {
      process.env["DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES"] = "true";
      const post: ReturnType<typeof jest.spyOn> = refuseEveryRequest();

      await expect(completeWith(baseUrl, true)).rejects.toThrow(
        ADDRESS_REFUSAL,
      );

      expect(post).not.toHaveBeenCalled();
    },
  );
});

describe("the places the paragraph names configure a Global LLM Provider no project owns", () => {
  test("the Helm chart's vllm.globalProvider registers the bundled vLLM through GLOBAL_LLM_PROVIDER_*", () => {
    expect(fs.readFileSync(CHART_HELPERS, "utf8")).toMatch(
      /\{\{- if and \$\.Values\.vllm\.enabled \$\.Values\.vllm\.globalProvider\.enabled \}\}\n- name: GLOBAL_LLM_PROVIDER_NAME\n/,
    );
  });

  test("GLOBAL_LLM_PROVIDER_* seed a global provider without a project", () => {
    const seed: string = readSource(GLOBAL_LLM_PROVIDER_SEED);

    expect(seed).toContain('process.env["GLOBAL_LLM_PROVIDER_TYPE"]');
    expect(seed).toContain("provider.isGlobalLlm = true;");
    expect(seed).not.toMatch(/projectId\s*[:=]/);
  });

  test("the Admin Dashboard adds one under Settings > Global LLM Providers, without a project", () => {
    const page: string = readSource(ADMIN_LLM_PROVIDERS_PAGE);
    const breadcrumbs: Array<number> = [
      'title: t("breadcrumbs.adminDashboard")',
      'title: t("breadcrumbs.settings")',
      'title: t("breadcrumbs.globalLlmProviders")',
    ].map((breadcrumb: string): number => {
      return page.indexOf(breadcrumb);
    });

    expect(breadcrumbs[0]).toBeGreaterThan(-1);
    expect(breadcrumbs[1]).toBeGreaterThan(breadcrumbs[0]!);
    expect(breadcrumbs[2]).toBeGreaterThan(breadcrumbs[1]!);
    expect(page).toContain("item.isGlobalLlm = true;");
    expect(page).not.toMatch(/item\.projectId\s*=/);
  });
});

/*
 * The section's last paragraph says which of these connections go through
 * an outbound proxy and which connect directly (#8873). It names the proxy
 * variables the egress guard's pinned agents read a proxy's name from, so a
 * proxy named by host name is reached at its own address
 * (EgressGuardedRequestsBehindProxy holds each connection to what it says).
 */
describe("the guide says which outbound connections go through a proxy", () => {
  const PROXY_PARAGRAPH: string =
    "Behind an outbound proxy, the connections made over HTTP go through it";

  function proxyParagraphLine(): number {
    return readPage("en")
      .split("\n")
      .findIndex((line: string): boolean => {
        return line.startsWith(PROXY_PARAGRAPH);
      });
  }

  test("at the end of Other outbound connections, in English", () => {
    const markdown: string = readPage("en");
    const start: number = markdown.indexOf("## Other outbound connections");
    // To the next section: Behind an outbound proxy, which says where it is set (#12973).
    const section: string = markdown.slice(
      start,
      markdown.indexOf("\n## ", start),
    );
    const paragraphs: Array<string> = section.trim().split("\n\n");

    expect(paragraphs[paragraphs.length - 1]!.startsWith(PROXY_PARAGRAPH)).toBe(
      true,
    );
  });

  /*
   * #10442: a proxy's password is percent-encoded in its URL when it holds a
   * character a URL reserves, and every request signs in with it decoded
   * (OutboundProxyAgents), so the page says how to write one.
   */
  test("says how to write a proxy password that holds a character a URL reserves", () => {
    const paragraph: string = readPage("en").split("\n")[proxyParagraphLine()]!;

    expect(paragraph).toContain(
      "A user name or password with a character a URL reserves, such as `@`, `:` or `%`, is written percent-encoded, as in `http://user:p%40ss@proxy.internal:3128` for the password `p@ss`, and OneUptime signs in with it decoded.",
    );
    expect(encodeURIComponent("p@ss")).toBe("p%40ss");
  });

  test("by the variables the egress guard reads a proxy's name from", () => {
    const paragraph: string = readPage("en").split("\n")[proxyParagraphLine()]!;
    // Each one, in the order it is first named: Twilio's names HTTP_PROXY again.
    const named: Array<string> = Array.from(
      new Set<string>(
        Array.from(paragraph.matchAll(/`([A-Z]+_PROXY)`/g)).map(
          (match: RegExpMatchArray): string => {
            return match[1]!;
          },
        ),
      ),
    );

    expect(named).toEqual([
      "HTTPS_PROXY",
      "HTTP_PROXY",
      "ALL_PROXY",
      "NO_PROXY",
    ]);

    // Each proxy, in either case, as axios reads it; NO_PROXY names no proxy.
    expect([...OUTBOUND_PROXY_ENVIRONMENT_VARIABLES].sort()).toEqual(
      ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"]
        .flatMap((variable: string): Array<string> => {
          return [variable, variable.toLowerCase()];
        })
        .sort(),
    );
  });

  test.each(LANGUAGES_WITH_PAGE)(
    "%s says it on the English paragraph's line, naming the same variables",
    (language: string) => {
      const line: string =
        readPage(language).split("\n")[proxyParagraphLine()] || "";

      for (const code of [
        "`HTTPS_PROXY`",
        "`HTTP_PROXY`",
        "`ALL_PROXY`",
        "`169.254.169.254`",
        "`NO_PROXY`",
      ]) {
        expect({ language, code, said: line.includes(code) }).toEqual({
          language,
          code,
          said: true,
        });
      }
    },
  );

  /*
   * #8932: external calendars, MCP servers, backups and OIDC single sign-on
   * send with Node's own HTTP client, and now go through the proxy too
   * (createPinnedAgents, createGuardedAgentsForNodeHttp). Only
   * database and SMTP connections and Git servers connect directly
   * (EgressGuardedRequestsBehindProxy, NodeHttp suites).
   */
  test("names Node's own HTTP clients among those that use the proxy, and Git alone among the HTTP ones that never do", () => {
    const paragraph: string = readPage("en").split("\n")[proxyParagraphLine()]!;

    expect(paragraph).toContain(
      "OIDC single sign-on, external calendars, MCP servers, backups, custom domain verification",
    );
    expect(
      paragraph.endsWith(
        "Database and SMTP connections and Git servers always connect directly, without a proxy.",
      ),
    ).toBe(true);
  });

  /*
   * #10720 and #10721: the server's requests sent with fetch, Twilio's, and
   * Expo's and web push's go through the proxy too (OutboundFetch,
   * TwilioHttpClient, PushNotificationService); Twilio keeps HTTP_PROXY as a
   * fallback; the AWS metadata services are always asked directly
   * (AwsChainHttpRequest.direct); and NO_PROXY is read as axios reads it,
   * CIDR ranges included (OutboundProxy).
   */
  test("names the server's own requests that take the proxy, Twilio's fallback, and the AWS metadata asked directly", () => {
    const paragraph: string = readPage("en").split("\n")[proxyParagraphLine()]!;

    for (const fact of [
      "The server's own requests to the services it works with take the proxy too: email through Amazon SES, Mailgun, Postmark, Resend, SendGrid and Microsoft Graph, SMS and calls through Twilio, push notifications to the mobile app and to browsers, Continue with Google and Sign in with Microsoft,",
      "When the proxy refuses a request, the error says so, with what the proxy answered (`407` when it did not take the user name and password), and never names the proxy.",
      "list your internal hosts there, by name, by a suffix such as `.corp.example` or by an address range such as `10.0.0.0/8`.",
      "Twilio's own client read `HTTP_PROXY` alone: when that is the only proxy set, SMS and calls still go through it, and the server logs once that its other HTTPS requests go directly.",
      "The EC2 instance metadata service and the ECS and EKS Pod Identity agents, which give the server its own AWS credentials, answer this machine alone, so they are always asked directly.",
    ]) {
      expect({ fact, said: paragraph.includes(fact) }).toEqual({
        fact,
        said: true,
      });
    }
  });

  /*
   * #10763: the Microsoft Teams bot's own requests - the keys it checks each
   * message from Teams with, its tokens from Microsoft Entra ID and its
   * replies - take the proxy too (BotFrameworkRouting).
   */
  test("names the Microsoft Teams bot's three requests among those that take the proxy", () => {
    const paragraph: string = readPage("en").split("\n")[proxyParagraphLine()]!;

    expect(paragraph).toContain(
      "and AWS STS for the server's own AWS role. The Microsoft Teams bot goes through the proxy too: when it fetches the keys it checks each message from Teams with, when it gets its tokens from Microsoft, and when it replies. When the proxy refuses a request,",
    );
  });

  /*
   * The Microsoft Teams integration page's "Outbound access" paragraph
   * lists the hosts the bot reaches, and says that behind a proxy it
   * reaches them through it, pointing here.
   */
  test.each(LANGUAGES_WITH_PAGE)(
    "%s: the Teams integration page's outbound access says the bot reaches its hosts through the proxy, pointing here",
    (language: string) => {
      const teamsPage: Array<string> = fs
        .readFileSync(
          path.join(
            CONTENT_DIR,
            language,
            "self-hosted/microsoft-teams-integration.md",
          ),
          "utf8",
        )
        .split("\n")
        .filter((line: string): boolean => {
          return line.includes("`https://smba.trafficmanager.net/teams/`");
        });

      expect(teamsPage).toHaveLength(1);
      expect({
        language,
        noProxy: teamsPage[0]!.includes("`NO_PROXY`"),
        link: teamsPage[0]!.includes(
          "](/docs/self-hosted/private-network-access)",
        ),
      }).toEqual({ language, noProxy: true, link: true });
    },
  );

  test("in English, in those words", () => {
    const teamsPage: string = fs.readFileSync(
      path.join(
        CONTENT_DIR,
        "en",
        "self-hosted/microsoft-teams-integration.md",
      ),
      "utf8",
    );

    expect(teamsPage).toContain(
      "Behind an outbound proxy, the bot reaches all of these through it, apart from the hosts in `NO_PROXY`, as the rest of the server does: see [Private Network Access](/docs/self-hosted/private-network-access).",
    );
  });

  test.each(LANGUAGES_WITH_PAGE)(
    "%s names the Microsoft Teams bot beside its meetings, on the English paragraph's line",
    (language: string) => {
      const line: string =
        readPage(language).split("\n")[proxyParagraphLine()] || "";

      expect({
        language,
        microsoftTeams: line.split("Microsoft Teams").length - 1,
      }).toEqual({ language, microsoftTeams: 2 });
    },
  );

  test.each(LANGUAGES_WITH_PAGE)(
    "%s names Twilio, Microsoft Graph and EKS Pod Identity, and a 407, on the English paragraph's line",
    (language: string) => {
      const line: string =
        readPage(language).split("\n")[proxyParagraphLine()] || "";

      for (const words of [
        "Twilio",
        "Microsoft Graph",
        "EKS Pod Identity",
        "`407`",
        "`10.0.0.0/8`",
      ]) {
        expect({ language, words, said: line.includes(words) }).toEqual({
          language,
          words,
          said: true,
        });
      }
    },
  );

  test.each(LANGUAGES_WITH_PAGE)(
    "%s names OIDC and MCP servers once, in the proxy's list, as English does",
    (language: string) => {
      const line: string =
        readPage(language).split("\n")[proxyParagraphLine()] || "";

      expect({
        language,
        oidc: line.split("OIDC").length - 1,
        mcp: line.split("MCP").length - 1,
        git: line.split("Git").length - 1,
      }).toEqual({ language, oidc: 1, mcp: 1, git: 1 });
    },
  );
});
