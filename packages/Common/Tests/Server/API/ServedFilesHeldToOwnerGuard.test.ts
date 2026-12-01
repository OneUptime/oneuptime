import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * EVERY FILE A ROUTE SERVES IS HELD TO ITS OWNER FIRST.
 *
 * A status page's images, a dashboard's images, a note's attachments and a
 * person's picture are served by routes that read the record and send the
 * file it points at. Writes accept only a record's own files
 * (FileOwnership), but a route must not trust whatever wrote the row: each
 * one checks the owner again as it reads. The image routes (FileAPI) answer
 * by the file alone - an inline image's access token, a public icon's id -
 * and hold it to the people who may see it (FileViewerAccess). This scans
 * every server route that sends a stored file's bytes and requires, for
 * each send:
 *
 *   - Response.sendFileResponse(req, res, file), or
 *     Response.sendCachedFileResponse(req, res, file, ...): `file` is a local
 *     variable set from FileOwnership.keepProjectFile / findProjectAttachment
 *     or FileViewerAccess.findReadableFile / findPublicFile - or from
 *     StatusPageImageCache.getOrRead, whose every read goes through
 *     StatusPageAPI.readStatusPageImage, which holds the file
 *     (FileOwnership.keepProjectFile) before it is kept - or the send sits
 *     inside an `if` that asks FileOwnership.isFileOfProject / isFileOfUser;
 *   - DashboardAPI.getFileAsBase64JSONObject(file): `file` is
 *     FileOwnership.keepProjectFile(...).
 *
 * And it lists every server file that reads a stored file's bytes at all
 * (`file: true` in a select): each must be a known reader that holds the
 * file to its owner (BYTE_READERS), so a new way of handing out a file's
 * bytes cannot appear without saying how it does.
 *
 * A route that is right to serve a file by other means goes in
 * ALLOWED_FILES with its reason; the guard fails when an entry no longer
 * sends a file, so the list cannot outlive the code it excuses.
 */

// packages/Common/Tests/Server/API -> packages/Common.
const COMMON_ROOT: string = path.resolve(__dirname, "..", "..", "..");
// packages/Common -> the repository root.
const REPOSITORY_ROOT: string = path.resolve(COMMON_ROOT, "..", "..");

const SCAN_ROOTS: Array<string> = [
  path.join(REPOSITORY_ROOT, "packages", "Common", "Server"),
  path.join(REPOSITORY_ROOT, "packages", "App", "FeatureSet"),
  path.join(REPOSITORY_ROOT, "ee", "Server"),
];

const ALLOWED_FILES: Record<string, string> = {
  // The definition of sendFileResponse and sendCachedFileResponse itself.
  "packages/Common/Server/Utils/Response.ts": "defines sendFileResponse",
};

// The sends of a stored file's bytes.
const SENDS: ReadonlyArray<string> = [
  "sendFileResponse",
  "sendCachedFileResponse",
];

const HOLDING_CALLS: ReadonlySet<string> = new Set<string>([
  "FileOwnership.keepProjectFile",
  "FileOwnership.findProjectAttachment",
  // The image routes: a public file to anyone, a private one to its project.
  "FileViewerAccess.findReadableFile",
  // The id-based image route: public files only.
  "FileViewerAccess.findPublicFile",
  /*
   * A status page's images, kept in memory: each read through
   * StatusPageAPI.readStatusPageImage, which keeps only a file of the page's
   * own project (FileOwnership.keepProjectFile) - held below.
   */
  "StatusPageImageCache.getOrRead",
  /*
   * A public dashboard's images, kept in memory: each read through
   * DashboardAPI.readDashboardImage, which keeps only a file of the
   * dashboard's own project (FileOwnership.keepProjectFile).
   */
  "DashboardReadCache.getOrReadImage",
]);

/*
 * Every server file that reads a stored file's bytes, and the check it
 * holds them to before they leave it. A file that starts reading bytes
 * fails the guard until it is listed here, with how it is held.
 */
