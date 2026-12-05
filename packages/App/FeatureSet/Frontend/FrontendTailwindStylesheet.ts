import fs from "fs";
import path from "path";

/*
 * A frontend's Tailwind stylesheet (#12407): the one file its build wrote
 * beside its bundle (Common/UI/esbuild-tailwind.js), which its index.ejs
 * links in <head> in place of Tailwind's Play CDN runtime.
 *
 * The file is named for its content in the shape of esbuild's own chunks,
 * tailwind-<12 upper-case hex digits>.css, so the static files this server
 * sends from the frontend's public directory cache it for a year as they do
 * every chunk (IMMUTABLE_DIST_CHUNK_PATTERN, Frontend/Index.ts), Nginx does
 * the same, and a page that names one a deploy removed gets a 404 - and
 * loads the runtime instead (Common/Server/Views/Partials/
 * TailwindStylesheet.ejs).
 *
 * Where nothing was built - a frontend's directory without the file, or
 * with two, which no build leaves - its pages load the runtime as they
 * always did.
 */
export const TAILWIND_STYLESHEET_FILE_PATTERN: RegExp =
  /^tailwind-[0-9A-F]{12}\.css$/;

export interface FrontendTailwindStylesheet {
  // tailwind-<HASH>.css
  fileName: string;
  filePath: string;
  // The address the frontend's pages link: its route prefix, /dist/, the file.
  href: string;
}

export const findFrontendTailwindStylesheet: (data: {
  distDirectory: string;
  hrefPrefix: string;
}) => FrontendTailwindStylesheet | null = (data: {
  distDirectory: string;
  hrefPrefix: string;
}): FrontendTailwindStylesheet | null => {
  let names: Array<string>;

  try {
    names = fs.readdirSync(data.distDirectory);
  } catch {
    return null;
  }

  const builds: Array<string> = names.filter((name: string): boolean => {
    return TAILWIND_STYLESHEET_FILE_PATTERN.test(name);
  });

  if (builds.length !== 1) {
    return null;
  }

  const fileName: string = builds[0]!;

  return {
    fileName: fileName,
    filePath: path.join(data.distDirectory, fileName),
    href: `${data.hrefPrefix}${fileName}`,
  };
};

// How long a frontend without a stylesheet goes before its directory is read again.
export const TAILWIND_STYLESHEET_RETRY_MS: number = 10 * 1000;

export type FrontendTailwindStylesheetLocator =
  () => FrontendTailwindStylesheet | null;

/*
 * A frontend's stylesheet as its pages are rendered: found once, and kept
 * while its file is there. Development rebuilds it on every save (watch
 * mode writes a new file and takes the old one away), and a frontend built
 * after the server started gets one, so a stylesheet that is gone, or not
 * found, is looked for again - at most every TAILWIND_STYLESHEET_RETRY_MS
 * while there is none.
 */
export const createFrontendTailwindStylesheetLocator: (data: {
  distDirectory: string;
  hrefPrefix: string;
  now?: () => number;
}) => FrontendTailwindStylesheetLocator = (data: {
  distDirectory: string;
  hrefPrefix: string;
  now?: () => number;
}): FrontendTailwindStylesheetLocator => {
  const now: () => number = data.now || Date.now;
  let found: FrontendTailwindStylesheet | null = null;
  let lookedAt: number | null = null;

  return (): FrontendTailwindStylesheet | null => {
    if (found && fs.existsSync(found.filePath)) {
      return found;
    }

    if (
      !found &&
      lookedAt !== null &&
      now() - lookedAt < TAILWIND_STYLESHEET_RETRY_MS
    ) {
      return null;
    }

    lookedAt = now();
    found = findFrontendTailwindStylesheet({
      distDirectory: data.distDirectory,
      hrefPrefix: data.hrefPrefix,
    });

    return found;
  };
};

/*
 * THE CLASSES A STYLESHEET STYLES (#12502): every class its selectors name.
 * A status page whose own HTML writes only these links the stylesheet
 * alone, not Tailwind's runtime (Frontend/Utils/StatusPage.ts).
 *
 * Tailwind names each class it styles in the selector of the class's rule,
 * escaped as CSS escapes an identifier: md:flex as .md\:flex, w-[13px] as
 * .w-\[13px\], 2xl:p-4 as .\32xl\:p-4. A selector also names marker
 * classes, such as group, peer and dark, which style nothing of their own,
 * with or without the runtime. Comments, strings, at-rules' preludes,
 * attribute selectors and @keyframes' steps name no class, and are skipped.
 */

// A hexadecimal escape's digits, and the one whitespace character that may end it.
const HEX_ESCAPE_DIGITS: RegExp = /^[0-9a-fA-F]{1,6}/;
const HEX_ESCAPE_END: RegExp = /[ \t\n\r\f]/;

// A character of an identifier, as written without an escape (and any past ASCII).
const IDENTIFIER_CHARACTER: RegExp = /[A-Za-z0-9_-]/;

// An @keyframes rule, prefixed or not.
const KEYFRAMES_RULE: RegExp = /^@(-[a-z]+-)?keyframes\b/i;

// Where the string that starts at `start`, a quote, ends: just after its closing quote.
const endOfString: (text: string, start: number) => number = (
  text: string,
  start: number,
): number => {
  const quote: string = text[start]!;
  let index: number = start + 1;

  while (index < text.length) {
    if (text[index] === "\\") {
      index += 2;
      continue;
    }

    if (text[index] === quote) {
      return index + 1;
    }

    index++;
  }

  return text.length;
};

