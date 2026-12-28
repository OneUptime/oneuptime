import { ResolvedStackFrame } from "Common/Types/Telemetry/SourceMap";
import {
  FrameDisplayLocation,
  getFrameDisplayLocation,
} from "./SourceMapFrames";
import {
  StackTraceLineMatch,
  endsWithFileLocation,
  hasPythonTracebackHeaderLine,
  readAtFrameLine,
  readCallWithLocation,
  readGoModulePath,
} from "./StackTraceLineText";

/*
 * Pure helpers for StackFrameViewer: which frames to show for a view mode,
 * where the crash most likely happened, and how to read a raw stack trace
 * line. Kept out of the component so they can be unit tested.
 */

export enum StackTraceViewMode {
  // App frames shown, consecutive library frames folded into one row.
  Smart = "smart",
  AppOnly = "app",
  All = "all",
}

export interface StackTraceFrameItem {
  kind: "frame";
  frame: ResolvedStackFrame;
  originalIndex: number;
  isTopAppFrame: boolean;
}

export interface StackTraceLibraryGroupItem {
  kind: "collapsed-lib";
  frames: Array<{ frame: ResolvedStackFrame; originalIndex: number }>;
  // Index of the group's first frame; identifies the group when expanded.
  startIndex: number;
  // Shortened directory shared by the first and last frame, or "".
  commonPackage: string;
}

export type StackTraceDisplayItem =
  | StackTraceFrameItem
  | StackTraceLibraryGroupItem;

/*
 * Python prints a traceback entry point first ("most recent call last") and
 * the parser stores its frames in that order, while V8, Java, .NET, Go and
 * Ruby print the crash point first.
 */
export function isOutermostFirstStackTrace(
  stackTrace: string | undefined,
): boolean {
  // A line of it reads "Traceback (most recent call last):" (StackTraceLineText).
  return hasPythonTracebackHeaderLine(stackTrace || "");
}

/*
 * Everything else in the viewer reads frames innermost first (index 0 is
 * where the exception was raised), so an outermost-first trace is turned
 * around before it is used.
 */
export function orderFramesInnermostFirst<T>(
  frames: ReadonlyArray<T>,
  stackTrace: string | undefined,
): Array<T> {
  return isOutermostFirstStackTrace(stackTrace)
    ? [...frames].reverse()
    : [...frames];
}

// The topmost frame in application code: the most likely crash point.
export function getTopAppFrameIndex(
  frames: ReadonlyArray<ResolvedStackFrame>,
): number {
  return frames.findIndex((frame: ResolvedStackFrame): boolean => {
    return frame.inApp;
  });
}

// ".../services/inventory.ts" style: the last three path segments.
export function shortenFramePath(fullPath: string | undefined): string {
  if (!fullPath) {
    return "";
  }

  const parts: Array<string> = fullPath.split("/");

  if (parts.length <= 3) {
    return fullPath;
  }

  return ".../" + parts.slice(-3).join("/");
}

export interface FrameLocationParts {
  // Prefix up to and including the last path separator, e.g. ".../services/".
  directory: string;
  // Basename, e.g. "inventory.ts" or "<anonymous>".
  fileName: string;
  // Line and optional column suffix, e.g. ":212:17" or ":41" or "".
  coordinates: string;
}

/*
 * Split a file path into its directory (including trailing separator) and
 * basename so UI views can emphasize the file name while keeping the full
 * concatenation lossless (directory + fileName === filePath).
 */
export function splitFilePath(filePath: string | undefined): {
  directory: string;
  fileName: string;
} {
  if (!filePath) {
    return { directory: "", fileName: "" };
  }

  const lastForwardSlash: number = filePath.lastIndexOf("/");
  const lastBackSlash: number = filePath.lastIndexOf("\\");
  const splitIndex: number = Math.max(lastForwardSlash, lastBackSlash);

  if (splitIndex < 0 || splitIndex === filePath.length - 1) {
    return { directory: "", fileName: filePath };
  }

  return {
    directory: filePath.slice(0, splitIndex + 1),
    fileName: filePath.slice(splitIndex + 1),
  };
}

