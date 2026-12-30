import fs from "fs";
import path from "path";

const RUST_TEST_FILE: RegExp = /^(?:tests?|[a-z0-9_]+_tests?)\.rs$/;
const IDENT_START: RegExp = /[A-Za-z_]/;
const IDENT_CONT: RegExp = /[A-Za-z0-9_]/;
const WHITESPACE: RegExp = /\s/;
const CFG_TEST_ATTR: RegExp = /^cfg\(\s*test\s*\)$/;

function isRustTestFileName(fileName: string): boolean {
  return RUST_TEST_FILE.test(fileName);
}

function skipWhitespaceAndComments(source: string, start: number): number {
  let index: number = start;
  const length: number = source.length;

  while (index < length) {
    const ch: string = source[index]!;

    if (WHITESPACE.test(ch)) {
      index += 1;
      continue;
    }

    if (ch === "/" && source[index + 1] === "/") {
      index += 2;
      while (index < length && source[index] !== "\n") {
        index += 1;
      }
      continue;
    }

    if (ch === "/" && source[index + 1] === "*") {
      index += 2;
      let depth: number = 1;
      while (index < length && depth > 0) {
        if (source[index] === "/" && source[index + 1] === "*") {
          depth += 1;
          index += 2;
        } else if (source[index] === "*" && source[index + 1] === "/") {
          depth -= 1;
          index += 2;
        } else {
          index += 1;
        }
      }
      continue;
    }

    break;
  }

  return index;
}

function skipQuotedString(source: string, quoteIndex: number): number {
  let index: number = quoteIndex + 1;
  const length: number = source.length;

  while (index < length) {
    const ch: string = source[index]!;
    if (ch === "\\") {
      index += 2;
      continue;
    }
    if (ch === '"') {
      return index + 1;
    }
    index += 1;
  }

  return length;
}

function trySkipRawString(source: string, start: number): number | null {
  let index: number = start;
  const length: number = source.length;

  if (
    (source[index] === "b" || source[index] === "c") &&
    source[index + 1] === "r"
  ) {
    index += 2;
  } else if (source[index] === "r") {
    index += 1;
  } else {
    return null;
  }

  let hashes: number = 0;
  while (index < length && source[index] === "#") {
    hashes += 1;
    index += 1;
  }

  if (source[index] !== '"') {
    return null;
  }

  index += 1;
  const closing: string = `"${"#".repeat(hashes)}`;
  const end: number = source.indexOf(closing, index);
  return end === -1 ? length : end + closing.length;
}

function trySkipCharLiteral(source: string, quoteIndex: number): number | null {
  const next: string | undefined = source[quoteIndex + 1];

  if (!next || next === "\n" || next === "\r") {
    return null;
  }

  if (next === "\\") {
    let index: number = quoteIndex + 2;
    const length: number = source.length;
    while (index < length && source[index] !== "\n") {
      if (source[index] === "'") {
        return index + 1;
      }
      index += 1;
    }
    return null;
  }

  if (source[quoteIndex + 2] === "'") {
    return quoteIndex + 3;
  }

  return null;
}

function skipDelimited(
  source: string,
  openIndex: number,
  openChar: string,
  closeChar: string,
): number {
  let index: number = openIndex + 1;
  let depth: number = 1;
  const length: number = source.length;

  while (index < length && depth > 0) {
    const ch: string = source[index]!;

    if (
      ch === "/" &&
      (source[index + 1] === "/" || source[index + 1] === "*")
    ) {
      index = skipWhitespaceAndComments(source, index);
      continue;
    }

    if (ch === '"') {
      index = skipQuotedString(source, index);
      continue;
    }

    if (ch === "r" || ch === "b" || ch === "c") {
      const prev: string | undefined = source[index - 1];
      if (!prev || !IDENT_CONT.test(prev)) {
        const afterRaw: number | null = trySkipRawString(source, index);
        if (afterRaw !== null) {
          index = afterRaw;
          continue;
        }
        if ((ch === "b" || ch === "c") && source[index + 1] === '"') {
          index = skipQuotedString(source, index + 1);
          continue;
        }
        if (ch === "b" && source[index + 1] === "'") {
          const afterByteChar: number | null = trySkipCharLiteral(
            source,
            index + 1,
          );
          if (afterByteChar !== null) {
            index = afterByteChar;
            continue;
          }
        }
      }
    }

    if (ch === "'") {
      const afterChar: number | null = trySkipCharLiteral(source, index);
      if (afterChar !== null) {
        index = afterChar;
        continue;
      }
    }

    if (ch === openChar) {
      depth += 1;
    } else if (ch === closeChar) {
      depth -= 1;
    }

    index += 1;
  }

  return index;
}