const BYTE_READERS: Record<string, string> = {
  /*
   * The image routes' reads: a file's owners first, its bytes only once the
   * person asking may see it (keepReadableFile), or only a public file's.
   */
  "packages/Common/Server/Utils/File/FileViewerAccess.ts":
    "await this.keepReadableFile(",
  "packages/Common/Server/API/StatusPageAPI.ts":
    "FileOwnership.keepProjectFile",
  "packages/Common/Server/API/DashboardAPI.ts": "FileOwnership.keepProjectFile",
  "packages/Common/Server/API/UserAPI.ts": "FileOwnership.isFileOfUser",
  "packages/Common/Server/Services/FormService.ts":
    "FileOwnership.keepProjectFile",
  "packages/Common/Server/API/AlertInternalNoteAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/IncidentAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/IncidentEpisodePublicNoteAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/IncidentInternalNoteAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/IncidentPublicNoteAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/ScheduledMaintenanceInternalNoteAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/ScheduledMaintenancePublicNoteAPI.ts":
    "FileOwnership.findProjectAttachment",
  "packages/Common/Server/API/StatusPageAnnouncementAPI.ts":
    "FileOwnership.findProjectAttachment",
  /*
   * A packet capture's pcap file, through its download route only: held to
   * the capture's project, after Download Packet Capture and an audit entry.
   */
  "packages/Common/Server/API/PacketCaptureAPI.ts":
    "FileOwnership.keepProjectFile",
  /*
   * A security case's evidence file, through its download route only: read
   * as the person asking, held to the evidence's own project.
   */
  "packages/Common/Server/API/SecurityCaseEvidenceAPI.ts":
    "FileOwnership.findProjectAttachment",
  /*
   * The bytes of a file added as evidence, read once to record their SHA-256
   * - the file must be of the case's own project, and its bytes never leave.
   */
  "packages/Common/Server/Services/SecurityCaseEvidenceService.ts":
    "FileOwnership.isFileOfProject",
  /*
   * A file a record's File or Multiple files custom field holds, through
   * its download route only: the record read as the person asking, the
   * file one its file fields hold, held to the record's own project.
   */
  "packages/Common/Server/API/CustomFieldFileAPI.ts":
    "FileOwnership.keepProjectFile",
  /*
   * A status page's logo, read just before an email that shows it is sent,
   * to go inside that email (EmailCarriedLogos): as its logo route serves
   * it - a page that is not archived, a file of the page's own project.
   */
  "packages/Common/Server/Utils/StatusPage/StatusPageCarriedLogo.ts":
    "FileOwnership.keepProjectFile",
};

// A select of a stored file's bytes: `file: true`.
const BYTES_SELECT: RegExp = /\bfile:\s*true\b/;

const HOLDING_CONDITIONS: Array<string> = [
  "FileOwnership.isFileOfProject(",
  "FileOwnership.isFileOfUser(",
];

function listSourceFiles(directory: string): Array<string> {
  if (!fs.existsSync(directory)) {
    return [];
  }

  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (
      entry.name === "node_modules" ||
      entry.name === "build" ||
      entry.name === "dist" ||
      entry.name === "Tests"
    ) {
      continue;
    }

    const entryPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...listSourceFiles(entryPath));
    } else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".d.ts")) {
      files.push(entryPath);
    }
  }

  return files;
}

function toRelativePath(file: string): string {
  return path.relative(REPOSITORY_ROOT, file).split(path.sep).join("/");
}

function calleeText(call: ts.CallExpression, source: ts.SourceFile): string {
  return call.expression.getText(source);
}

function unwrap(expression: ts.Expression): ts.Expression {
  let current: ts.Expression = expression;

  while (
    ts.isAwaitExpression(current) ||
    ts.isParenthesizedExpression(current) ||
    ts.isAsExpression(current) ||
    ts.isNonNullExpression(current)
  ) {
    current = current.expression;
  }

  return current;
}

// Whether an expression is a call that holds a file to its owner.
function isHoldingCall(
  expression: ts.Expression | undefined,
  source: ts.SourceFile,
): boolean {
  if (!expression) {
    return false;
  }

  const unwrapped: ts.Expression = unwrap(expression);

  return (
    ts.isCallExpression(unwrapped) &&
    HOLDING_CALLS.has(calleeText(unwrapped, source))
  );
}