export function splitFrameLocation(
  location: FrameDisplayLocation,
  options: { shorten: boolean },
): FrameLocationParts {
  const path: string = options.shorten
    ? shortenFramePath(location.fileName)
    : location.fileName || "";

  if (!path) {
    return { directory: "", fileName: "", coordinates: "" };
  }

  const { directory, fileName } = splitFilePath(path);
  const coordinates: string =
    location.lineNumber && location.lineNumber > 0
      ? `:${location.lineNumber}${
          location.columnNumber ? `:${location.columnNumber}` : ""
        }`
      : "";

  return { directory, fileName, coordinates };
}

export function formatFrameLocation(
  location: FrameDisplayLocation,
  options: { shorten: boolean },
): string {
  const parts: FrameLocationParts = splitFrameLocation(location, options);

  return `${parts.directory}${parts.fileName}${parts.coordinates}`;
}

function getCommonPackage(
  frames: Array<{ frame: ResolvedStackFrame; originalIndex: number }>,
): string {
  const first: ResolvedStackFrame | undefined = frames[0]?.frame;
  const last: ResolvedStackFrame | undefined = frames[frames.length - 1]?.frame;

  const directoryOf: (fileName: string | undefined) => string = (
    fileName: string | undefined,
  ): string => {
    return fileName ? fileName.split("/").slice(0, -1).join("/") : "";
  };

  const firstDirectory: string = directoryOf(first?.fileName);

  return firstDirectory && firstDirectory === directoryOf(last?.fileName)
    ? shortenFramePath(firstDirectory)
    : "";
}

export interface BuildStackTraceDisplayItemsArgs {
  frames: ReadonlyArray<ResolvedStackFrame>;
  viewMode: StackTraceViewMode;
  // startIndex of every library group the user unfolded.
  expandedLibGroups: ReadonlySet<number>;
}

export function buildStackTraceDisplayItems(
  args: BuildStackTraceDisplayItemsArgs,
): Array<StackTraceDisplayItem> {
  const topAppFrameIndex: number = getTopAppFrameIndex(args.frames);

  const toFrameItem: (
    frame: ResolvedStackFrame,
    index: number,
  ) => StackTraceFrameItem = (
    frame: ResolvedStackFrame,
    index: number,
  ): StackTraceFrameItem => {
    return {
      kind: "frame",
      frame,
      originalIndex: index,
      isTopAppFrame: index === topAppFrameIndex,
    };
  };

  if (args.viewMode === StackTraceViewMode.All) {
    return args.frames.map(toFrameItem);
  }

  if (args.viewMode === StackTraceViewMode.AppOnly) {
    const items: Array<StackTraceDisplayItem> = [];

    args.frames.forEach((frame: ResolvedStackFrame, index: number): void => {
      if (frame.inApp) {
        items.push(toFrameItem(frame, index));
      }
    });

    return items;
  }

  const items: Array<StackTraceDisplayItem> = [];
  let group: Array<{ frame: ResolvedStackFrame; originalIndex: number }> = [];
  let groupStartIndex: number = 0;

  const flushGroup: () => void = (): void => {
    if (group.length === 0) {
      return;
    }

    // A lone library frame is not worth a fold; an unfolded group stays open.
    if (group.length === 1 || args.expandedLibGroups.has(groupStartIndex)) {
      for (const entry of group) {
        items.push(toFrameItem(entry.frame, entry.originalIndex));
      }
    } else {
      items.push({
        kind: "collapsed-lib",
        frames: [...group],
        startIndex: groupStartIndex,
        commonPackage: getCommonPackage(group),
      });
    }

    group = [];
  };

  args.frames.forEach((frame: ResolvedStackFrame, index: number): void => {
    if (frame.inApp) {
      flushGroup();
      items.push(toFrameItem(frame, index));
      return;
    }

    if (group.length === 0) {
      groupStartIndex = index;
    }

    group.push({ frame, originalIndex: index });
  });

  flushGroup();

  return items;
}

export enum StackTraceFrameOrder {
  // The crash point first, as runtimes print V8 / Java / .NET traces.
  NewestFirst = "newest",
  // The entry point first, as Python prints its tracebacks.
  OldestFirst = "oldest",
}

