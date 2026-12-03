import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { markupAsSpaces } from "Common/Tests/Helpers/HtmlText";
import {
  AIDocsLanguageIndex,
  extractDocsCodeIdentifiers,
  tokenizeForDocs,
} from "../../../FeatureSet/Docs/Utils/AIDocsReader";
import DocsSearch, {
  DocsSearchAnswer,
} from "../../../FeatureSet/Docs/Utils/DocsSearch";
import { makeDocsIndex } from "./DocsSearchHelpers";
import { PAGE_FIXTURES, renderPage } from "../APIReference/ReferenceFixtures";

const DOCS_HEAD_PATH: string = path.join(
  __dirname,
  "../../../FeatureSet/Docs/Views/Partials/Head.ejs",
);
// The page script every docs page links (#12600).
const DOCS_SCRIPTS_PATH: string = path.join(
  __dirname,
  "../../../FeatureSet/Docs/Static/js/docs.js",
);

/*
 * The link a rendered page marks with `marker` (an attribute of its own,
 * such as data-reference-docs): where it goes, and the words it shows, its
 * icon left out. Read whatever order the link's attributes are written in
 * (#12096).
 */
function linkMarkedWith(
  html: string,
  marker: string,
): { href: string; text: string } | null {
  const link: RegExpMatchArray | null = html.match(
    new RegExp(`<a\\b[^>]*\\s${marker}(?=[\\s>])[^>]*>([\\s\\S]*?)</a>`),
  );

  if (!link) {
    return null;
  }

  const openingTag: string = link[0].slice(0, link[0].indexOf(">") + 1);

  return {
    href: openingTag.match(/\shref="([^"]*)"/)?.[1] ?? "",
    text: markupAsSpaces(link[1] ?? "")
      .replace(/\s+/g, " ")
      .trim(),
  };
}

interface StubClassList {
  toggle: (name: string, force: boolean) => void;
  contains: (name: string) => boolean;
}

function runDocsThemeBootstrap(options: {
  storage?: Record<string, string> | null;
  systemPrefersDark: boolean;
}): {
  isDark: boolean;
  attributes: Record<string, string>;
  storageHandlers: Array<(event: { key: string | null }) => void>;
  themeKey: string;
} {
  const headHtml: string = fs.readFileSync(DOCS_HEAD_PATH, "utf8");
  const scriptMatch: RegExpMatchArray | null = headHtml.match(
    /<script>([\s\S]*?)<\/script>/,
  );
  if (!scriptMatch) {
    throw new Error("Docs Head.ejs theme bootstrap script not found");
  }

  const classes: Set<string> = new Set<string>();
  const attributes: Record<string, string> = {};
  const storageHandlers: Array<(event: { key: string | null }) => void> = [];
  const backing: Record<string, string> = { ...(options.storage || {}) };

  const fakeDocument: {
    documentElement: {
      classList: StubClassList & { add: (name: string) => void };
      style: { colorScheme: string };
      setAttribute: (name: string, value: string) => void;
    };
  } = {
    documentElement: {
      classList: {
        add: (name: string): void => {
          classes.add(name);
        },
        toggle: (name: string, force: boolean): void => {
          if (force) {
            classes.add(name);
          } else {
            classes.delete(name);
          }
        },
        contains: (name: string): boolean => {
          return classes.has(name);
        },
      },
      style: { colorScheme: "" },
      setAttribute: (name: string, value: string): void => {
        attributes[name] = value;
      },
    },
  };

  const fakeWindow: {
    localStorage: unknown;
    matchMedia: () => {
      matches: boolean;
      addEventListener: () => void;
    };
    addEventListener: (
      type: string,
      handler: (event: { key: string | null }) => void,
    ) => void;
    dispatchEvent: () => void;
    __docsTheme?: { key: string };
  } = {
    localStorage:
      options.storage === null
        ? new Proxy(
            {},
            {
              get: (): never => {
                throw new Error("storage blocked");
              },
            },
          )
        : {
            getItem: (key: string): string | null => {
              return key in backing ? backing[key]! : null;
            },
            setItem: (key: string, value: string): void => {
              backing[key] = value;
            },
            removeItem: (key: string): void => {
              delete backing[key];
            },
          },
    matchMedia: () => {
      return {
        matches: options.systemPrefersDark,
        addEventListener: (): void => {},
      };
    },
    addEventListener: (
      type: string,
      handler: (event: { key: string | null }) => void,
    ): void => {
      if (type === "storage") {
        storageHandlers.push(handler);
      }
    },
    dispatchEvent: (): void => {},
  };

  // eslint-disable-next-line no-new-func
  new Function("window", "document", scriptMatch[1]!)(fakeWindow, fakeDocument);

  return {
    isDark: classes.has("dark"),
    attributes,
    storageHandlers,
    themeKey: fakeWindow.__docsTheme?.key || "",
  };
}