// The function a node is written in.
function enclosingFunction(node: ts.Node): ts.Node {
  let current: ts.Node | undefined = node.parent;

  while (current) {
    if (
      ts.isFunctionDeclaration(current) ||
      ts.isFunctionExpression(current) ||
      ts.isArrowFunction(current) ||
      ts.isMethodDeclaration(current)
    ) {
      return current;
    }

    current = current.parent;
  }

  return node.getSourceFile();
}

// Whether `name` is declared in `scope` from a call that holds it to its owner.
function isDeclaredFromHoldingCall(
  name: string,
  scope: ts.Node,
  source: ts.SourceFile,
): boolean {
  let found: boolean = false;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === name &&
      isHoldingCall(node.initializer, source)
    ) {
      found = true;
    }

    ts.forEachChild(node, visit);
  };

  visit(scope);

  return found;
}

// Whether a node sits in an `if` whose condition holds a file to its owner.
function isInsideHoldingCondition(
  node: ts.Node,
  source: ts.SourceFile,
): boolean {
  let current: ts.Node | undefined = node.parent;

  while (current) {
    if (ts.isIfStatement(current)) {
      const condition: string = current.expression.getText(source);

      if (
        HOLDING_CONDITIONS.some((call: string): boolean => {
          return condition.includes(call);
        })
      ) {
        return true;
      }
    }

    current = current.parent;
  }

  return false;
}

interface ServedFile {
  file: string;
  line: number;
  send: string;
  held: boolean;
}