export function orderStackTraceDisplayItems(
  items: ReadonlyArray<StackTraceDisplayItem>,
  order: StackTraceFrameOrder,
): Array<StackTraceDisplayItem> {
  return order === StackTraceFrameOrder.OldestFirst
    ? [...items].reverse()
    : [...items];
}

// Every frame number currently on screen (folded library frames excluded).
export function getVisibleFrameIndexes(
  items: ReadonlyArray<StackTraceDisplayItem>,
): Array<number> {
  const indexes: Array<number> = [];

  for (const item of items) {
    if (item.kind === "frame") {
      indexes.push(item.originalIndex);
    }
  }

  return indexes;
}

const NODE_MODULES_PACKAGE_PATTERN: RegExp =
  /node_modules[/\\]((?:@[^/\\]+[/\\])?[^/\\]+)/g;
const SITE_PACKAGES_PATTERN: RegExp =
  /(?:site-packages|dist-packages)[/\\]([^/\\]+)/;

/*
 * The third-party package a library frame belongs to, for a badge that says
 * "express" instead of just "Library". The innermost node_modules wins, so a
 * dependency's own dependency is named rather than its parent.
 */
export function getFramePackageName(
  fileName: string | undefined,
): string | null {
  const path: string = (fileName || "").trim();

  if (!path) {
    return null;
  }

  if (path.startsWith("node:")) {
    return "node";
  }

  let innermostPackage: string | null = null;
  const nodeModulesPattern: RegExp = new RegExp(NODE_MODULES_PACKAGE_PATTERN);
  let match: RegExpExecArray | null = nodeModulesPattern.exec(path);

  while (match) {
    innermostPackage = match[1]!.replace(/\\/g, "/");
    match = nodeModulesPattern.exec(path);
  }

  if (innermostPackage) {
    return innermostPackage;
  }

  const sitePackages: RegExpMatchArray | null = path.match(
    SITE_PACKAGES_PATTERN,
  );

  if (sitePackages) {
    return sitePackages[1]!.replace(/\.py$/, "");
  }

  // "/pkg/mod/<module>@v1.2.3" (StackTraceLineText).
  const goModule: StackTraceLineMatch | null = readGoModulePath(path);

  if (goModule) {
    return goModule[1]!.replace(/\\/g, "/");
  }

  return null;
}

// "ValueError: bad sku", "requests.exceptions.HTTPError", "KeyboardInterrupt"
const PYTHON_EXCEPTION_LINE_PATTERN: RegExp = /^[A-Za-z_][\w.]*(?::.*)?$/;
const INDENTED_LINE_PATTERN: RegExp = /^\s/;

function isPythonExceptionLine(line: string): boolean {
  return (
    !INDENTED_LINE_PATTERN.test(line) &&
    !hasPythonTracebackHeaderLine(line) &&
    PYTHON_EXCEPTION_LINE_PATTERN.test(line.trimEnd())
  );
}

/*
 * The "Type: message" line of a trace, for the frames view — which otherwise
 * shows where it happened but not what happened. Most runtimes print it
 * first; Python prints it last, after the frames, below a fixed
 * "Traceback (most recent call last):" header.
 */
export function getStackTraceHeadline(
  stackTrace: string | undefined,
): string | null {
  const lines: Array<string> = (stackTrace || "")
    .split("\n")
    .map((line: string) => {
      return line.replace(/\r$/, "");
    });

  if (isOutermostFirstStackTrace(stackTrace)) {
    for (let index: number = lines.length - 1; index >= 0; index--) {
      const line: string = lines[index]!;

      if (!line.trim()) {
        continue;
      }

      // Frames and their source lines are indented: the message is below them.
      if (INDENTED_LINE_PATTERN.test(line)) {
        return null;
      }

      if (isPythonExceptionLine(line)) {
        return line.trim();
      }
    }

    return null;
  }

  for (const line of lines) {
    const trimmed: string = line.trim();

    if (!trimmed) {
      continue;
    }

    return readAtFrameLine(line) ? null : trimmed;
  }

  return null;
}

