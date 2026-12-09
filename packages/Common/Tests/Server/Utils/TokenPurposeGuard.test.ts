import { listProductFiles } from "../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../Helpers/TagStripScan";
import JsonWebTokenPurpose from "../../../Types/JsonWebTokenPurpose";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * A TOKEN THAT NAMES A PERSON IS READ ONLY AS WHAT IT SAYS IT IS.
 *
 * Every token OneUptime signs is signed with the same key (TokenSigningKey),
 * so the signature says only that this server made it. A session, an SSO
 * sign-in and a status page private user's session all name a person, and
 * each says which it is in its purpose claim (JsonWebTokenPurpose). These
 * hold the code to that, across all product code (ee/ too, when it is
 * checked out):
 *
 *   - every JSONWebToken.decode names, in the code, the one kind of token it
 *     reads, and each file reads only the kinds listed below for it - so a
 *     session reader that started taking SSO sign-ins, or a new reader of a
 *     person's token, fails here until it is looked at;
 *   - each kind is signed only where it is made: a session only by
 *     JSONWebToken.signUserLoginToken, an SSO sign-in and a status page's
 *     session only by CookieUtil;
 *   - signUserLoginToken is called only by the sign-ins that make or renew a
 *     UserSession, and by CookieUtil.setUserCookie that they call;
 *   - a browser's sign-out cookies are made only by CookieUtil and read
 *     only at their sign-outs - a dashboard's (UserSessionSignOut) by
 *     POST /logout through JSONWebToken.decodeSessionToSignOut, a status
 *     page's (StatusPageSessionSignOut) by the page's sign-out through
 *     decodeStatusPageSessionToSignOut - and never by decode;
 *   - nothing that signs or reads a token spells a purpose itself;
 *   - every other reader of a token's raw claims is listed with what it
 *     reads, none of which is a person's token;
 *   - what is signed as raw claims (JSONWebToken.signJsonPayload) names no
 *     session and no SSO provider: the session readers still take a token
 *     that names a session and says nothing as an access token an earlier
 *     release signed, and the SSO readers one that names an SSO provider,
 *     so only JSONWebToken.sign, with a purpose, signs those now.
 *
 * Read from the code by TypeScript's own parser, so a word in a comment is
 * never taken for code.
 */

const JSON_WEB_TOKEN_MODULE: string =
  "packages/Common/Server/Utils/JsonWebToken.ts";
const PURPOSE_MODULE: string = "packages/Common/Types/JsonWebTokenPurpose.ts";
const COOKIE_MODULE: string = "packages/Common/Server/Utils/Cookie.ts";

// Every product file that reads a person's token, and the kinds it reads.
const READERS: Record<string, Array<string>> = {
  "packages/Common/Server/Middleware/UserAuthorization.ts": [
    /*
     * readRequestSession: every API request, both master-admin gates, the
     * Admin Dashboard's page, the image routes and the realtime join.
     */
    "UserSession",
    /*
     * decodeSsoSignIn, for getSsoTokens, getGlobalSsoTokenData and
     * getStatelessValidProjectScopedSsoSignIn (once per request, #12171).
     */
    "SsoSignIn",
  ],
  // Who extended a trial or adjusted a balance, behind the master-admin gate.
  "packages/Common/Server/API/ProjectAPI.ts": ["UserSession"],
  // Who raised or ended a service's log level, behind the master-admin gate (#12835).
  "packages/Common/Server/Middleware/MasterAdminUser.ts": ["UserSession"],
  /*
   * POST /logout: the session a sign-out's own access token names, expired
   * or not, to end it when its refresh token matches none (issue #8592).
   */
  "packages/App/FeatureSet/Identity/API/Authentication.ts": ["UserSession"],
  // findSignedInSession: the page's own sign-in, held to its live session.
  "packages/Common/Server/Services/StatusPageService.ts": ["StatusPageSession"],
};

/*
 * The only reads that take a token after it has expired
 * (JSONWebToken.decode's `{ acceptExpired: true }`), with why. An expired
 * token gets nothing anywhere else.
 */
const EXPIRED_TOKEN_READERS: Record<string, string> = {
  "packages/App/FeatureSet/Identity/API/Authentication.ts":
    "POST /logout ends the session its own access token names when the refresh token it sent matches none: a renewal whose answer was lost rotated it (issue #8592)",
};

// The options a decode may pass: only the expired-token read above.
const ACCEPT_EXPIRED_OPTIONS: string = "{ acceptExpired: true }";

/*
 * The only reads of a browser's sign-out cookies, by the JSONWebToken
 * method that reads each kind, with why: a dashboard's
 * (decodeSessionToSignOut, issue #8638) and a status page's
 * (decodeStatusPageSessionToSignOut, issue #8671). Each names a person's
 * session and holds no address, so JSONWebToken.decode never reads one:
 * each is read for ending that session, at that sign-out, and nowhere
 * else.
 */