describe("Docs & API Reference theme sync and Docs navigation (#11893)", () => {
  test("Docs theme bootstrap shares oneuptime-dashboard-theme and falls back to legacy oneuptime-docs-theme", () => {
    const synced: ReturnType<typeof runDocsThemeBootstrap> =
      runDocsThemeBootstrap({
        storage: {
          "oneuptime-dashboard-theme": "dark",
          "oneuptime-docs-theme": "light",
        },
        systemPrefersDark: false,
      });
    expect(synced.themeKey).toBe("oneuptime-dashboard-theme");
    expect(synced.isDark).toBe(true);
    expect(synced.attributes["data-theme"]).toBe("dark");
    expect(synced.storageHandlers.length).toBeGreaterThan(0);

    const legacy: ReturnType<typeof runDocsThemeBootstrap> =
      runDocsThemeBootstrap({
        storage: {
          "oneuptime-docs-theme": "dark",
        },
        systemPrefersDark: false,
      });
    expect(legacy.isDark).toBe(true);

    const systemMode: ReturnType<typeof runDocsThemeBootstrap> =
      runDocsThemeBootstrap({
        storage: {
          "oneuptime-dashboard-theme": "system",
        },
        systemPrefersDark: true,
      });
    expect(systemMode.isDark).toBe(true);
    expect(systemMode.attributes["data-theme-preference"]).toBe("system");

    const scriptsSource: string = fs.readFileSync(DOCS_SCRIPTS_PATH, "utf8");
    expect(scriptsSource).toContain("oneuptime-dashboard-theme");
    expect(scriptsSource).toContain("removeItem(legacyKey)");
  });

  test("API Reference top bar and mobile drawer link back to localized Docs", async () => {
    const enHtml: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      lang: "en",
    });
    expect(linkMarkedWith(enHtml, "data-reference-docs")).toEqual({
      href: "/docs",
      text: "Docs",
    });
    expect(linkMarkedWith(enHtml, "data-reference-docs-mobile")).toEqual({
      href: "/docs",
      text: "Docs",
    });

    const deHtml: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      lang: "de",
    });
    expect(linkMarkedWith(deHtml, "data-reference-docs")).toEqual({
      href: "/docs/de",
      text: "Dokumentation",
    });
    expect(linkMarkedWith(deHtml, "data-reference-docs-mobile")).toEqual({
      href: "/docs/de",
      text: "Dokumentation",
    });
  });
});

describe("Docs search code-identifier indexing (#11893)", () => {
  test("extractDocsCodeIdentifiers preserves env vars and dotted config paths while skipping web URLs", () => {
    const sample: string = [
      "Set `OTEL_EXPORTER_OTLP_ENDPOINT` and `clickhouse.enabled=true`.",
      "See https://oneuptime.com/docs/example.png for details.",
      "```yaml",
      "resourceSpecs.enabled: true",
      "k8s.pod.name: checkout-7d9f",
      "```",
    ].join("\n");

    const ids: Array<string> = extractDocsCodeIdentifiers(sample);
    expect(ids).toEqual(
      expect.arrayContaining([
        "otel_exporter_otlp_endpoint",
        "clickhouse.enabled",
        "resourcespecs.enabled",
        "k8s.pod.name",
      ]),
    );
    expect(ids).not.toContain("oneuptime.com");
    expect(ids).not.toContain("example.png");

    expect(tokenizeForDocs("OTEL_EXPORTER_OTLP_ENDPOINT")).toEqual(
      expect.arrayContaining([
        "otel",
        "export",
        "otlp",
        "endpoint",
        "otel_exporter_otlp_endpoint",
      ]),
    );
  });

  test("DocsSearch ranks the page defining an exact env var or Helm key first", () => {
    const index: AIDocsLanguageIndex = makeDocsIndex([
      {
        page: "telemetry/overview",
        title: "OpenTelemetry Exporter Endpoint Overview",
        group: "Telemetry",
        summary: "Overview of the OTel exporter and OTLP endpoint.",
        sections: [
          {
            title: "Endpoints",
            text: "Every OpenTelemetry exporter sends data to an OTLP endpoint.",
          },
        ],
      },
      {
        page: "self-hosted/env-vars",
        title: "Environment Variables",
        group: "Self-Hosted",
        summary: "Configuration keys for self-hosted deployments.",
        sections: [
          {
            title: "Telemetry configuration",
            text: "Configure OTEL_EXPORTER_OTLP_ENDPOINT and clickhouse.enabled in your Helm values.",
          },
        ],
      },
    ]);

    const envAnswer: DocsSearchAnswer = DocsSearch.rank(
      index,
      "OTEL_EXPORTER_OTLP_ENDPOINT",
    );
    expect(envAnswer.results.length).toBeGreaterThan(0);
    expect(envAnswer.results[0]?.url).toContain("/self-hosted/env-vars");

    const helmAnswer: DocsSearchAnswer = DocsSearch.rank(
      index,
      "clickhouse.enabled",
    );
    expect(helmAnswer.results.length).toBeGreaterThan(0);
    expect(helmAnswer.results[0]?.url).toContain("/self-hosted/env-vars");
  });
});
