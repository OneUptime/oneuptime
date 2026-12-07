import {
  PREVIEW_DAYS_AGO_PLURAL,
  StatusPageLivePreviewCopy,
} from "../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageLivePreviewModel";
import { STATUS_PAGE_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Wiring, dark-mode isolation, and i18n checks for StatusPageLivePreview
 * (issue #12574).
 *
 * - Every branding card on Branding.tsx that changes what the preview draws
 *   bumps the preview refresh token on save/mutation (including Favicon,
 *   Languages, Header/Footer Links reorder/delete, and Bar Color Rules).
 * - The preview canvas never uses Dashboard-remapped named Tailwind color
 *   classes (bg-white, bg-gray-*, text-gray-*, border-gray-*) so switching
 *   Dashboard to Dark mode never distorts a Light status page preview.
 * - Every string added for the preview is translated across all 18 Dashboard
 *   locales with matching placeholders.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);
const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");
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

const OTHER_LOCALES: Array<string> = [...STATUS_PAGE_LANGUAGES];
const PLACEHOLDER_REGEX: RegExp = /\{\{\s*([\w.]+)\s*\}\}/g;

function readJson(file: string): Record<string, unknown> {
  return JSON.parse(fs.readFileSync(file, "utf8")) as Record<string, unknown>;
}

function placeholders(text: string): Array<string> {
  return Array.from(text.matchAll(PLACEHOLDER_REGEX))
    .map((m: RegExpMatchArray): string => {
      return m[1]!;
    })
    .sort();
}

describe("StatusPageLivePreview wiring on Branding.tsx", () => {
  const brandingSource: string = fs
    .readFileSync(
      path.join(DASHBOARD_SRC, "Pages", "StatusPages", "View", "Branding.tsx"),
      "utf8",
    )
    .replace(/\s+/g, " ");

  test("refreshes the preview after Favicon, Languages, Bar Color Rules, and Header/Footer Link changes", () => {
    const faviconSection: string = brandingSource.slice(
      brandingSource.indexOf('name="Status Page > Branding > Favicon"'),
      brandingSource.indexOf(
        'name="Status Page > Branding > Default Bar Color"',
      ),
    );
    expect(faviconSection).toContain("onSaveSuccess={bumpPreviewRefresh}");

    const languagesSection: string = brandingSource.slice(
      brandingSource.indexOf('name="Status Page > Languages"'),
      brandingSource.indexOf("<SearchEngineIndexingCard"),
    );
    expect(languagesSection).toContain("onSaveSuccess={bumpPreviewRefresh}");

    expect(brandingSource).toContain("headerLinksSignatureRef");
    expect(brandingSource).toContain("footerLinksSignatureRef");
    expect(brandingSource).toContain("barColorRulesSignatureRef");
  });
});

describe("StatusPageLivePreview dark-mode isolation", () => {
  const previewSource: string = fs.readFileSync(
    path.join(
      DASHBOARD_SRC,
      "Components",
      "StatusPage",
      "StatusPageLivePreview.tsx",
    ),
    "utf8",
  );

  test("the preview canvas avoids named Tailwind color classes that Theme.css remaps under html.dark", () => {
    const canvasStart: number = previewSource.indexOf(
      "const canvasInner: ReactElement = (",
    );
    const canvasEnd: number = previewSource.indexOf(
      'return (\n      <div className={isMobileViewport ? "bg-gray-100/70 px-4 py-5" : ""}>',
      canvasStart,
    );

    expect(canvasStart).toBeGreaterThan(-1);
    expect(canvasEnd).toBeGreaterThan(canvasStart);

    const canvasCode: string = previewSource.slice(canvasStart, canvasEnd);

    // Strip the outer device bezel border class on the mobile frame itself.
    const innerBody: string = canvasCode.replace(
      "border border-gray-300 shadow-md",
      "",
    );

    const remappedColorPattern: RegExp =
      /\b(?:bg|text|border|divide)-(?:white|gray-\d{2,3}|slate-\d{2,3}|emerald-\d{2,3})\b/g;

    expect(innerBody.match(remappedColorPattern) || []).toEqual([]);
  });

  test("outer preview chrome only uses named background colors remapped by Theme.css", () => {
    const themeCss: string = fs.readFileSync(THEME_CSS_PATH, "utf8");

    // Regression guard: bg-gray-100/80 is not remapped by Theme.css and stayed light in dark mode.
    expect(previewSource).not.toContain("bg-gray-100/80");
    expect(themeCss).toContain(".bg-gray-100");
    expect(themeCss).toContain('[class~="bg-gray-50/70"]');
    expect(themeCss).toContain('[class~="bg-gray-100/70"]');
  });
});

describe("StatusPageLivePreview translations across all 18 locales", () => {
  const english: Record<string, unknown> = readJson(
    path.join(LOCALES_DIR, "en.json"),
  );

  const previewKeys: Array<string> = [
    ...Object.values(StatusPageLivePreviewCopy),
    PREVIEW_DAYS_AGO_PLURAL.other,
    `${PREVIEW_DAYS_AGO_PLURAL.other}_one`,
  ];

  test("en.json maps every preview key to its English wording", () => {
    for (const key of previewKeys) {
      const expected: string =
        key === `${PREVIEW_DAYS_AGO_PLURAL.other}_one`
          ? PREVIEW_DAYS_AGO_PLURAL.one
          : key;
      expect([key, english[key]]).toEqual([key, expected]);
    }
  });

  test.each(OTHER_LOCALES)(
    "%s provides every preview string with matching placeholders",
    (locale: string) => {
      const dict: Record<string, unknown> = readJson(
        path.join(LOCALES_DIR, `${locale}.json`),
      );

      for (const key of previewKeys) {
        const expectedEnglish: string =
          key === `${PREVIEW_DAYS_AGO_PLURAL.other}_one`
            ? PREVIEW_DAYS_AGO_PLURAL.one
            : key;
        const translated: unknown = dict[key];

        expect([key, typeof translated]).toEqual([key, "string"]);
        expect([key, (translated as string).trim().length > 0]).toEqual([
          key,
          true,
        ]);
        expect([key, placeholders(translated as string)]).toEqual([
          key,
          placeholders(expectedEnglish),
        ]);
      }
    },
  );
});