function readIdentifier(
  source: string,
  start: number,
): { ident: string; end: number } | null {
  if (start >= source.length || !IDENT_START.test(source[start]!)) {
    return null;
  }

  let end: number = start + 1;
  while (end < source.length && IDENT_CONT.test(source[end]!)) {
    end += 1;
  }

  return { ident: source.slice(start, end), end };
}

function matchInlineCfgTestModuleEnd(
  source: string,
  attrStart: number,
): number | null {
  if (source[attrStart] !== "#" || source[attrStart + 1] !== "[") {
    return null;
  }

  const attrEnd: number = skipDelimited(source, attrStart + 1, "[", "]");
  const attrInner: string = source.slice(attrStart + 2, attrEnd - 1).trim();

  if (!CFG_TEST_ATTR.test(attrInner)) {
    return null;
  }

  let cursor: number = skipWhitespaceAndComments(source, attrEnd);

  // Skip any additional outer attributes between #[cfg(test)] and `mod`.
  while (source[cursor] === "#" && source[cursor + 1] === "[") {
    cursor = skipDelimited(source, cursor + 1, "[", "]");
    cursor = skipWhitespaceAndComments(source, cursor);
  }

  let word: { ident: string; end: number } | null = readIdentifier(
    source,
    cursor,
  );

  if (word && word.ident === "pub") {
    cursor = skipWhitespaceAndComments(source, word.end);
    if (source[cursor] === "(") {
      cursor = skipDelimited(source, cursor, "(", ")");
      cursor = skipWhitespaceAndComments(source, cursor);
    }
    word = readIdentifier(source, cursor);
  }

  if (word && word.ident === "unsafe") {
    cursor = skipWhitespaceAndComments(source, word.end);
    word = readIdentifier(source, cursor);
  }

  if (!word || word.ident !== "mod") {
    return null;
  }

  cursor = skipWhitespaceAndComments(source, word.end);
  const modName: { ident: string; end: number } | null = readIdentifier(
    source,
    cursor,
  );
  if (!modName) {
    return null;
  }

  cursor = skipWhitespaceAndComments(source, modName.end);
  if (source[cursor] !== "{") {
    return null;
  }

  return skipDelimited(source, cursor, "{", "}");
}

/**
 * Strip inline `#[cfg(test)] mod <name> { ... }` blocks from a Rust source
 * file so production-source guards do not match test-only fixtures. External
 * `#[cfg(test)] mod tests;` declarations and non-module items are left intact.
 */