const SIGN_OUT_READERS: Record<string, Record<string, string>> = {
  decodeSessionToSignOut: {
    "packages/App/FeatureSet/Identity/API/Authentication.ts":
      "POST /logout ends the session a browser's sign-out cookie names when neither its refresh token nor its access token ends one: a renewal whose answer was lost rotated the one, and the other's cookie had gone (issue #8638)",
  },
  decodeStatusPageSessionToSignOut: {
    "packages/App/FeatureSet/Identity/API/StatusPageAuthentication.ts":
      "POST /status-page-identity-api/logout/<page> ends the session the page's sign-out cookie names when its refresh token matches none: a renewal whose answer was lost rotated it (issue #8671)",
  },
  decodeDashboardPrivateUserSessionToSignOut: {
    "packages/App/FeatureSet/Identity/API/DashboardPrivateUserAuthentication.ts":
      "POST /public-dashboard-api/private-user/logout/<dashboard> ends the session the dashboard's sign-out cookie names when its refresh token matches none: a renewal whose answer was lost rotated it (issue #10250)",
  },
  decodeFormPrivateUserSessionToSignOut: {
    "packages/App/FeatureSet/Identity/API/FormPrivateUserAuthentication.ts":
      "POST /api/form/private-user/logout/<form> ends the session the form's sign-out cookie names when its refresh token matches none: a renewal whose answer was lost rotated it (issue #10249)",
  },
};

/*
 * Where each kind of browser sign-out cookie is made, by the JSONWebToken
 * method that makes it: CookieUtil.setUserCookie and
 * setStatusPagePrivateUserCookie, beside the refresh token of the session
 * every sign-in and renewal hands a browser.
 */
const SIGN_OUT_MINTERS: Record<string, Array<string>> = {
  signSessionSignOutToken: [COOKIE_MODULE],
  signStatusPageSessionSignOutToken: [COOKIE_MODULE],
  // setDashboardPrivateUserCookie (#10250).
  signDashboardPrivateUserSessionSignOutToken: [COOKIE_MODULE],
  // setFormPrivateUserCookie (#10249).
  signFormPrivateUserSessionSignOutToken: [COOKIE_MODULE],
};

// The purposes of those cookies, which JSONWebToken.decode never reads.
const SIGN_OUT_PURPOSES: Array<string> = [
  "UserSessionSignOut",
  "StatusPageSessionSignOut",
  "DashboardPrivateUserSessionSignOut",
  "FormPrivateUserSessionSignOut",
];

// Where each kind of token is signed: the `purpose` handed to JSONWebToken.sign.
const SIGNERS: Record<string, Array<string>> = {
  // signUserLoginToken.
  UserSession: [JSON_WEB_TOKEN_MODULE],
  // getSSOToken and getGlobalSSOToken.
  SsoSignIn: [COOKIE_MODULE],
  // setStatusPagePrivateUserCookie.
  StatusPageSession: [COOKIE_MODULE],
  // signSessionSignOutToken.
  UserSessionSignOut: [JSON_WEB_TOKEN_MODULE],
  // signStatusPageSessionSignOutToken.
  StatusPageSessionSignOut: [JSON_WEB_TOKEN_MODULE],
  /*
   * signDashboardPrivateUserSessionToken and its sign-out's (#10250), which
   * CookieUtil.setDashboardPrivateUserCookie hands a browser.
   */
  DashboardPrivateUserSession: [JSON_WEB_TOKEN_MODULE],
  DashboardPrivateUserSessionSignOut: [JSON_WEB_TOKEN_MODULE],
  // signFormPrivateUserSessionToken and its sign-out's (#10249).
  FormPrivateUserSession: [JSON_WEB_TOKEN_MODULE],
  FormPrivateUserSessionSignOut: [JSON_WEB_TOKEN_MODULE],
};

/*
 * The sign-ins that make a session (UserSessionService.createSession) or
 * renew one (/refresh-token) and hand its access token to a mobile client,
 * and CookieUtil.setUserCookie, which they call for a browser.
 */
const SESSION_MINTERS: Array<string> = [
  "packages/App/FeatureSet/Identity/API/Authentication.ts",
  "packages/App/FeatureSet/Identity/API/GlobalOIDC.ts",
  "packages/App/FeatureSet/Identity/API/GlobalSSO.ts",
  "packages/App/FeatureSet/Identity/API/OIDC.ts",
  "packages/App/FeatureSet/Identity/API/SSO.ts",
  "packages/App/FeatureSet/Identity/Utils/ProviderSignIn.ts",
  COOKIE_MODULE,
];

/*
 * Every other product file that reads a token's raw claims
 * (JSONWebToken.decodeJsonPayload), with what it reads. None takes a
 * person's token: each checks a shape of its own, or reads a token one of
 * the readers above has already taken for what it is.
 */
