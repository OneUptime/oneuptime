/*
 * THE CLASSES A STATUS PAGE'S OWN CODE WRITES (#12502).
 *
 * A status page links the stylesheet its app's build compiled for every
 * class OneUptime's code writes (#12407). A page's own header and footer
 * HTML may write any Tailwind class, which only Tailwind's runtime styles,
 * so a page with code of its own loaded the runtime on its own domain:
 * 133 KiB of gzipped script before it drew, and a compile on the main
 * thread. Most such HTML writes classes the stylesheet already holds, such
 * as a logo link or a row of links. These are the classes it writes, so
 * that the page's server can link the stylesheet alone where it holds
 * every one of them (App/FeatureSet/Frontend/Utils/StatusPage.ts,
 * statusPageLoadsTailwindRuntime).
 *
 * A class is read as a browser reads it: from every class attribute's
 * value, with its character references decoded, split at ASCII whitespace
 * (DOMTokenList). More is read than a browser would draw: a class
 * attribute in a comment, a <template> or a <style>, or a second class
 * attribute on one element. That can only keep the runtime, never leave a
 * class unstyled.
 *
 * The answer is null where only the runtime can tell what the code styles:
 * - The page has JavaScript of its own, which may add any class while it
 *   runs.
 * - Its HTML can run script: a <script>, an event handler attribute
 *   (onload=, onclick= ...) or a javascript: address.
 * - Its HTML sets an attribute from SVG (attributeName).
 * - It has a <style type="text/tailwindcss">, which only the runtime
 *   compiles.
 * - It writes more classes than are kept.
 */

// The most classes, and characters of them, kept for one page: more is the runtime's.
export const MAX_KEPT_CLASSES: number = 1000;
export const MAX_KEPT_CLASS_CHARACTERS: number = 16 * 1024;

export interface StatusPageCustomCode {
  headerHTML?: string | null | undefined;
  footerHTML?: string | null | undefined;
  customJavaScript?: string | null | undefined;
}

const NAMED_CHARACTER_REFERENCES: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: " ",
};

/*
 * Character references as a browser decodes them in an attribute's value:
 * numbered ones and the usual named ones, each ended by its semicolon. One
 * left as written cannot match a class OneUptime's code writes, so the
 * page keeps the runtime.
 */
export const decodeCharacterReferences: (text: string) => string = (
  text: string,
): string => {
  return text.replace(
    /&(#[xX][0-9a-fA-F]+|#[0-9]+|[a-zA-Z][a-zA-Z0-9]*);/g,
    (reference: string, name: string): string => {
      if (name.startsWith("#")) {
        const codePoint: number =
          name[1] === "x" || name[1] === "X"
            ? parseInt(name.slice(2), 16)
            : parseInt(name.slice(1), 10);

        const isValid: boolean =
          codePoint > 0 &&
          codePoint <= 0x10ffff &&
          !(codePoint >= 0xd800 && codePoint <= 0xdfff);

        return isValid ? String.fromCodePoint(codePoint) : "�";
      }

      return NAMED_CHARACTER_REFERENCES[name] ?? reference;
    },
  );
};

// What in HTML can run script, or change a class without one.
const RUNS_SCRIPT_PATTERNS: Array<RegExp> = [
  /<script\b/i,
  // An event handler attribute: onload=, onclick=, onmouseover= ...
  /[\s"'/]on[a-z]+\s*=/i,
  // An SVG animation that sets an attribute, a class among them.
  /attributename/i,
];

// A javascript: address, however its letters are spaced out or encoded.
const JAVASCRIPT_ADDRESS_PATTERN: RegExp = /javascript:/i;

// A <style type="text/tailwindcss">, which only the runtime compiles.
const TAILWIND_STYLE_PATTERN: RegExp = /text\/tailwindcss/i;

// Every class attribute's value, quoted either way or not at all.
const CLASS_ATTRIBUTE_PATTERN: RegExp =
  /(?:^|[\s"'/])class\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))/gi;

const canRunScript: (html: string) => boolean = (html: string): boolean => {
  if (
    RUNS_SCRIPT_PATTERNS.some((pattern: RegExp): boolean => {
      return pattern.test(html);
    })
  ) {
    return true;
  }

  // A browser drops tabs and newlines from an address, and decodes it first.
  const flattened: string = decodeCharacterReferences(html).replace(
    // eslint-disable-next-line no-control-regex
    /[\u0000- ]+/g,
    "",
  );

  return (
    JAVASCRIPT_ADDRESS_PATTERN.test(flattened) ||
    TAILWIND_STYLE_PATTERN.test(flattened)
  );
};

/*
 * The classes a page's header and footer HTML write, sorted, or null where
 * only the runtime can tell what its code styles (above). A page with no
 * code of its own writes none.
 */
export const getStatusPageCustomCodeClasses: (
  code: StatusPageCustomCode,
) => Array<string> | null = (
  code: StatusPageCustomCode,
): Array<string> | null => {
  if (code.customJavaScript && code.customJavaScript.trim()) {
    return null;
  }

  const classes: Set<string> = new Set<string>();
  let characters: number = 0;

  for (const html of [code.headerHTML, code.footerHTML]) {
    if (!html) {
      continue;
    }

    if (canRunScript(html)) {
      return null;
    }

    for (const match of html.matchAll(CLASS_ATTRIBUTE_PATTERN)) {
      const value: string = decodeCharacterReferences(
        match[1] ?? match[2] ?? match[3] ?? "",
      );

      for (const className of value.split(/[\t\n\f\r ]+/)) {
        if (!className || classes.has(className)) {
          continue;
        }

        classes.add(className);
        characters += className.length;

        if (
          classes.size > MAX_KEPT_CLASSES ||
          characters > MAX_KEPT_CLASS_CHARACTERS
        ) {
          return null;
        }
      }
    }
  }

  return Array.from(classes).sort();
};