export type RawStackTraceLineKind = "message" | "frame" | "other";

export interface RawStackTraceLine {
  lineNumber: number;
  kind: RawStackTraceLineKind;
  text: string;
  /*
   * For frame lines, the text cut into pieces that join back into it exactly:
   * prefix + functionName + separator + location + suffix === text.
   */
  prefix: string;
  functionName: string;
  separator: string;
  location: string;
  suffix: string;
}

const CAUSED_BY_PATTERN: RegExp = /^\s*(Caused by|Suppressed):/;

/*
 * Split a raw stack trace into lines the viewer can colour without changing
 * a character: the exception message (the first line and every "Caused by:"
 * line, or for Python the exception lines after the frames), "at" frames cut
 * into function and location (V8, Java and .NET all use that shape), and
 * everything else as is (Python, Go, Ruby frames).
 */
export function parseRawStackTraceLines(
  stackTrace: string | undefined,
): Array<RawStackTraceLine> {
  const lines: Array<string> = (stackTrace || "").split("\n");
  const isPython: boolean = isOutermostFirstStackTrace(stackTrace);

  return lines.map((rawLine: string, index: number): RawStackTraceLine => {
    const text: string = rawLine.replace(/\r$/, "");
    const base: RawStackTraceLine = {
      lineNumber: index + 1,
      kind: "other",
      text,
      prefix: "",
      functionName: "",
      separator: "",
      location: "",
      suffix: "",
    };

    if (isPython) {
      return text.trim() && isPythonExceptionLine(text)
        ? { ...base, kind: "message" }
        : base;
    }

    /*
     * "at", the call and its location (StackTraceLineText): a trace is
     * whatever an application sent, so each of its lines is read once.
     */
    const atMatch: StackTraceLineMatch | null = readAtFrameLine(text);

    if (atMatch) {
      const rest: string = atMatch[2] || "";
      const call: string = rest.trimEnd();
      const trailing: string = rest.slice(call.length);
      const callMatch: StackTraceLineMatch | null = readCallWithLocation(call);

      if (callMatch && callMatch[1]) {
        return {
          ...base,
          kind: "frame",
          prefix: atMatch[1] || "",
          functionName: callMatch[1],
          separator: callMatch[2] || "",
          location: callMatch[3] || "",
          suffix: (callMatch[4] || "") + trailing,
        };
      }

      if (endsWithFileLocation(call)) {
        return {
          ...base,
          kind: "frame",
          prefix: atMatch[1] || "",
          location: call,
          suffix: trailing,
        };
      }

      return {
        ...base,
        kind: "frame",
        prefix: atMatch[1] || "",
        functionName: call,
        suffix: trailing,
      };
    }

    if (
      (index === 0 && text.trim().length > 0) ||
      CAUSED_BY_PATTERN.test(text)
    ) {
      return { ...base, kind: "message" };
    }

    return base;
  });
}

export interface StackTraceCallerFrame {
  frame: ResolvedStackFrame;
  originalIndex: number;
}

/*
 * Where the exception happened, for the Overview's Where it happened card:
 * the frame it was most likely raised from and the few frames that called
 * it, out of frames already ordered innermost first.
 */
export interface StackTraceCrashPoint {
  frame: ResolvedStackFrame;
  originalIndex: number;
  // The frame is in the application's own code (the usual case).
  isInApp: boolean;
  /*
   * The frames that called it, nearest first: of the application's own
   * code when the crash point is, of any code when no frame is.
   */
  callers: Array<StackTraceCallerFrame>;
  /*
   * Matching callers beyond the initial maxCallers cap, nearest first, so
   * the card can let the engineer expand the rest of the call chain inline.
   */
  extraCallers: Array<StackTraceCallerFrame>;
  frameCount: number;
  appFrameCount: number;
}