const RAW_CLAIM_READERS: Record<string, string> = {
  "ee/Server/Identity/Utils/SCIMOAuth.ts":
    "a SCIM connection's OAuth access token, by its own purpose, connection and client secret",
  "packages/App/FeatureSet/Identity/API/GlobalOIDC.ts":
    "the state cookie of a Global OIDC sign-in in flight, matched to the provider's answer",
  "packages/App/FeatureSet/Identity/API/OIDC.ts":
    "the state cookie of a project OIDC sign-in in flight, matched to the provider's answer",
  "packages/App/FeatureSet/Identity/API/StatusPageOIDC.ts":
    "the state cookie of a status page OIDC sign-in in flight, matched to the provider's answer",
  "packages/App/FeatureSet/Identity/API/DashboardOIDC.ts":
    "the state cookie of a dashboard OIDC sign-in in flight, matched to the provider's answer",
  "packages/App/FeatureSet/Identity/API/FormOIDC.ts":
    "the state cookie of a form OIDC sign-in in flight, matched to the provider's answer",
  "packages/App/FeatureSet/Identity/Utils/ProviderSignIn.ts":
    "the state cookie of a Sign in with Microsoft or Continue with Google in flight, matched to the provider's answer",
  "packages/App/FeatureSet/Identity/Utils/ProjectSsoSignInConfirmation.ts":
    "the link a project's SSO emails an address no account uses yet, by its own purpose, kind, project and provider: it names no session, and confirming it signs nobody in",
  "packages/App/FeatureSet/Identity/API/StatusPageAuthentication.ts":
    "a status page's master-password cookie, by its type and status page",
  "packages/Common/Server/Services/StatusPageService.ts":
    "a status page's master-password cookie, by its type and status page",
  "packages/Common/Server/Services/DashboardService.ts":
    "a public dashboard's master-password cookie, by its type and dashboard",
  "packages/Common/Server/Middleware/BearerTokenAuthorization.ts":
    "a reseller's token, held to the reseller in the route",
  "packages/Common/Server/Middleware/NotificationMiddleware.ts":
    "a phone call's keypad answer token",
  "packages/Common/Server/Utils/OnCall/OnCallPageLinkToken.ts":
    "an on-call page link, by its own purpose and notification",
  "packages/Common/Server/Utils/OnCall/CustomChannelActionToken.ts":
    "a custom channel's action link, by its own purpose and notification",
  "packages/Common/Server/Utils/Mcp/McpOAuthSso.ts":
    "the expiry and provider of an SSO sign-in UserMiddleware has already taken as one",
  "packages/Common/Server/Utils/Realtime/RealtimeJoinAccess.ts":
    "the times of an access token readRequestSession has already taken as a session",
};

/*
 * The claims a token signed without a purpose never carries
 * (JSONWebToken.sign refuses them): a session's, and an SSO provider's.
 */
const CLAIMS_SIGNED_ONLY_WITH_A_PURPOSE: Array<string> = [
  "sessionId",
  "ssoProviderType",
  "ssoProviderId",
];

/*
 * Every product file that signs raw claims it builds elsewhere rather than
 * writes out where it signs them, with what they are. None names a session
 * or an SSO provider.
 */
const RAW_CLAIM_SIGNERS_OF_BUILT_CLAIMS: Record<string, string> = {
  // CallService signed these itself until #10025.
  "packages/Common/Server/Utils/OnCall/OnCallKeypadToken.ts":
    "a phone call's keypad answers, the message for each key, with what the token is for and the notification the call was placed for",
};

