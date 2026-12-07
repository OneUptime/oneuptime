import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import {
  getFrontendTailwindStylesheetClasses,
  readStylesheetClasses,
} from "../../FeatureSet/Frontend/FrontendTailwindStylesheet";

/*
 * THE CLASSES A FRONTEND'S STYLESHEET STYLES (#12502).
 *
 * A status page whose own header and footer HTML write only classes the
 * status page app's stylesheet holds, and that has no JavaScript, links
 * the stylesheet alone, not Tailwind's runtime (Frontend/Utils/
 * StatusPage.ts). The server reads those classes from the stylesheet the
 * build wrote: every class its selectors name, however CSS escapes it. A
 * class read that the stylesheet does not style would leave a page's HTML
 * unstyled, so these hold the reading to what Tailwind itself compiles.
 */

interface EsbuildTailwindModule {
  compileStylesheet: (
    config: Record<string, unknown>,
    candidates: Iterable<string>,
  ) => Promise<string>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildTailwind: EsbuildTailwindModule = require(
  path.resolve(__dirname, "../../../Common/UI/esbuild-tailwind.js"),
) as EsbuildTailwindModule;

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const STATUS_PAGE_CONFIG: Record<string, unknown> = require(
  path.resolve(__dirname, "../../FeatureSet/StatusPage/tailwind.config.js"),
) as Record<string, unknown>;

// Classes a page's own HTML may write, each one Tailwind compiles, escaped every way CSS escapes one.
const TAILWIND_CLASSES: Array<string> = [
  "flex",
  "items-center",
  "md:flex",
  "hover:underline",
  "dark:bg-gray-900",
  "w-[13px]",
  "w-0.5",
  "w-1/2",
  "-mt-2",
  "!mt-0",
  "2xl:p-4",
  "[&>*]:p-4",
  "group-hover:block",
  "group-hover/item:block",
  "peer-checked:bg-indigo-600",
  "before:content-['x']",
  'after:content-["y"]',
  "supports-[display:grid]:grid",
  "data-[state=open]:block",
  "aria-[sort=ascending]:font-bold",
  "min-[320px]:text-center",
  "max-sm:hidden",
  "*:p-2",
  "has-[:checked]:bg-indigo-50",
  "rtl:mr-2",
  "print:hidden",
  "motion-safe:animate-spin",
  "animate-spin",
  "space-x-4",
  "divide-y",
  "ring-2",
  "translate-x-1/2",
  "bg-[#1e293b]",
  "grid-cols-[1fr_auto]",
  "[mask-type:luminance]",
  "first-letter:uppercase",
  "placeholder:text-gray-400",
  "odd:bg-gray-50",
  "text-[length:var(--size)]",
  "container",
  "sm:max-w-[33.333%]",
];

// Words the page's HTML may write that Tailwind compiles nothing for.
const OTHER_CLASSES: Array<string> = ["acme-logo", "nav-link", "the", "div"];

// Classes a selector names that style nothing of their own: what a variant is relative to.
const MARKER_CLASSES: Array<string> = ["group", "group/item", "peer"];

describe("the classes a stylesheet styles (#12502)", () => {
  let classes: Set<string>;

  beforeEach(async () => {
    if (!classes) {
      const css: string = await EsbuildTailwind.compileStylesheet(
        STATUS_PAGE_CONFIG,
        new Set<string>([...TAILWIND_CLASSES, ...OTHER_CLASSES]),
      );
      classes = readStylesheetClasses(css);
    }
  }, 60 * 1000);

  it("are each class Tailwind compiled, read back from its selector however it is escaped", () => {
    for (const className of TAILWIND_CLASSES) {
      expect([className, classes.has(className)]).toEqual([className, true]);
    }
  });

  it("are no class Tailwind was not handed, but the markers a variant is relative to", () => {
    const handed: Set<string> = new Set<string>([
      ...TAILWIND_CLASSES,
      ...MARKER_CLASSES,
    ]);

    expect(
      Array.from(classes).filter((className: string): boolean => {
        return !handed.has(className);
      }),
    ).toEqual([]);
  });

  it("are no word Tailwind compiles nothing for, nor any word of its banner comment", () => {
    for (const className of [...OTHER_CLASSES, "com", "tailwindcss", "5"]) {
      expect([className, classes.has(className)]).toEqual([className, false]);
    }
  });
});

describe("reading a stylesheet's classes", () => {
  it("reads every class of a selector list, in pseudo-classes too", () => {
    expect(
      Array.from(
        readStylesheetClasses(
          ".a,.b>.c:hover~.d{color:red}.e:not(.f):is(.g *)::before{}:where(.h){}",
        ),
      ).sort(),
    ).toEqual(["a", "b", "c", "d", "e", "f", "g", "h"]);
  });

  it("decodes CSS escapes: a character, or a code point in hex ended by one whitespace character", () => {
    expect(
      Array.from(
        readStylesheetClasses(
          ".md\\:flex{}.\\32xl\\:p-4{}.\\31 0{}.w-\\[13px\\]{}.a\\{b\\}{}.\\1F600 x{}.\\0 z{}",
        ),
      ).sort(),
    ).toEqual(
      [
        "10",
        "2xl:p-4",
        "\u{1F600}x",
        "a{b}",
        "md:flex",
        "w-[13px]",
        "�z",
      ].sort(),
    );
  });

  it("skips comments, strings, at-rules' preludes, attribute selectors and declarations", () => {
    expect(
      Array.from(
        readStylesheetClasses(
          [
            "/*! tailwindcss v3.4.5 | https://tailwindcss.com */",
            "/* .commented{} */",
            '[data-x=".attribute"]{content:".string{"}',
            "@media (min-width:40.5rem){.inside{width:0.5rem}}",
            "@supports (x:y){.supported{}}",
            ".after{background:url(a.png)}",
          ].join(""),
        ),
      ).sort(),
    ).toEqual(["after", "inside", "supported"]);
  });

  it("skips @keyframes' steps, and reads on after them", () => {
    expect(
      Array.from(
        readStylesheetClasses(
          "@keyframes x{0%{opacity:0}33.3%{opacity:.5}to{opacity:1}}@-webkit-keyframes y{50.5%{}}.after{}",
        ),
      ),
    ).toEqual(["after"]);
  });

  it("reads none from no stylesheet, or one cut short", () => {
    expect(readStylesheetClasses("").size).toBe(0);
    expect(Array.from(readStylesheetClasses(".a{}.b"))).toEqual(["a"]);
    expect(Array.from(readStylesheetClasses('.a{content:"}'))).toEqual(["a"]);
  });
});

describe("a frontend's stylesheet's classes, as the server reads them", () => {
  let directory: string;

  beforeEach(() => {
    directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "frontend-tailwind-stylesheet-classes-"),
    );
  });

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  it("are read from its file once: a build writes a new file, named for its content", () => {
    const filePath: string = path.join(directory, "tailwind-0123456789AB.css");
    fs.writeFileSync(filePath, ".flex{display:flex}");

    const stylesheet: {
      fileName: string;
      filePath: string;
      href: string;
    } = {
      fileName: "tailwind-0123456789AB.css",
      filePath: filePath,
      href: "/status-page/dist/tailwind-0123456789AB.css",
    };

    const first: ReadonlySet<string> | null =
      getFrontendTailwindStylesheetClasses(stylesheet);

    expect(first && Array.from(first)).toEqual(["flex"]);

    fs.writeFileSync(filePath, ".grid{display:grid}");

    expect(getFrontendTailwindStylesheetClasses(stylesheet)).toBe(first);
  });

  it("are null where the file cannot be read", () => {
    expect(
      getFrontendTailwindStylesheetClasses({
        fileName: "tailwind-BA9876543210.css",
        filePath: path.join(directory, "tailwind-BA9876543210.css"),
        href: "/status-page/dist/tailwind-BA9876543210.css",
      }),
    ).toBeNull();
  });
});