export function getStackTraceCrashPoint(
  frames: ReadonlyArray<ResolvedStackFrame>,
  maxCallers: number,
): StackTraceCrashPoint | null {
  if (frames.length === 0) {
    return null;
  }

  const topAppFrameIndex: number = getTopAppFrameIndex(frames);
  const isInApp: boolean = topAppFrameIndex >= 0;
  const crashIndex: number = isInApp ? topAppFrameIndex : 0;
  const callers: Array<StackTraceCallerFrame> = [];
  const extraCallers: Array<StackTraceCallerFrame> = [];

  for (let index: number = crashIndex + 1; index < frames.length; index++) {
    const frame: ResolvedStackFrame = frames[index]!;

    if (!isInApp || frame.inApp) {
      const entry: StackTraceCallerFrame = { frame, originalIndex: index };
      if (callers.length < maxCallers) {
        callers.push(entry);
      } else {
        extraCallers.push(entry);
      }
    }
  }

  return {
    frame: frames[crashIndex]!,
    originalIndex: crashIndex,
    isInApp,
    callers,
    extraCallers,
    frameCount: frames.length,
    appFrameCount: frames.filter((frame: ResolvedStackFrame): boolean => {
      return frame.inApp;
    }).length,
  };
}

export interface RawStackTraceExcerpt {
  lines: Array<string>;
  // Lines of the trace not in the excerpt.
  hiddenLineCount: number;
}

/*
 * The part of a stack trace without structured frames worth reading first:
 * its first lines, where V8, Java, .NET, Go and Ruby print the message and
 * the crash point - or, for a Python traceback, which prints them last, its
 * last lines. Blank lines are left out.
 */
export function getRawStackTraceExcerpt(
  stackTrace: string | undefined,
  maxLines: number,
): RawStackTraceExcerpt {
  const lines: Array<string> = (stackTrace || "")
    .split("\n")
    .map((line: string): string => {
      return line.replace(/\r$/, "");
    })
    .filter((line: string): boolean => {
      return line.trim().length > 0;
    });

  if (lines.length <= maxLines) {
    return { lines, hiddenLineCount: 0 };
  }

  return {
    lines: isOutermostFirstStackTrace(stackTrace)
      ? lines.slice(lines.length - maxLines)
      : lines.slice(0, maxLines),
    hiddenLineCount: lines.length - maxLines,
  };
}

/**
 * Format a stack trace with source-map-resolved locations so "Copy stack trace"
 * hands the engineer original file paths, line/column numbers and function names
 * instead of minified bundle offsets.
 */
export function formatResolvedStackTrace(data: {
  headline: string | null;
  frames: ReadonlyArray<ResolvedStackFrame>;
}): string {
  const lines: Array<string> = [];

  if (data.headline) {
    lines.push(data.headline);
  }

  for (const frame of data.frames) {
    const displayLocation: FrameDisplayLocation =
      getFrameDisplayLocation(frame);
    const functionName: string = displayLocation.functionName || "<anonymous>";
    const formattedLocation: string = formatFrameLocation(displayLocation, {
      shorten: false,
    });
    lines.push(
      formattedLocation
        ? `    at ${functionName} (${formattedLocation})`
        : `    at ${functionName}`,
    );
  }

  return lines.join("\n");
}

export type SourceCodeTokenKind =
  | "keyword"
  | "string"
  | "comment"
  | "number"
  | "plain";

export interface SourceCodeToken {
  kind: SourceCodeTokenKind;
  text: string;
}

const SOURCE_KEYWORDS: ReadonlySet<string> = new Set<string>([
  "as",
  "async",
  "await",
  "break",
  "case",
  "catch",
  "class",
  "const",
  "continue",
  "def",
  "default",
  "defer",
  "delete",
  "do",
  "elif",
  "else",
  "enum",
  "except",
  "export",
  "extends",
  "false",
  "False",
  "finally",
  "fn",
  "for",
  "from",
  "func",
  "function",
  "go",
  "if",
  "implements",
  "import",
  "in",
  "instanceof",
  "interface",
  "is",
  "lambda",
  "let",
  "match",
  "new",
  "nil",
  "None",
  "not",
  "null",
  "or",
  "package",
  "pass",
  "private",
  "protected",
  "pub",
  "public",
  "raise",
  "readonly",
  "return",
  "self",
  "static",
  "struct",
  "super",
  "switch",
  "this",
  "throw",
  "throws",
  "true",
  "True",
  "try",
  "type",
  "typeof",
  "undefined",
  "var",
  "void",
  "while",
  "with",
  "yield",
]);