const CODE_FILE: RegExp = /\.(?:ts|tsx)$/;
const ANY_JSON_WEB_TOKEN_CALL: RegExp = /\bJSONWebToken\.\w+\(/;
const PURPOSE_MEMBER: RegExp = /\bJsonWebTokenPurpose\b/;

// The class, or its module's path, anywhere in a file's text.
const JSON_WEB_TOKEN_MENTION: RegExp = /\bJSONWebToken\b|\bJsonWebToken\b/;

// The JsonWebToken module, as an import names it ("../Utils/JsonWebToken").
const JSON_WEB_TOKEN_MODULE_SPECIFIER: RegExp =
  /(?:^|\/)JsonWebToken(?:\.[jt]s)?$/;

// The name every product file gives the class it imports.
const JSON_WEB_TOKEN_CLASS: string = "JSONWebToken";

const hasEe: boolean = fs.existsSync(path.join(REPOSITORY_DIRECTORY, "ee"));

/*
 * A listed file that should be in this checkout: ee/ only when it is there.
 * The Common Test job removes ee/ before it runs, and the scan then cannot
 * see a listed file under it.
 */
function isCheckedOut(relativePath: string): boolean {
  return hasEe || !relativePath.startsWith("ee/");
}

const PURPOSE_NAMES: Array<string> = Object.keys(JsonWebTokenPurpose);
const PURPOSE_VALUES: Array<string> = Object.values(JsonWebTokenPurpose);

function sourceOf(relativePath: string): ts.SourceFile {
  return ts.createSourceFile(
    path.basename(relativePath),
    fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
    ts.ScriptTarget.Latest,
    true,
    relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
}

function productCodeFiles(): Array<string> {
  return listProductFiles(REPOSITORY_DIRECTORY, ["packages", "ee"]).filter(
    (relativePath: string): boolean => {
      return CODE_FILE.test(relativePath);
    },
  );
}

function rawTextMatches(relativePath: string, pattern: RegExp): boolean {
  return pattern.test(
    fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
  );
}

function visit(node: ts.Node, onNode: (node: ts.Node) => void): void {
  onNode(node);
  ts.forEachChild(node, (child: ts.Node): void => {
    visit(child, onNode);
  });
}

// `JSONWebToken.<method>(...)`.
function isJsonWebTokenCall(node: ts.Node, method: string): boolean {
  return (
    ts.isCallExpression(node) &&
    ts.isPropertyAccessExpression(node.expression) &&
    ts.isIdentifier(node.expression.expression) &&
    node.expression.expression.text === "JSONWebToken" &&
    node.expression.name.text === method
  );
}

// `JsonWebTokenPurpose.<Member>`, or null.
function purposeMemberOf(node: ts.Node | undefined): string | null {
  if (
    node &&
    ts.isPropertyAccessExpression(node) &&
    ts.isIdentifier(node.expression) &&
    node.expression.text === "JsonWebTokenPurpose"
  ) {
    return node.name.text;
  }

  return null;
}

interface PurposeUse {
  file: string;
  line: number;
  purpose: string;
  how: "reads" | "signs" | "elsewhere";
}

interface DecodeCall {
  file: string;
  line: number;
  argumentCount: number;
  purpose: string | null;
  // The options it passes, as written: "{ acceptExpired: true }", or null for none.
  options: string | null;
}

interface RawClaimSigning {
  file: string;
  line: number;
  // The claims written out where they are signed, or null when they are built elsewhere.
  claimNames: Array<string> | null;
}

interface CodeAt {
  file: string;
  line: number;
  text: string;
}

interface Scan {
  decodeCalls: Array<DecodeCall>;
  purposeUses: Array<PurposeUse>;
  sessionMinters: Array<string>;
  // The files that read, and that make, a browser's sign-out cookies, by the method that does.
  signOutReaders: Record<string, Array<string>>;
  signOutMinters: Record<string, Array<string>>;
  rawClaimReaders: Array<string>;
  rawClaimSignings: Array<RawClaimSigning>;
  spelledPurposes: Array<{ file: string; line: number; text: string }>;
  // Every import of the JsonWebToken module, as written.
  moduleImports: Array<CodeAt>;
  // The imports among them that do not bind the class as JSONWebToken.
  misnamedImports: Array<CodeAt>;
  // JSONWebToken used as anything but `JSONWebToken.<method>(...)`.
  indirectUses: Array<CodeAt>;
}

/*
 * An import, require or re-export of the JsonWebToken module, or null. The
 * one way product code takes it is `import JSONWebToken from ".../JsonWebToken"`,
 * with any of its named constants next to it.
 */
function moduleImportOf(node: ts.Node): ts.Node | null {
  if (
    (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) &&
    node.moduleSpecifier &&
    ts.isStringLiteral(node.moduleSpecifier) &&
    JSON_WEB_TOKEN_MODULE_SPECIFIER.test(node.moduleSpecifier.text)
  ) {
    return node;
  }

  if (
    ts.isCallExpression(node) &&
    (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
      (ts.isIdentifier(node.expression) &&
        node.expression.text === "require")) &&
    node.arguments[0] &&
    ts.isStringLiteralLike(node.arguments[0]) &&
    JSON_WEB_TOKEN_MODULE_SPECIFIER.test(node.arguments[0].text)
  ) {
    return node;
  }

  return null;
}

/*
 * Whether an import of the JsonWebToken module binds the class as
 * JSONWebToken: a default import of that name, and no namespace import, no
 * `default as` another name, no re-export, no require or import().
 */
function bindsTheClassByItsName(moduleImport: ts.Node): boolean {
  if (!ts.isImportDeclaration(moduleImport)) {
    return false;
  }

  const clause: ts.ImportClause | undefined = moduleImport.importClause;

  if (!clause) {
    return false;
  }

  // A type signs and reads nothing.
  if (clause.isTypeOnly) {
    return true;
  }

  if (clause.name && clause.name.text !== JSON_WEB_TOKEN_CLASS) {
    return false;
  }

  const bindings: ts.NamedImportBindings | undefined = clause.namedBindings;

  if (bindings && ts.isNamespaceImport(bindings)) {
    return false;
  }

  if (
    bindings &&
    bindings.elements.some((element: ts.ImportSpecifier): boolean => {
      return (element.propertyName || element.name).text === "default";
    })
  ) {
    return false;
  }

  return Boolean(clause.name);
}

/*
 * JSONWebToken as anything but the object of a call to one of its methods
 * (`JSONWebToken.<method>(...)`) or the name its import binds: held in a
 * variable, destructured, indexed, passed, returned, or a method of it taken
 * without calling it. Any of those would let a token be signed or read
 * where this guard, which looks for the calls, never sees it.
 */
function isIndirectUse(node: ts.Node): boolean {
  if (!ts.isIdentifier(node) || node.text !== JSON_WEB_TOKEN_CLASS) {
    return false;
  }

  const parent: ts.Node = node.parent;

  if (ts.isImportClause(parent) || ts.isImportSpecifier(parent)) {
    return false;
  }

  return !(
    ts.isPropertyAccessExpression(parent) &&
    parent.expression === node &&
    ts.isCallExpression(parent.parent) &&
    parent.parent.expression === parent
  );
}

/*
 * The names of the claims an object literal writes out, or null when it
 * holds anything whose names cannot be read where it is written (a spread,
 * a computed name).
 */
function claimNamesOf(node: ts.Expression | undefined): Array<string> | null {
  if (!node || !ts.isObjectLiteralExpression(node)) {
    return null;
  }

  const names: Array<string> = [];

  for (const property of node.properties) {
    if (
      (ts.isPropertyAssignment(property) ||
        ts.isShorthandPropertyAssignment(property)) &&
      (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))
    ) {
      names.push(property.name.text);
      continue;
    }

    return null;
  }

  return names;
}

function lineOf(sourceFile: ts.SourceFile, node: ts.Node): number {
  return (
    sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line + 1
  );
}

/*
 * Where a `JsonWebTokenPurpose.X` sits: the second argument of a
 * JSONWebToken.decode (it reads that kind), the `purpose` of the object a
 * JSONWebToken.sign is handed (it signs that kind), or anywhere else.
 */
function howUsed(node: ts.PropertyAccessExpression): PurposeUse["how"] {
  const parent: ts.Node = node.parent;

  if (
    ts.isCallExpression(parent) &&
    isJsonWebTokenCall(parent, "decode") &&
    parent.arguments[1] === node
  ) {
    return "reads";
  }

  if (
    ts.isPropertyAssignment(parent) &&
    ts.isIdentifier(parent.name) &&
    parent.name.text === "purpose" &&
    ts.isObjectLiteralExpression(parent.parent) &&
    ts.isCallExpression(parent.parent.parent) &&
    isJsonWebTokenCall(parent.parent.parent, "sign") &&
    parent.parent.parent.arguments[0] === parent.parent
  ) {
    return "signs";
  }

  return "elsewhere";
}

function scanProductCode(): Scan {
  const scan: Scan = {
    decodeCalls: [],
    purposeUses: [],
    sessionMinters: [],
    signOutReaders: {},
    signOutMinters: {},
    rawClaimReaders: [],
    rawClaimSignings: [],
    spelledPurposes: [],
    moduleImports: [],
    misnamedImports: [],
    indirectUses: [],
  };

  for (const file of productCodeFiles()) {
    const mentionsJsonWebToken: boolean = rawTextMatches(
      file,
      ANY_JSON_WEB_TOKEN_CALL,
    );
    const mentionsPurpose: boolean = rawTextMatches(file, PURPOSE_MEMBER);
    const namesJsonWebToken: boolean = rawTextMatches(
      file,
      JSON_WEB_TOKEN_MENTION,
    );

    if (!mentionsJsonWebToken && !mentionsPurpose && !namesJsonWebToken) {
      continue;
    }

    const sourceFile: ts.SourceFile = sourceOf(file);
    let mintsSessions: boolean = false;
    let readsRawClaims: boolean = false;
    const readsSignOut: Set<string> = new Set<string>();
    const mintsSignOut: Set<string> = new Set<string>();

    visit(sourceFile, (node: ts.Node): void => {
      if (file !== JSON_WEB_TOKEN_MODULE) {
        const moduleImport: ts.Node | null = moduleImportOf(node);

        if (moduleImport) {
          const at: CodeAt = {
            file,
            line: lineOf(sourceFile, node),
            text: moduleImport.getText(sourceFile),
          };

          scan.moduleImports.push(at);

          if (!bindsTheClassByItsName(moduleImport)) {
            scan.misnamedImports.push(at);
          }
        }

        if (isIndirectUse(node)) {
          scan.indirectUses.push({
            file,
            line: lineOf(sourceFile, node),
            text: node.parent.getText(sourceFile),
          });
        }
      }

      if (isJsonWebTokenCall(node, "decode")) {
        const call: ts.CallExpression = node as ts.CallExpression;

        scan.decodeCalls.push({
          file,
          line: lineOf(sourceFile, node),
          argumentCount: call.arguments.length,
          purpose: purposeMemberOf(call.arguments[1]),
          options: call.arguments[2]
            ? call.arguments[2].getText(sourceFile).replace(/\s+/g, " ")
            : null,
        });
      }

      if (isJsonWebTokenCall(node, "signUserLoginToken")) {
        mintsSessions = true;
      }

      for (const method of Object.keys(SIGN_OUT_READERS)) {
        if (isJsonWebTokenCall(node, method)) {
          readsSignOut.add(method);
        }
      }

      for (const method of Object.keys(SIGN_OUT_MINTERS)) {
        if (isJsonWebTokenCall(node, method)) {
          mintsSignOut.add(method);
        }
      }

      if (isJsonWebTokenCall(node, "decodeJsonPayload")) {
        readsRawClaims = true;
      }

      if (
        isJsonWebTokenCall(node, "signJsonPayload") &&
        file !== JSON_WEB_TOKEN_MODULE
      ) {
        scan.rawClaimSignings.push({
          file,
          line: lineOf(sourceFile, node),
          claimNames: claimNamesOf((node as ts.CallExpression).arguments[0]),
        });
      }

      const purpose: string | null = purposeMemberOf(node);

      if (purpose && file !== PURPOSE_MODULE) {
        scan.purposeUses.push({
          file,
          line: lineOf(sourceFile, node),
          purpose,
          how: howUsed(node as ts.PropertyAccessExpression),
        });
      }

      if (
        mentionsJsonWebToken &&
        file !== PURPOSE_MODULE &&
        (ts.isStringLiteral(node) ||
          ts.isNoSubstitutionTemplateLiteral(node)) &&
        PURPOSE_VALUES.includes(node.text)
      ) {
        scan.spelledPurposes.push({
          file,
          line: lineOf(sourceFile, node),
          text: node.text,
        });
      }
    });

    if (mintsSessions) {
      scan.sessionMinters.push(file);
    }

    if (file !== JSON_WEB_TOKEN_MODULE) {
      for (const method of readsSignOut) {
        scan.signOutReaders[method] = [
          ...(scan.signOutReaders[method] || []),
          file,
        ];
      }

      for (const method of mintsSignOut) {
        scan.signOutMinters[method] = [
          ...(scan.signOutMinters[method] || []),
          file,
        ];
      }
    }

    if (readsRawClaims && file !== JSON_WEB_TOKEN_MODULE) {
      scan.rawClaimReaders.push(file);
    }
  }

  return scan;
}

const SCAN: Scan = scanProductCode();

describe("every reader of a person's token says which kind it reads", () => {
  test("the scan found the readers and signers it is about", () => {
    // A scan that read nothing would pass every test below.
    expect(SCAN.decodeCalls.length).toBeGreaterThanOrEqual(
      Object.keys(READERS).filter(isCheckedOut).length,
    );
    expect(SCAN.purposeUses.length).toBeGreaterThan(0);
  });

  test("every JSONWebToken.decode names the kind of token it reads, as JsonWebTokenPurpose.<kind>", () => {
    const unnamed: Array<DecodeCall> = SCAN.decodeCalls.filter(
      (call: DecodeCall): boolean => {
        return (
          (call.argumentCount !== 2 &&
            !(call.argumentCount === 3 && call.options !== null)) ||
          !call.purpose ||
          !PURPOSE_NAMES.includes(call.purpose)
        );
      },
    );

    /*
     * A read here does not say, in the code, what kind of token it takes.
     * Pass the JsonWebTokenPurpose member itself, not a variable, so the
     * reader's kind is plain where it is read and listed below.
     */
    expect(unnamed).toEqual([]);
  });

  /*
   * A token that has expired is taken only where a sign-out ends its own
   * session (issue #8592): `{ acceptExpired: true }` written out, a session
   * read, in a listed file. Anywhere else a decode passes no options.
   */
  test("only the listed reads take an expired token, and each still does", () => {
    const withOptions: Array<DecodeCall> = SCAN.decodeCalls.filter(
      (call: DecodeCall): boolean => {
        return call.options !== null;
      },
    );

    expect(
      withOptions
        .filter((call: DecodeCall): boolean => {
          return (
            call.options !== ACCEPT_EXPIRED_OPTIONS ||
            call.purpose !== "UserSession" ||
            !EXPIRED_TOKEN_READERS[call.file]
          );
        })
        .map((call: DecodeCall): string => {
          return `${call.file}:${call.line} ${call.options}`;
        }),
    ).toEqual([]);

    for (const file of Object.keys(EXPIRED_TOKEN_READERS)) {
      expect({
        file,
        readsExpired: withOptions.some((call: DecodeCall): boolean => {
          return call.file === file;
        }),
      }).toEqual({ file, readsExpired: true });
      expect(EXPIRED_TOKEN_READERS[file]!.length).toBeGreaterThan(20);
    }
  });

  /*
   * A browser's sign-out cookie names a person's session and can end it
   * (issue #8638). It is read only where listed - and never by
   * JSONWebToken.decode, which takes the tokens that are someone's
   * identity - and made only where a session's cookies are set.
   */
  test.each(Object.keys(SIGN_OUT_READERS))(
    "a browser's sign-out cookie read by %s is read only where listed, and each listed file still reads it",
    (method: string) => {
      const listed: Record<string, string> = SIGN_OUT_READERS[method]!;

      expect([...(SCAN.signOutReaders[method] || [])].sort()).toEqual(
        Object.keys(listed).filter(isCheckedOut).sort(),
      );

      for (const file of Object.keys(listed)) {
        expect(listed[file]!.length).toBeGreaterThan(20);
      }
    },
  );

  test("no browser's sign-out cookie is ever read by JSONWebToken.decode", () => {
    expect(
      SCAN.decodeCalls
        .filter((call: DecodeCall): boolean => {
          return Boolean(
            call.purpose && SIGN_OUT_PURPOSES.includes(call.purpose),
          );
        })
        .map((call: DecodeCall): string => {
          return `${call.file}:${call.line}`;
        }),
    ).toEqual([]);

    // Every sign-out kind JsonWebTokenPurpose has is one listed here.
    expect(
      PURPOSE_NAMES.filter((name: string): boolean => {
        return name.endsWith("SignOut");
      }).sort(),
    ).toEqual([...SIGN_OUT_PURPOSES].sort());
  });

  test.each(Object.keys(SIGN_OUT_MINTERS))(
    "a browser's sign-out cookie made by %s is made only where a session's cookies are set",
    (method: string) => {
      expect([...(SCAN.signOutMinters[method] || [])].sort()).toEqual(
        [...SIGN_OUT_MINTERS[method]!].sort(),
      );
    },
  );

  test("each file reads only the kinds listed for it, and every listed file still reads them", () => {
    const read: Record<string, Array<string>> = {};

    for (const call of SCAN.decodeCalls) {
      if (!call.purpose) {
        continue;
      }

      const kinds: Array<string> = read[call.file] || [];

      if (!kinds.includes(call.purpose)) {
        kinds.push(call.purpose);
      }

      read[call.file] = kinds.sort();
    }

    const expected: Record<string, Array<string>> = {};

    for (const file of Object.keys(READERS).filter(isCheckedOut)) {
      expected[file] = [...READERS[file]!].sort();
    }

    /*
     * A new reader of a person's token, or a reader that takes another
     * kind: is it the kind this place means? A session reader takes
     * UserSession and nothing else; an SSO sign-in is read only next to a
     * session (UserMiddleware). Then list it here.
     */
    expect(read).toEqual(expected);
  });
});

describe("each kind of token is signed only where it is made", () => {
  test("a purpose is named only where a token of that kind is read or signed", () => {
    const elsewhere: Array<PurposeUse> = SCAN.purposeUses.filter(
      (use: PurposeUse): boolean => {
        return use.how === "elsewhere" && use.file !== JSON_WEB_TOKEN_MODULE;
      },
    );

    /*
     * A purpose used outside a JSONWebToken.decode or the `purpose` of a
     * JSONWebToken.sign: decide which of the two it is, and write it that
     * way so this guard can hold it to the lists here.
     */
    expect(elsewhere).toEqual([]);
  });

  test("each purpose is signed only by the module that makes that kind", () => {
    const signed: Record<string, Array<string>> = {};

    for (const use of SCAN.purposeUses) {
      if (use.how !== "signs") {
        continue;
      }

      const files: Array<string> = signed[use.purpose] || [];

      if (!files.includes(use.file)) {
        files.push(use.file);
      }

      signed[use.purpose] = files.sort();
    }

    expect(signed).toEqual(SIGNERS);
  });

  test("JSONWebToken signs a session only in signUserLoginToken", () => {
    const sessionSigns: Array<PurposeUse> = SCAN.purposeUses.filter(
      (use: PurposeUse): boolean => {
        return use.purpose === "UserSession" && use.how === "signs";
      },
    );

    expect(sessionSigns).toHaveLength(1);

    const sourceFile: ts.SourceFile = sourceOf(JSON_WEB_TOKEN_MODULE);
    let signingMethod: string | null = null;

    visit(sourceFile, (node: ts.Node): void => {
      if (
        purposeMemberOf(node) === "UserSession" &&
        howUsed(node as ts.PropertyAccessExpression) === "signs"
      ) {
        let ancestor: ts.Node | undefined = node.parent;

        while (ancestor && !ts.isMethodDeclaration(ancestor)) {
          ancestor = ancestor.parent;
        }

        signingMethod =
          ancestor && ts.isIdentifier(ancestor.name)
            ? ancestor.name.text
            : null;
      }
    });

    expect(signingMethod).toBe("signUserLoginToken");
  });

  test("only the sign-ins that make or renew a session call signUserLoginToken", () => {
    /*
     * A new caller mints a session's access token. It must belong to a
     * UserSession the caller just made or renewed (UserSessionService), last
     * fifteen minutes, and be what a sign-in hands out - then list it here.
     */
    expect(SCAN.sessionMinters).toEqual(
      SESSION_MINTERS.filter(isCheckedOut).sort(),
    );
  });

  test("nothing that signs or reads a token spells a purpose itself", () => {
    /*
     * Name a purpose through JsonWebTokenPurpose, so this guard sees every
     * place a kind of token is read or signed.
     */
    expect(SCAN.spelledPurposes).toEqual([]);
  });
});

describe("what is signed as raw claims names no session and no SSO provider", () => {
  test("the scan found the raw claims product code signs", () => {
    // The master-password cookies, the sign-ins in flight, an on-call page link.
    expect(SCAN.rawClaimSignings.length).toBeGreaterThanOrEqual(5);
  });

  test("raw claims written out where they are signed carry none of a session's or an SSO provider's", () => {
    const carrying: Array<{
      file: string;
      line: number;
      claims: Array<string>;
    }> = [];

    for (const signing of SCAN.rawClaimSignings) {
      const claims: Array<string> = (signing.claimNames || []).filter(
        (name: string): boolean => {
          return CLAIMS_SIGNED_ONLY_WITH_A_PURPOSE.includes(name);
        },
      );

      if (claims.length > 0) {
        carrying.push({ file: signing.file, line: signing.line, claims });
      }
    }

    /*
     * Sign a session, an SSO sign-in or a status page's session through
     * JSONWebToken.sign with its purpose (signUserLoginToken, CookieUtil),
     * never as raw claims: without a purpose, a reader takes such claims
     * for a token an earlier release signed.
     */
    expect(carrying).toEqual([]);
  });

  test("raw claims built elsewhere are signed only where listed, with what they are", () => {
    const built: Array<string> = SCAN.rawClaimSignings
      .filter((signing: RawClaimSigning): boolean => {
        return signing.claimNames === null;
      })
      .map((signing: RawClaimSigning): string => {
        return signing.file;
      });

    /*
     * Raw claims that are not written out where they are signed - a
     * spread, a computed name, a value built elsewhere - cannot be read
     * here. Write them out, or check by hand that they can never carry
     * a session's or an SSO provider's claims and list the file above.
     */
    expect([...new Set(built)].sort()).toEqual(
      Object.keys(RAW_CLAIM_SIGNERS_OF_BUILT_CLAIMS)
        .filter(isCheckedOut)
        .sort(),
    );
  });
});

describe("every other reader of a token's raw claims is listed", () => {
  test("each reads a shape of its own, or a token already taken for what it is", () => {
    /*
     * A new reader of decodeJsonPayload: if what it reads names a person, it
     * reads it with JSONWebToken.decode and the kind it means instead. If it
     * does not, list it here with what it reads.
     */
    expect(SCAN.rawClaimReaders).toEqual(
      Object.keys(RAW_CLAIM_READERS).filter(isCheckedOut).sort(),
    );
  });
});

/*
 * Everything above is read from the calls `JSONWebToken.<method>(...)`. A
 * token signed or read any other way - the class imported under another
 * name, a method held in a variable, passed as a callback or destructured -
 * would be signed or read where none of it looks, so neither happens.
 */
describe("JSONWebToken is only ever called, under its own name", () => {
  test("the scan sees the import of every file it holds to a list", () => {
    const importing: Array<string> = SCAN.moduleImports.map(
      (moduleImport: CodeAt): string => {
        return moduleImport.file;
      },
    );

    const listed: Array<string> = [
      ...Object.keys(READERS),
      ...Object.keys(RAW_CLAIM_READERS),
      ...SESSION_MINTERS,
      ...Object.keys(RAW_CLAIM_SIGNERS_OF_BUILT_CLAIMS),
      ...Object.values(SIGN_OUT_READERS).flatMap(
        (readers: Record<string, string>): Array<string> => {
          return Object.keys(readers);
        },
      ),
      ...Object.values(SIGN_OUT_MINTERS).flat(),
    ].filter((file: string): boolean => {
      return file !== JSON_WEB_TOKEN_MODULE && isCheckedOut(file);
    });

    expect(
      listed.filter((file: string): boolean => {
        return !importing.includes(file);
      }),
    ).toEqual([]);
  });

  test("every product file imports it as JSONWebToken", () => {
    /*
     * Import it as `import JSONWebToken from ".../JsonWebToken"`: under
     * another name, as a namespace, through require, import() or a
     * re-export, its calls go unseen here.
     */
    expect(SCAN.misnamedImports).toEqual([]);
  });

  test("outside its own module it is only ever called, never held, passed, indexed or destructured", () => {
    /*
     * Call the method where the token is signed or read -
     * JSONWebToken.decode(token, JsonWebTokenPurpose.<kind>) - rather than
     * handing JSONWebToken or one of its methods to other code.
     */
    expect(SCAN.indirectUses).toEqual([]);
  });
});

describe("the guard reads what it should", () => {
  test("it reads ee/ too when it is checked out", () => {
    const eeFiles: Array<string> = listProductFiles(REPOSITORY_DIRECTORY, [
      "ee",
    ]);

    expect(eeFiles.length > 0).toBe(hasEe);
  });

  test("the purposes it knows are the ones JsonWebTokenPurpose has", () => {
    expect([...PURPOSE_NAMES].sort()).toEqual([...Object.keys(SIGNERS)].sort());
  });
});