function servedFilesOf(file: string): Array<ServedFile> {
  const text: string = fs.readFileSync(file, "utf8");

  if (
    !SENDS.some((send: string): boolean => {
      return text.includes(`${send}(`);
    }) &&
    !text.includes("getFileAsBase64JSONObject(")
  ) {
    return [];
  }

  const source: ts.SourceFile = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );

  const served: Array<ServedFile> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isCallExpression(node)) {
      const callee: string = calleeText(node, source);
      const line: number =
        source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;

      if (
        SENDS.some((send: string): boolean => {
          return callee.endsWith(`.${send}`);
        }) &&
        node.arguments.length >= 3
      ) {
        const argument: ts.Expression = unwrap(node.arguments[2]!);

        const held: boolean =
          (ts.isIdentifier(argument) &&
            isDeclaredFromHoldingCall(
              argument.text,
              enclosingFunction(node),
              source,
            )) ||
          isInsideHoldingCondition(node, source);

        served.push({
          file: toRelativePath(file),
          line: line,
          send: node.getText(source).replace(/\s+/g, " "),
          held: held,
        });
      }

      if (
        callee.endsWith("getFileAsBase64JSONObject") &&
        node.arguments.length === 1
      ) {
        served.push({
          file: toRelativePath(file),
          line: line,
          send: node.getText(source).replace(/\s+/g, " "),
          held: isHoldingCall(node.arguments[0], source),
        });
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return served;
}

const SERVED: Array<ServedFile> = SCAN_ROOTS.flatMap(
  (root: string): Array<string> => {
    return listSourceFiles(root);
  },
)
  .filter((file: string): boolean => {
    return !ALLOWED_FILES[toRelativePath(file)];
  })
  .flatMap(servedFilesOf);

describe("every file a route serves is held to its owner first", () => {
  test("finds the routes that serve a record's files", () => {
    const files: Array<string> = Array.from(
      new Set(
        SERVED.map((served: ServedFile): string => {
          return served.file;
        }),
      ),
    ).sort();

    expect(files).toEqual(
      expect.arrayContaining([
        "packages/Common/Server/API/AlertInternalNoteAPI.ts",
        "packages/Common/Server/API/DashboardAPI.ts",
        "packages/Common/Server/API/FileAPI.ts",
        "packages/Common/Server/API/IncidentAPI.ts",
        "packages/Common/Server/API/IncidentEpisodePublicNoteAPI.ts",
        "packages/Common/Server/API/IncidentInternalNoteAPI.ts",
        "packages/Common/Server/API/IncidentPublicNoteAPI.ts",
        "packages/Common/Server/API/ScheduledMaintenanceInternalNoteAPI.ts",
        "packages/Common/Server/API/ScheduledMaintenancePublicNoteAPI.ts",
        "packages/Common/Server/API/StatusPageAPI.ts",
        "packages/Common/Server/API/StatusPageAnnouncementAPI.ts",
        "packages/Common/Server/API/UserAPI.ts",
      ]),
    );

    /*
     * The status page's four images (the logo, its dark theme logo, the
     * cover image and the favicon), all through one send of the image kept
     * in memory (serveStatusPageImage), and five attachment routes.
     */
    expect(
      SERVED.filter((served: ServedFile): boolean => {
        return served.file === "packages/Common/Server/API/StatusPageAPI.ts";
      }).length,
    ).toBe(6);

    // The access-token image route and the id-based one.
    expect(
      SERVED.filter((served: ServedFile): boolean => {
        return served.file === "packages/Common/Server/API/FileAPI.ts";
      }).length,
    ).toBe(2);
  });

  test("the image routes hold every file they send to the people who may see it", () => {
    const sends: Array<ServedFile> = SERVED.filter(
      (served: ServedFile): boolean => {
        return served.file === "packages/Common/Server/API/FileAPI.ts";
      },
    );

    expect(sends.length).toBe(2);

    for (const send of sends) {
      expect({ send: send.send, held: send.held }).toEqual({
        send: send.send,
        held: true,
      });
    }
  });

  test("every server file that reads a stored file's bytes is a known reader that holds them to their owner", () => {
    const readers: Array<string> = SCAN_ROOTS.flatMap(
      (root: string): Array<string> => {
        return listSourceFiles(root);
      },
    )
      .filter((file: string): boolean => {
        /*
         * Server code only: a frontend's src/ runs in the browser, on what
         * the API already handed it.
         */
        return (
          !toRelativePath(file).includes("/src/") &&
          BYTES_SELECT.test(fs.readFileSync(file, "utf8"))
        );
      })
      .map(toRelativePath)
      .sort();

    expect(readers).toEqual(Object.keys(BYTE_READERS).sort());

    for (const [reader, holdingCheck] of Object.entries(BYTE_READERS)) {
      const text: string = fs.readFileSync(
        path.join(REPOSITORY_ROOT, reader),
        "utf8",
      );

      expect({ reader, holds: text.includes(holdingCheck) }).toEqual({
        reader,
        holds: true,
      });
    }
  });

  test("a status page's images are kept in memory only as readStatusPageImage holds them", () => {
    const text: string = fs.readFileSync(
      path.join(REPOSITORY_ROOT, "packages/Common/Server/API/StatusPageAPI.ts"),
      "utf8",
    );

    // Every fill of the image cache reads through readStatusPageImage...
    const fills: Array<string> = text.split("StatusPageImageCache.getOrRead(");
    expect(fills.length).toBeGreaterThan(1);

    for (const fill of fills.slice(1)) {
      const call: string = fill.slice(0, fill.indexOf("});"));
      expect(call).toContain("StatusPageAPI.readStatusPageImage(");
    }

    // ...which keeps only a file of the page's own project.
    const reader: string = text.slice(
      text.indexOf("public static async readStatusPageImage("),
    );
    const body: string = reader.slice(0, reader.indexOf("\n  }\n"));

    expect(body).toContain("FileOwnership.keepProjectFile(");
    expect(body).toContain("isArchived: false");
  });

  test("each send serves a file held to its owner", () => {
    expect(
      SERVED.filter((served: ServedFile): boolean => {
        return !served.held;
      }),
    ).toEqual([]);
  });

  test("every allowed file still sends a file", () => {
    for (const allowed of Object.keys(ALLOWED_FILES)) {
      const text: string = fs.readFileSync(
        path.join(REPOSITORY_ROOT, allowed),
        "utf8",
      );

      expect({
        allowed,
        sendsFiles: SENDS.every((send: string): boolean => {
          return text.includes(`${send}(`);
        }),
      }).toEqual({ allowed, sendsFiles: true });
    }
  });
});