function isWordStart(char: string): boolean {
  return (
    (char >= "a" && char <= "z") ||
    (char >= "A" && char <= "Z") ||
    char === "_" ||
    char === "$"
  );
}

function isWordPart(char: string): boolean {
  return isWordStart(char) || (char >= "0" && char <= "9");
}

function isDigit(char: string): boolean {
  return char >= "0" && char <= "9";
}

function isHexDigit(char: string): boolean {
  return (
    isDigit(char) ||
    (char >= "a" && char <= "f") ||
    (char >= "A" && char <= "F")
  );
}

/**
 * Lightweight, lossless single-pass tokenizer for SourceSnippetBlock.
 * Always concatenates back to the exact input line.
 */
const WHITESPACE_CHAR_PATTERN: RegExp = /\s/;

export function tokenizeSourceLine(line: string): Array<SourceCodeToken> {
  const tokens: Array<SourceCodeToken> = [];
  const length: number = line.length;
  let index: number = 0;

  const pushToken: (kind: SourceCodeTokenKind, text: string) => void = (
    kind: SourceCodeTokenKind,
    text: string,
  ): void => {
    if (!text) {
      return;
    }
    const previous: SourceCodeToken | undefined = tokens[tokens.length - 1];
    if (previous && previous.kind === kind) {
      previous.text += text;
      return;
    }
    tokens.push({ kind, text });
  };

  while (index < length) {
    const ch: string = line[index]!;
    const next: string = index + 1 < length ? line[index + 1]! : "";

    // Line comments: "//..." or "#..." (at start or after whitespace)
    if (
      (ch === "/" && next === "/") ||
      (ch === "#" &&
        (index === 0 || WHITESPACE_CHAR_PATTERN.test(line[index - 1]!)))
    ) {
      pushToken("comment", line.slice(index));
      break;
    }

    // Inline block comment: "/* ... */" (or unclosed to end of line)
    if (ch === "/" && next === "*") {
      const endIndex: number = line.indexOf("*/", index + 2);
      if (endIndex === -1) {
        pushToken("comment", line.slice(index));
        break;
      }
      pushToken("comment", line.slice(index, endIndex + 2));
      index = endIndex + 2;
      continue;
    }

    // String literals: '...', "...", `...`
    if (ch === '"' || ch === "'" || ch === "`") {
      const quote: string = ch;
      let end: number = index + 1;
      while (end < length) {
        if (line[end] === "\\" && end + 1 < length) {
          end += 2;
          continue;
        }
        if (line[end] === quote) {
          end += 1;
          break;
        }
        end += 1;
      }
      pushToken("string", line.slice(index, end));
      index = end;
      continue;
    }

    // Numeric literals (not part of an identifier)
    if (isDigit(ch) && (index === 0 || !isWordPart(line[index - 1]!))) {
      let end: number = index + 1;
      if (ch === "0" && (next === "x" || next === "X")) {
        end = index + 2;
        while (end < length && (isHexDigit(line[end]!) || line[end] === "_")) {
          end += 1;
        }
      } else {
        while (end < length && (isDigit(line[end]!) || line[end] === "_")) {
          end += 1;
        }
        if (
          end < length &&
          line[end] === "." &&
          end + 1 < length &&
          isDigit(line[end + 1]!)
        ) {
          end += 2;
          while (end < length && (isDigit(line[end]!) || line[end] === "_")) {
            end += 1;
          }
        }
      }
      pushToken("number", line.slice(index, end));
      index = end;
      continue;
    }

    // Identifiers and keywords
    if (isWordStart(ch)) {
      let end: number = index + 1;
      while (end < length && isWordPart(line[end]!)) {
        end += 1;
      }
      const word: string = line.slice(index, end);
      pushToken(SOURCE_KEYWORDS.has(word) ? "keyword" : "plain", word);
      index = end;
      continue;
    }

    pushToken("plain", ch);
    index += 1;
  }

  return tokens;
}