export function stripInlineRustTestModules(source: string): string {
  const parts: Array<string> = [];
  let copyFrom: number = 0;
  let index: number = 0;
  const length: number = source.length;

  while (index < length) {
    const ch: string = source[index]!;

    if (
      ch === "/" &&
      (source[index + 1] === "/" || source[index + 1] === "*")
    ) {
      index = skipWhitespaceAndComments(source, index);
      continue;
    }

    if (ch === '"') {
      index = skipQuotedString(source, index);
      continue;
    }

    if (ch === "r" || ch === "b" || ch === "c") {
      const prev: string | undefined = source[index - 1];
      if (!prev || !IDENT_CONT.test(prev)) {
        const afterRaw: number | null = trySkipRawString(source, index);
        if (afterRaw !== null) {
          index = afterRaw;
          continue;
        }
        if ((ch === "b" || ch === "c") && source[index + 1] === '"') {
          index = skipQuotedString(source, index + 1);
          continue;
        }
        if (ch === "b" && source[index + 1] === "'") {
          const afterByteChar: number | null = trySkipCharLiteral(
            source,
            index + 1,
          );
          if (afterByteChar !== null) {
            index = afterByteChar;
            continue;
          }
        }
      }
    }

    if (ch === "'") {
      const afterChar: number | null = trySkipCharLiteral(source, index);
      if (afterChar !== null) {
        index = afterChar;
        continue;
      }
    }

    if (ch === "#" && source[index + 1] === "[") {
      const modEnd: number | null = matchInlineCfgTestModuleEnd(source, index);
      if (modEnd !== null) {
        parts.push(source.slice(copyFrom, index));
        copyFrom = modEnd;
        index = modEnd;
        continue;
      }
    }

    index += 1;
  }

  if (copyFrom === 0) {
    return source;
  }

  parts.push(source.slice(copyFrom));
  return parts.join("");
}

function collectRustFilesInDir(directory: string): Array<string> {
  const entries: Array<fs.Dirent> = fs
    .readdirSync(directory, { withFileTypes: true })
    .sort((a: fs.Dirent, b: fs.Dirent) => {
      if (a.name === "mod.rs") {
        return -1;
      }

      if (b.name === "mod.rs") {
        return 1;
      }

      return a.name.localeCompare(b.name);
    });

  const files: Array<string> = [];

  for (const entry of entries) {
    const fullPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...collectRustFilesInDir(fullPath));
    } else if (
      entry.isFile() &&
      entry.name.endsWith(".rs") &&
      !isRustTestFileName(entry.name)
    ) {
      files.push(fullPath);
    }
  }

  return files;
}

/**
 * List the production `.rs` files belonging to a Rust module, whether it lives
 * in a single `<stem>.rs` file, a Rust 2018 `<stem>.rs` + `<stem>/` pair, or a
 * directory module (`<stem>/` or `<stem>/mod.rs`). Excludes unit-test files
 * (`tests.rs`, `*_tests.rs`). Throws if no matching file or directory exists.
 */
export function listRustModuleFiles(modulePath: string): Array<string> {
  if (fs.existsSync(modulePath)) {
    const stats: fs.Stats = fs.statSync(modulePath);

    if (stats.isDirectory()) {
      return collectRustFilesInDir(modulePath);
    }

    if (path.basename(modulePath) === "mod.rs") {
      return collectRustFilesInDir(path.dirname(modulePath));
    }

    const files: Array<string> = [modulePath];

    if (modulePath.endsWith(".rs")) {
      const siblingDir: string = modulePath.slice(0, -3);

      if (fs.existsSync(siblingDir) && fs.statSync(siblingDir).isDirectory()) {
        files.push(...collectRustFilesInDir(siblingDir));
      }
    }

    return files;
  }

  if (modulePath.endsWith(".rs")) {
    const splitDir: string = modulePath.slice(0, -3);

    if (fs.existsSync(splitDir) && fs.statSync(splitDir).isDirectory()) {
      return collectRustFilesInDir(splitDir);
    }
  }

  throw new Error(`Rust module not found: ${modulePath}`);
}

/**
 * Read the combined production source of a Rust module across its root file
 * and all non-test submodule `.rs` files, excluding inline `#[cfg(test)]`
 * test modules.
 */
export function readRustModuleSource(modulePath: string): string {
  return listRustModuleFiles(modulePath)
    .map((filePath: string) => {
      return stripInlineRustTestModules(fs.readFileSync(filePath, "utf8"));
    })
    .join("\n");
}