// What the escape at `start` (a backslash) stands for, and how long it is.
const readEscape: (
  text: string,
  start: number,
) => { value: string; length: number } = (
  text: string,
  start: number,
): { value: string; length: number } => {
  const hex: RegExpExecArray | null = HEX_ESCAPE_DIGITS.exec(
    text.slice(start + 1, start + 7),
  );

  if (hex) {
    const codePoint: number = parseInt(hex[0], 16);
    let length: number = 1 + hex[0].length;

    // One whitespace character ends a hexadecimal escape, and is part of it.
    if (HEX_ESCAPE_END.test(text[start + length] || "")) {
      length++;
    }

    const isValid: boolean =
      codePoint > 0 &&
      codePoint <= 0x10ffff &&
      !(codePoint >= 0xd800 && codePoint <= 0xdfff);

    return {
      value: isValid ? String.fromCodePoint(codePoint) : "�",
      length: length,
    };
  }

  if (start + 1 >= text.length) {
    return { value: "�", length: 1 };
  }

  const escaped: string = String.fromCodePoint(text.codePointAt(start + 1)!);

  return { value: escaped, length: 1 + escaped.length };
};

// Adds the classes a selector list names.
const addSelectorClasses: (selector: string, classes: Set<string>) => void = (
  selector: string,
  classes: Set<string>,
): void => {
  let index: number = 0;

  while (index < selector.length) {
    const character: string = selector[index]!;

    if (character === "\\") {
      index += readEscape(selector, index).length;
      continue;
    }

    if (character === '"' || character === "'") {
      index = endOfString(selector, index);
      continue;
    }

    // An attribute selector, [type="button"], to its unescaped ].
    if (character === "[") {
      index++;

      while (index < selector.length && selector[index] !== "]") {
        if (selector[index] === "\\") {
          index += readEscape(selector, index).length;
        } else if (selector[index] === '"' || selector[index] === "'") {
          index = endOfString(selector, index);
        } else {
          index++;
        }
      }

      index++;
      continue;
    }

    if (character !== ".") {
      index++;
      continue;
    }

    let name: string = "";
    index++;

    while (index < selector.length) {
      const next: string = selector[index]!;

      if (next === "\\") {
        const escape: { value: string; length: number } = readEscape(
          selector,
          index,
        );
        name += escape.value;
        index += escape.length;
        continue;
      }

      if (IDENTIFIER_CHARACTER.test(next) || next.charCodeAt(0) >= 0x80) {
        name += next;
        index++;
        continue;
      }

      break;
    }

    if (name) {
      classes.add(name);
    }
  }
};

export const readStylesheetClasses: (css: string) => Set<string> = (
  css: string,
): Set<string> => {
  const classes: Set<string> = new Set<string>();
  // The text since the last {, } or ;: a rule's selector when a { follows.
  let prelude: string = "";
  let depth: number = 0;
  // The depth an @keyframes block opened at: its steps name no class.
  let keyframesDepth: number | null = null;
  let index: number = 0;

  while (index < css.length) {
    const character: string = css[index]!;

    if (character === "/" && css[index + 1] === "*") {
      const end: number = css.indexOf("*/", index + 2);
      index = end === -1 ? css.length : end + 2;
      continue;
    }

    if (character === "\\") {
      prelude += css.slice(index, index + 2);
      index += 2;
      continue;
    }

    if (character === '"' || character === "'") {
      const end: number = endOfString(css, index);
      prelude += css.slice(index, end);
      index = end;
      continue;
    }

    if (character === "{") {
      const opened: string = prelude.trim();

      if (opened.startsWith("@")) {
        if (keyframesDepth === null && KEYFRAMES_RULE.test(opened)) {
          keyframesDepth = depth;
        }
      } else if (keyframesDepth === null) {
        addSelectorClasses(opened, classes);
      }

      depth++;
      prelude = "";
      index++;
      continue;
    }

    if (character === "}") {
      depth = Math.max(0, depth - 1);

      if (keyframesDepth !== null && depth <= keyframesDepth) {
        keyframesDepth = null;
      }

      prelude = "";
      index++;
      continue;
    }

    if (character === ";") {
      prelude = "";
      index++;
      continue;
    }

    prelude += character;
    index++;
  }

  return classes;
};

// The classes of each stylesheet read, by its file: a build writes a new file, named for its content.
const stylesheetClassesByFile: Map<string, ReadonlySet<string>> = new Map<
  string,
  ReadonlySet<string>
>();

/*
 * The classes a frontend's stylesheet styles, read once per file; null
 * where the file cannot be read.
 */
export const getFrontendTailwindStylesheetClasses: (
  stylesheet: FrontendTailwindStylesheet,
) => ReadonlySet<string> | null = (
  stylesheet: FrontendTailwindStylesheet,
): ReadonlySet<string> | null => {
  const known: ReadonlySet<string> | undefined = stylesheetClassesByFile.get(
    stylesheet.filePath,
  );

  if (known) {
    return known;
  }

  let css: string;

  try {
    css = fs.readFileSync(stylesheet.filePath, "utf8");
  } catch {
    return null;
  }

  const classes: ReadonlySet<string> = readStylesheetClasses(css);

  // Development writes a new stylesheet on every save: keep the last few.
  if (stylesheetClassesByFile.size >= 8) {
    stylesheetClassesByFile.clear();
  }

  stylesheetClassesByFile.set(stylesheet.filePath, classes);

  return classes;
};
