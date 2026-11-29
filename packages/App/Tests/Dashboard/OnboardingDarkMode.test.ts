import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Onboarding & Guided Setup components in the dark theme.
 *
 * OneUptime's dark theme remaps light Tailwind utility classes under html.dark
 * in Common/UI/Styles/Theme.css rather than using Tailwind's dark: variants.
 * This suite verifies that every colour class used by the Welcome page and
 * the shared Guided Setup frame/panel/summary components is remapped in
 * Theme.css, and that no element pairs text-gray-* with group-hover:text-indigo-*.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const THEME_CSS_PATH: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "Common",
  "UI",
  "Styles",
  "Theme.css",
);

function squash(text: string): string {
  return text.replace(/\s+/g, " ");
}

function stripComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/.*$/gm, " ");
}

function readCodeAt(absolutePath: string): string {
  return squash(stripComments(fs.readFileSync(absolutePath, "utf8")));
}

const ONBOARDING_MODULES: Array<string> = [
  "Pages/Onboarding/Welcome.tsx",
  "Components/GuidedSetup/GuidedSetupFrame.tsx",
  "Components/GuidedSetup/GuidedSetupResourcePanel.tsx",
  "Components/GuidedSetup/GuidedSetupSummaryCard.tsx",
  "Components/GuidedSetup/WebsiteDown/WebsiteDownGuidedSetup.tsx",
  "Components/GuidedSetup/OnCall/OnCallGuidedSetup.tsx",
  "Components/GuidedSetup/StatusPage/StatusPageGuidedSetup.tsx",
  "Components/GuidedSetup/Telemetry/TelemetryGuidedSetup.tsx",
];

const THEME_CSS: string = fs
  .readFileSync(THEME_CSS_PATH, "utf8")
  .replace(/\/\*[\s\S]*?\*\//g, " ");

const COLOR_TOKEN: RegExp =
  /(?<![\w:-])((?:[a-z0-9-]+:)*(?:bg|text|border|ring|divide|from|via|to)-(?:white|black|transparent|(?:gray|slate|red|amber|yellow|emerald|green|sky|blue|indigo|orange|rose|purple|pink|teal|cyan|lime|violet|fuchsia|zinc|neutral|stone)-\d{2,3})(?:\/\d+)?)(?![\w-])/g;

const SOLID_FILL: RegExp = /^(?:bg|text|border|ring)-[a-z]+-(?:500|600)$/;
const IDENTIFIER_CHAR: RegExp = /[\w-]/;
const TEMPLATE_COLOR_TOKEN: RegExp =
  /(bg|text|border|ring|divide|from|via|to)-\$\{/;

const SUBSTRING_VARIANTS: Array<string> = Array.from(
  THEME_CSS.matchAll(/\[class\*="([^"]+)"\]/g),
  (match: RegExpMatchArray): string => {
    return match[1]!;
  },
).filter((prefix: string): boolean => {
  return prefix.includes(":");
});

function isRemapped(token: string): boolean {
  const utility: string = token.slice(token.lastIndexOf(":") + 1);

  if (utility === "text-white" || SOLID_FILL.test(utility)) {
    return true;
  }

  if (utility.endsWith("-transparent")) {
    return true;
  }

  if (THEME_CSS.includes(`[class~="${token}"]`)) {
    return true;
  }

  if (
    SUBSTRING_VARIANTS.some((prefix: string): boolean => {
      return token.startsWith(prefix);
    })
  ) {
    return true;
  }

  const escapedClass: string = token
    .replace(/\\/g, "\\\\")
    .replace(/:/g, "\\:")
    .replace(/\//g, "\\/");
  let from: number = THEME_CSS.indexOf(`.${escapedClass}`);

  while (from !== -1) {
    const next: string = THEME_CSS[from + escapedClass.length + 1] || " ";

    if (!IDENTIFIER_CHAR.test(next)) {
      return true;
    }

    from = THEME_CSS.indexOf(`.${escapedClass}`, from + 1);
  }

  return false;
}

function tokensIn(code: string): Array<string> {
  return Array.from(code.matchAll(COLOR_TOKEN)).map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

describe("Onboarding and Guided Setup in the dark theme", () => {
  test("no onboarding module uses dark: variants or template-built colour classes", () => {
    for (const moduleKey of ONBOARDING_MODULES) {
      const code: string = readCodeAt(path.join(DASHBOARD_SRC, moduleKey));

      expect({ moduleKey, dark: code.includes("dark:") }).toEqual({
        moduleKey,
        dark: false,
      });
      expect({
        moduleKey,
        template: TEMPLATE_COLOR_TOKEN.test(code),
      }).toEqual({ moduleKey, template: false });
    }
  });

  test("every colour class used across Welcome and Guided Setup is remapped in Theme.css", () => {
    const unmapped: Array<string> = [];

    for (const moduleKey of ONBOARDING_MODULES) {
      const code: string = readCodeAt(path.join(DASHBOARD_SRC, moduleKey));

      for (const token of tokensIn(code)) {
        if (!isRemapped(token)) {
          unmapped.push(`${moduleKey}: ${token}`);
        }
      }
    }

    expect(unmapped).toEqual([]);
  });

  test("no element pairs text-gray-* with group-hover:text-indigo-* on the same node", () => {
    for (const moduleKey of ONBOARDING_MODULES) {
      const code: string = readCodeAt(path.join(DASHBOARD_SRC, moduleKey));

      for (const match of code.matchAll(/className="([^"]*)"/g)) {
        const classes: Array<string> = match[1]!.split(" ");
        const clash: boolean =
          classes.some((name: string): boolean => {
            return name.startsWith("text-gray-");
          }) &&
          classes.some((name: string): boolean => {
            return name.startsWith("group-hover:text-indigo-");
          });

        expect({ moduleKey, classes: match[1], clash }).toEqual({
          moduleKey,
          classes: match[1],
          clash: false,
        });
      }
    }
  });
});
