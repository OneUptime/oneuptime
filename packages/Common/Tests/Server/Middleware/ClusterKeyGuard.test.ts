import { listProductFiles } from "../../Helpers/CodeScanning";
import {
  REPOSITORY_DIRECTORY,
  SKIPPED_FOLDER_NAMES,
} from "../../Helpers/TagStripScan";
import escapeRegExp from "../../../Utils/RegExpEscape";
import { isShippedSecretValue } from "../../../Server/EnvironmentConfig";
import { INSTALLATION_CLUSTER_KEY_LABEL } from "../../../Server/Middleware/ClusterKeyAuthorization";
import {
  CLUSTER_KEY_MIDDLEWARES,
  CLUSTER_KEY_ROUTE_CALLERS,
  CLUSTER_KEY_ROUTE_TOOL_CALLERS,
  ClusterKeyMiddlewareUse,
  ClusterKeyRoute,
  ClusterKeyRouteCaller,
  ClusterKeyRouteToolCaller,
  SERVICE_MIDDLEWARE,
  findClusterKeyMiddlewareUses,
  findClusterKeyRoutes,
} from "../TestingUtils/ClusterKeyRoutes";
import {
  keepsRedirectsOnServer,
  propertyOf,
} from "../TestingUtils/KeyCarryingRequests";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import vm from "vm";

/*
 * ONE PLACE DECIDES WHICH CLUSTER KEY IS PRESENTED AND ACCEPTED.
 *
 * ClusterKeyAuthorization refuses a value this repository ships from every
 * caller, and presents a key of the installation's own when ONEUPTIME_SECRET
 * is one (see its header). That only holds while nothing else reads the
 * variable, compares a presented key, or sends one it made up itself. So,
 * across all product code (ee/ too, when it is checked out), comments
 * removed:
 *
 *   - only EnvironmentConfig reads ONEUPTIME_SECRET, and it has no fallback;
 *   - only ClusterKeyAuthorization reads the configured key
 *     (EnvironmentConfig.ClusterKey, IsClusterKeyShipped), and nothing says
 *     whether one is set at all, as HasClusterKey did for the Runner;
 *   - only ClusterKeyAuthorization reads a key a request carries - the
 *     clusterkey and x-clusterkey headers - and nothing writes one into a
 *     body or a URL (LogRedaction names it only to keep it out of logs, and
 *     McpClosedLoopEvent only to keep it out of the events an agent is
 *     sent);
 *   - a route takes the cluster key only by handing a router
 *     ClusterKeyAuthorization's one check, never by wrapping or storing it;
 *   - what let the shared Runner register with the cluster key, or with a
 *     key of its own, is gone, and no product code names it;
 *   - every route that takes it is called by OneUptime's own code or by one
 *     of the installation's own tools on the server, and every file that
 *     presents it presents it to such a route, in the header, in a request
 *     that follows a redirect only on the server it was sent to
 *     (sameServerRedirectsOnly - an HTTP client hands a redirected request's
 *     headers to wherever the redirect points);
 *   - of the product's code, only the app's own (App, Common) presents the
 *     key, because only processes that load the installation's token signing
 *     key at boot (App/Index.ts) know the key an installation that kept a
 *     shipped value derives; no Runner presents it - every Runner proves who
 *     it is with its own id and key;
 *   - outside the product's code, only the installation's own tools present
 *     it - `npm run doctor` (at the ingress, and inside the app's container),
 *     diagnose.sh, `helm test`, `npm run backup`'s report, a Kubernetes
 *     install's backup check-in, the scheduled doctor's report (`npm run
 *     doctor -- --report` and the chart's doctor CronJob, #12820) and the
 *     ingress's certificate fetch, with the ONEUPTIME_SECRET of the
 *     installation's own configuration, URI-encoded as the app presents and
 *     compares its own - to the doctor's POST, the support bundle's (their
 *     --bundle, #12797), the address check's (#12976), the backup run's,
 *     the host checks' and the ingress's certificates alone, at an address
 *     of the installation itself, never to HOST
 *     (CLUSTER_KEY_ROUTE_TOOL_CALLERS); nothing else there names the key's
 *     header but tests, documentation and a KEDA parameter nothing uses;
 *   - the check counts the different wrong keys a client sends
 *     (WrongClusterKeyLimit) in one place, after the key is compared and
 *     before the request is answered as right or wrong, and nothing else
 *     counts them; a key from a private network address, where every one of
 *     OneUptime's own services calls from, is never counted or refused, by
 *     the rule every wrong-key limit keeps (WrongKeyLimit).
 *
 * App's Tests/ClusterKey/ClusterKeyRoutesOverHttp sends every value this
 * repository ships to every route found here, and
 * Tests/ClusterKey/WrongClusterKeysOverHttp too many different wrong keys.
 */

const CODE_FILE: RegExp = /\.(?:ts|tsx)$/;

const ENVIRONMENT_CONFIG: string =
  "packages/Common/Server/EnvironmentConfig.ts";
const CLUSTER_KEY_AUTHORIZATION: string =
  "packages/Common/Server/Middleware/ClusterKeyAuthorization.ts";
// The one Rust module that constructs the cluster-key request header (Phase 0/1 Rust rewrite).
const RUST_CLUSTER_KEY_MODULE: string =
  "rust/crates/ou-http-kit/src/cluster_key.rs";
// Every Rust product file allowed to present the cluster key through RUST_CLUSTER_KEY_MODULE.
const RUST_CLUSTER_KEY_PRESENTERS: Array<string> = [
  "rust/crates/ou-home/src/reseller.rs",
  // The ingress asks the app for its TLS certificates (CertificateFetch.js's port, #12140).
  "rust/crates/ou-ingress/src/from_app.rs",
];
/*
 * Every Rust product file outside the HTTP kit that names the header or its
 * encoder (RUST_CLUSTER_KEY_NAMES), by what it does with the key. A checker
 * reads it from a request sent to it, and sends none of its own.
 */
const RUST_CLUSTER_KEY_CHECKERS: Array<string> = [
  // The Enterprise server's custom channel sends.
  "ee/Rust/ou-ee/src/governance.rs",
  "rust/crates/ou-ingest/src/monitor_ingest.rs",
  "rust/crates/ou-ingest/src/secondary.rs",
  "rust/crates/ou-security/src/auth_middleware.rs",
  "rust/crates/ou-workflow/src/api.rs",
];
/*
 * A sender presents it, on a client that follows no redirect, as Node's
 * senders do: its own, or the install tools' (RUST_INSTALL_TOOLS_HTTP).
 */
const RUST_CLUSTER_KEY_SENDERS: Array<string> = [
  // The frontend host asks the app for its certificate feed.
  "rust/crates/ou-frontend-host/src/tls.rs",
  // oneuptime backup-check-in reports a backup to the app (backup-check-in.js's port).
  "rust/crates/ou-ops/src/backup_check_in.rs",
  // oneuptime doctor and the support report ask the app (Doctor.js's port).
  "rust/crates/ou-ops/src/doctor/mod.rs",
  "rust/crates/ou-ops/src/report.rs",
];
// The install tools' requests, whose client follows no redirect.
const RUST_INSTALL_TOOLS_HTTP: string = "rust/crates/ou-ops/src/http.rs";
const RUST_CLUSTER_KEY_NAMES: RegExp =
  /\b(?:CLUSTER_KEY_HEADER|encode_cluster_key_header_value)\b/;
const RUST_NO_REDIRECT: string = "Policy::none()";
const RUST_HTTP_CLIENT: RegExp = /\breqwest\b/;
const RUST_INSTALL_TOOLS_USE: RegExp = /\buse crate::http::/;
const RUNNER_REGISTRATION: string =
  "packages/Runner/Services/RegisterRunner.ts";
const LOG_REDACTION: string = "packages/Common/Server/Utils/LogRedaction.ts";
/*
 * The scrubber of the events a coding agent is streamed or sent (#13343):
 * like LogRedaction, it names the key only among the fragments of a field
 * it redacts, so a clusterKey in an event's details never leaves the
 * installation. It reads no request.
 */
const MCP_CLOSED_LOOP_EVENT: string =
  "packages/Common/Types/Mcp/McpClosedLoopEvent.ts";
const WEBHOOK_TRIGGER: string =
  "packages/Common/Server/Types/Workflow/Components/Webhook.ts";
const INCOMING_REQUEST_INGEST: string =
  "packages/App/FeatureSet/Telemetry/API/IncomingRequestIngest/IncomingRequest.ts";
const WRONG_CLUSTER_KEY_LIMIT: string =
  "packages/Common/Server/Utils/RateLimit/WrongClusterKeyLimit.ts";
const WRONG_KEY_LIMIT: string =
  "packages/Common/Server/Utils/RateLimit/WrongKeyLimit.ts";

const ONEUPTIME_SECRET_READ: RegExp =
  /process\.env(?:\[\s*["'`]ONEUPTIME_SECRET["'`]\s*\]|\.ONEUPTIME_SECRET\b)/;

// The key's own name, the headers and the body field, any case, as a whole word.
const CLUSTER_KEY_WORD: RegExp = /\bclusterkey\b/i;

/*
 * What the shared Runner registered through, as the installation's global AI
 * agent: a check of its own, the clusterKey field Runners of earlier releases
 * sent, what the app told such a Runner, and the check of the shared
 * Runner's own key. All of it is gone with that Runner.
 */
const SHARED_RUNNER_REGISTRATION: RegExp =
  /\b(?:isAuthorizedRunnerRegistrationMiddleware|getOlderRunnerClusterKey|OLDER_RUNNER_CLUSTER_KEY_MESSAGE|RUNNER_CLUSTER_KEY_MESSAGE|SharedRunnerKeyAuthorization)\b/;

/*
 * Every file that presents the key, with the address it sends it to: one of
 * the installation's own, read from its configuration (the app's API, the
 * workflow service, the telemetry writer), never an address a project or a
 * request supplies.
 */
const PRESENTERS: Record<string, string> = {
  "packages/App/FeatureSet/Telemetry/Services/IncomingEmailWorkflowDelivery.ts":
    "WorkflowHostname",
  "packages/Common/Server/Services/CallService.ts": "AppApiHostname",
  "packages/Common/Server/Services/CustomNotificationChannelDeliveryService.ts":
    "AppApiHostname",
  "packages/Common/Server/Services/DatabaseService.ts": "WorkflowHostname",
  "packages/Common/Server/Services/MailService.ts": "AppApiHostname",
  "packages/Common/Server/Services/SmsService.ts": "AppApiHostname",
  "packages/Common/Server/Services/TelegramService.ts": "AppApiHostname",
  "packages/Common/Server/Services/WebhookService.ts": "AppApiHostname",
  "packages/Common/Server/Services/WhatsAppService.ts": "AppApiHostname",
  "packages/Common/Server/Services/WorkflowService.ts": "WorkflowHostname",
  "packages/Common/Server/Utils/CallAndSmsGatewayTest.ts": "AppApiHostname",
  "packages/Common/Server/Utils/IncomingCallPhoneNumber.ts": "AppApiHostname",
  "packages/Common/Server/Utils/Telemetry/TelemetryWriterClient.ts":
    "TELEMETRY_WRITER_URL",
};

/*
 * Every product module that uses the token signing key itself. Each signs
 * something that can never be the cluster key's label: a JWT (its header and
 * payload, joined by a dot), a project SSO confirmation (its own purpose
 * first, the fields joined by colons), or keys derived under labels of their
 * own.
 */
const TOKEN_SIGNING_KEY_USERS: Array<string> = [
  "packages/App/FeatureSet/Identity/Utils/ProjectSsoSignInConfirmation.ts",
  // Derives, under a label of its own, the key a Sign In Again SAML request's ID is signed with.
  "packages/App/FeatureSet/Identity/Utils/SignInAgain.ts",
  "packages/App/FeatureSet/Identity/Utils/VerificationEmailResendToken.ts",
  "packages/Common/Server/Middleware/ClusterKeyAuthorization.ts",
  // Derives, under a label of its own, the key a code file version's fingerprint is made with.
  "packages/Common/Server/Utils/AI/Toolbox/CodeFilesSeen.ts",
  // Derives, under a label of its own, the key a workflow step's fingerprint is made with.
  "packages/Common/Server/Utils/AI/Toolbox/WorkflowBuilderTools.ts",
  // Derives, under a label of its own, the key a custom domain's readiness proof is signed with.
  "packages/Common/Server/Utils/CustomDomain/CustomDomainServerReadiness.ts",
  // Derives, under a label of its own, a new self-hosted server's setup token, which its first sign-up must hold (#12837).
  "packages/Common/Server/Utils/FirstAdmin/FirstAdminSetupToken.ts",
  "packages/Common/Server/Utils/JsonWebToken.ts",
  "packages/Common/Server/Utils/Mcp/McpOAuthSignedToken.ts",
  // Derives, under a label of its own, the key a wrong component key's digest is made with.
  "packages/Common/Server/Utils/RateLimit/WrongComponentKeyLimit.ts",
  // Derives, under a label of its own, the key a wrong incoming request secret's digest is made with.
  "packages/Common/Server/Utils/RateLimit/WrongIncomingRequestSecretLimit.ts",
  // Signs an invitation's project SSO sign-in link: its own purpose first, the fields joined by colons.
  "packages/Common/Server/Utils/TeamMember/InvitationSsoSignInLink.ts",
  "packages/Common/Server/Utils/TokenSigningKey.ts",
  // Derives, under a label of its own, the key Mattermost button contexts are signed with.
  "packages/Common/Server/Utils/Workspace/Mattermost/MattermostActionContext.ts",
  // Derives, under a label of its own, the key a unified approval card button's action is signed with (#13304).
  "packages/Common/Server/Utils/Workspace/UnifiedApprovalCardBuilder.ts",
  // Derives, under a label of its own, the key a public note approval button's value is signed with.
  "packages/Common/Server/Utils/Workspace/WorkspacePublicNoteApproval.ts",
  // Derives, under a label of its own, the key a playbook step approval button's value is signed with (#10341).
  "packages/Common/Server/Utils/Workspace/WorkspaceSecurityPlaybookApproval.ts",
];

const TOKEN_SIGNING_KEY_USE: RegExp = /\bTokenSigningKey\.(?:get|deriveKey)\(/;

// The cluster key's label: lower-case words and hyphens, no dot and no colon.
const LABEL_SHAPE: RegExp = /^[a-z]+(?:-[a-z]+)*$/;

const PRESENTING_CALL: RegExp =
  /\bClusterKeyAuthorization\.(?:getClusterKeyHeaders|getClusterKey)\(/;

// Presenting the key as a bare value, to be put anywhere but a header.
const BARE_KEY_CALL: RegExp = /\bClusterKeyAuthorization\.getClusterKey\(/;

// What carries the key in a request, as ClusterKeyAuthorization reads it.
const REQUEST_PARTS: RegExp = /\breq\.(?:query|params|body)\b/;
const REQUEST_BODY: RegExp = /\breq\.body\b/;
const REQUEST_URL_PARTS: RegExp = /\breq\.(?:query|params)\b/;

// The code of a file, its comments removed by TypeScript's own printer.
function codeOf(relativePath: string): string {
  const source: string = fs.readFileSync(
    path.join(REPOSITORY_DIRECTORY, relativePath),
    "utf8",
  );

  return ts
    .createPrinter({ removeComments: true })
    .printFile(
      ts.createSourceFile(
        path.basename(relativePath),
        source,
        ts.ScriptTarget.Latest,
        true,
        relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
      ),
    );
}

// A file's syntax tree (comments are no part of it).
function parse(relativePath: string): ts.SourceFile {
  return ts.createSourceFile(
    path.basename(relativePath),
    fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
    ts.ScriptTarget.Latest,
    true,
    relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
}

// Where a node is, for a failure to name.
function placeOf(
  relativePath: string,
  sourceFile: ts.SourceFile,
  node: ts.Node,
): string {
  const line: number =
    sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line +
    1;

  return `${relativePath}:${line}: ${node.getText(sourceFile).slice(0, 120)}`;
}

/*
 * All that code outside ClusterKeyAuthorization uses of it: present the key
 * in a header, hand a router its check, and take the key's headers out of
 * headers it hands on. Nothing else reads, compares or holds the key, or the
 * class.
 */
const MEMBERS_USED_OUTSIDE: Array<string> = [
  "getClusterKeyHeaders",
  "isAuthorizedServiceMiddleware",
  "withoutClusterKeyHeaders",
];

// What an Express request is called where a route reads it.
const REQUEST_NAMES: Array<string> = ["req", "request"];

/*
 * Product code files whose raw text matches `pattern` (a cheap first pass),
 * then whose code does, comments removed.
 */
function productFilesWhoseCodeMatches(pattern: RegExp): Array<string> {
  return listProductFiles(REPOSITORY_DIRECTORY, ["packages", "ee"])
    .filter((relativePath: string): boolean => {
      return CODE_FILE.test(relativePath);
    })
    .filter((relativePath: string): boolean => {
      return pattern.test(
        fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
      );
    })
    .filter((relativePath: string): boolean => {
      return pattern.test(codeOf(relativePath));
    })
    .sort();
}

/*
 * The product files that import one of these names from EnvironmentConfig,
 * under any local name.
 */
function filesImportingFromEnvironmentConfig(
  names: Array<string>,
): Array<string> {
  const importers: Array<string> = [];

  for (const relativePath of productFilesWhoseCodeMatches(
    /EnvironmentConfig/,
  )) {
    const sourceFile: ts.SourceFile = ts.createSourceFile(
      path.basename(relativePath),
      fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
      ts.ScriptTarget.Latest,
      true,
      relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    );

    for (const statement of sourceFile.statements) {
      if (
        !ts.isImportDeclaration(statement) ||
        !ts.isStringLiteral(statement.moduleSpecifier) ||
        !statement.moduleSpecifier.text.endsWith("EnvironmentConfig")
      ) {
        continue;
      }

      const bindings: ts.NamedImportBindings | undefined =
        statement.importClause?.namedBindings;

      if (bindings && ts.isNamespaceImport(bindings)) {
        // A namespace import can read anything; the code is checked below.
        if (
          names.some((name: string): boolean => {
            return new RegExp(
              `\\b${escapeRegExp(bindings.name.text)}\\.${escapeRegExp(name)}\\b`,
            ).test(codeOf(relativePath));
          })
        ) {
          importers.push(relativePath);
        }

        continue;
      }

      if (
        bindings &&
        ts.isNamedImports(bindings) &&
        bindings.elements.some((element: ts.ImportSpecifier): boolean => {
          return names.includes((element.propertyName || element.name).text);
        })
      ) {
        importers.push(relativePath);
      }
    }
  }

  return importers.sort();
}

describe("ONEUPTIME_SECRET is read in one place, with no fallback", () => {
  test("only EnvironmentConfig reads the variable", () => {
    expect(productFilesWhoseCodeMatches(ONEUPTIME_SECRET_READ)).toEqual([
      ENVIRONMENT_CONFIG,
    ]);
  });

  test("EnvironmentConfig gives the cluster key no fallback value", () => {
    const code: string = codeOf(ENVIRONMENT_CONFIG);
    const declaration: string =
      code.split("export const ClusterKey: ObjectID")[1]?.split(";")[0] || "";

    expect(declaration).toContain('process.env["ONEUPTIME_SECRET"] || ""');
  });

  test("only ClusterKeyAuthorization reads the configured key, and nothing whether one is set", () => {
    expect(
      filesImportingFromEnvironmentConfig([
        "ClusterKey",
        "IsClusterKeyShipped",
      ]),
    ).toEqual([CLUSTER_KEY_AUTHORIZATION]);
    // HasClusterKey told the shared Runner it was one; it went with it.
    expect(codeOf(ENVIRONMENT_CONFIG)).not.toContain("HasClusterKey");
  });
});

describe("a presented cluster key is read in one place", () => {
  test("only ClusterKeyAuthorization names the headers or the field, and LogRedaction and the agents' event scrubber only to keep it out of what they write", () => {
    expect(productFilesWhoseCodeMatches(CLUSTER_KEY_WORD)).toEqual([
      ENVIRONMENT_CONFIG,
      CLUSTER_KEY_AUTHORIZATION,
      LOG_REDACTION,
      MCP_CLOSED_LOOP_EVENT,
    ]);
  });

  test("EnvironmentConfig names it only as the export ClusterKey, and LogRedaction and the agents' event scrubber only as a fragment of what they redact", () => {
    const environmentConfigMentions: Array<string> =
      codeOf(ENVIRONMENT_CONFIG).match(/\bclusterkey\b/gi) || [];

    expect(Array.from(new Set(environmentConfigMentions))).toEqual([
      "ClusterKey",
    ]);

    const fragments: string =
      codeOf(LOG_REDACTION)
        .split("const SENSITIVE_KEY_FRAGMENTS")[1]
        ?.split("];")[0] || "";

    expect(codeOf(LOG_REDACTION).match(/\bclusterkey\b.*$/gim)).toEqual([
      'clusterkey",',
    ]);
    expect(fragments).toContain('"clusterkey",');

    // The agents' event scrubber names it the same way, and nowhere else.
    const eventFragments: string =
      codeOf(MCP_CLOSED_LOOP_EVENT)
        .split("const SENSITIVE_KEY_FRAGMENTS")[1]
        ?.split("];")[0] || "";

    expect(codeOf(MCP_CLOSED_LOOP_EVENT).match(/\bclusterkey\b.*$/gim)).toEqual(
      ['clusterkey",'],
    );
    expect(eventFragments).toContain('"clusterkey",');
  });

  test("nothing writes the key into a request body, and no Runner sends it at all", () => {
    expect(codeOf(RUNNER_REGISTRATION)).not.toMatch(/\bclusterKey\s*:/);
    expect(
      productFilesWhoseCodeMatches(/\bClusterKeyAuthorization\b/).filter(
        (relativePath: string): boolean => {
          return relativePath.startsWith("packages/Runner/");
        },
      ),
    ).toEqual([]);
  });

  test("every use of the check is a router handed it for a route", () => {
    const uses: Array<ClusterKeyMiddlewareUse> = findClusterKeyMiddlewareUses();

    expect(uses.length).toBeGreaterThan(0);
    expect(
      uses.filter((use: ClusterKeyMiddlewareUse): boolean => {
        return !use.isRouteArgument;
      }),
    ).toEqual([]);
  });

  test("every route is handed the one check, which reads the key from the headers", () => {
    const routes: Array<ClusterKeyRoute> = findClusterKeyRoutes();

    expect(routes.length).toBeGreaterThan(0);
    expect(
      routes
        .filter((route: ClusterKeyRoute): boolean => {
          return route.middleware !== SERVICE_MIDDLEWARE;
        })
        .map((route: ClusterKeyRoute): string => {
          return `${route.middleware} ${route.method} ${route.file} ${route.path}`;
        }),
    ).toEqual([]);
  });

  test("what let the shared Runner register is gone: no product code names it", () => {
    expect(productFilesWhoseCodeMatches(SHARED_RUNNER_REGISTRATION)).toEqual(
      [],
    );
  });

  test("ClusterKeyAuthorization reads the key from the headers, a URL only to refuse it, and never a body", () => {
    const sourceFile: ts.SourceFile = ts.createSourceFile(
      "ClusterKeyAuthorization.ts",
      codeOf(CLUSTER_KEY_AUTHORIZATION),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TS,
    );
    const methods: Record<string, string> = {};

    const visit: (node: ts.Node) => void = (node: ts.Node): void => {
      if (
        ts.isMethodDeclaration(node) &&
        ts.isIdentifier(node.name) &&
        node.body
      ) {
        methods[node.name.text] = node.body.getText(sourceFile);
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);

    // The headers, nothing else of a request.
    expect(methods["getPresentedClusterKey"]).toContain("req.headers");
    expect(methods["getPresentedClusterKey"]).not.toMatch(REQUEST_PARTS);

    // No method reads a body.
    expect(
      Object.keys(methods).filter((name: string): boolean => {
        return REQUEST_BODY.test(methods[name]!);
      }),
    ).toEqual([]);

    // The URL is read only to refuse the request, before anything else.
    const authorize: string = methods["authorize"] || "";
    const urlCheck: number = authorize.indexOf(
      "if (ClusterKeyAuthorization.carriesClusterKeyInUrl(req)) {",
    );

    expect(urlCheck).toBeGreaterThan(-1);
    expect(authorize.slice(urlCheck)).toMatch(
      /^if \(ClusterKeyAuthorization\.carriesClusterKeyInUrl\(req\)\) \{\s*return Response\.sendErrorResponse\(\s*req,\s*res,\s*new BadDataException\(CLUSTER_KEY_IN_URL_MESSAGE\)/,
    );
    expect(authorize.slice(0, urlCheck)).not.toContain("next(");
    expect(
      Object.keys(methods).filter((name: string): boolean => {
        return REQUEST_URL_PARTS.test(methods[name]!);
      }),
    ).toEqual(["carriesClusterKeyInUrl"]);
  });

  test("nothing outside ClusterKeyAuthorization reads the key from a request", () => {
    expect(
      productFilesWhoseCodeMatches(
        /\bClusterKeyAuthorization\.(?:getPresentedClusterKey|carriesClusterKeyInUrl|authorize)\(/,
      ).filter((relativePath: string): boolean => {
        return relativePath !== CLUSTER_KEY_AUTHORIZATION;
      }),
    ).toEqual([]);
  });

  test("ClusterKeyAuthorization is imported under its own name, so the checks above see every use", () => {
    const misnamed: Array<string> = [];

    for (const relativePath of productFilesWhoseCodeMatches(
      /ClusterKeyAuthorization/,
    )) {
      const sourceFile: ts.SourceFile = ts.createSourceFile(
        path.basename(relativePath),
        fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8"),
        ts.ScriptTarget.Latest,
        true,
        relativePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
      );

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (
          ts.isImportDeclaration(node) &&
          ts.isStringLiteral(node.moduleSpecifier) &&
          node.moduleSpecifier.text.endsWith(
            "Middleware/ClusterKeyAuthorization",
          )
        ) {
          const clause: ts.ImportClause | undefined = node.importClause;

          if (
            !clause ||
            clause.name?.text !== "ClusterKeyAuthorization" ||
            clause.namedBindings
          ) {
            misnamed.push(`${relativePath}: ${node.getText(sourceFile)}`);
          }
        }

        if (
          ts.isExportDeclaration(node) &&
          node.moduleSpecifier &&
          ts.isStringLiteral(node.moduleSpecifier) &&
          node.moduleSpecifier.text.endsWith("ClusterKeyAuthorization")
        ) {
          misnamed.push(`${relativePath}: re-export`);
        }

        if (
          ts.isCallExpression(node) &&
          (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
            (ts.isIdentifier(node.expression) &&
              node.expression.text === "require")) &&
          node.arguments.some((argument: ts.Expression): boolean => {
            return (
              ts.isStringLiteral(argument) &&
              argument.text.endsWith("ClusterKeyAuthorization")
            );
          })
        ) {
          misnamed.push(`${relativePath}: ${node.getText(sourceFile)}`);
        }

        ts.forEachChild(node, visit);
      };

      visit(sourceFile);
    }

    expect(misnamed).toEqual([]);
  });

  test("code outside ClusterKeyAuthorization only presents, checks or strips the key, through the members for that, and never holds the class", () => {
    const used: Set<string> = new Set<string>();
    const otherwise: Array<string> = [];

    for (const relativePath of productFilesWhoseCodeMatches(
      /ClusterKeyAuthorization/,
    )) {
      if (relativePath === CLUSTER_KEY_AUTHORIZATION) {
        continue;
      }

      const sourceFile: ts.SourceFile = parse(relativePath);

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (ts.isIdentifier(node) && node.text === "ClusterKeyAuthorization") {
          const parent: ts.Node = node.parent;

          if (
            ts.isPropertyAccessExpression(parent) &&
            parent.expression === node
          ) {
            used.add(parent.name.text);
          } else if (!ts.isImportClause(parent)) {
            // Passed along, stored, aliased or indexed: out of sight of the checks.
            otherwise.push(placeOf(relativePath, sourceFile, parent));
          }
        }

        ts.forEachChild(node, visit);
      };

      visit(sourceFile);
    }

    expect(otherwise).toEqual([]);
    expect(Array.from(used).sort()).toEqual(MEMBERS_USED_OUTSIDE);
  });
});

describe("only processes that can know the installation's key present it", () => {
  const presenters: Array<string> =
    productFilesWhoseCodeMatches(PRESENTING_CALL);

  test("the app's own code, nothing else: no Runner", () => {
    expect(presenters.length).toBeGreaterThan(0);
    expect(
      presenters.filter((relativePath: string): boolean => {
        return (
          !relativePath.startsWith("packages/App/") &&
          !relativePath.startsWith("packages/Common/")
        );
      }),
    ).toEqual([]);
  });

  test("every file that presents it is listed, with the installation's own address it calls", () => {
    expect(
      presenters.filter((relativePath: string): boolean => {
        return relativePath !== CLUSTER_KEY_AUTHORIZATION;
      }),
    ).toEqual(Object.keys(PRESENTERS).sort());

    for (const [relativePath, destination] of Object.entries(PRESENTERS)) {
      expect({ relativePath, callsIt: codeOf(relativePath) }).toEqual({
        relativePath,
        callsIt: expect.stringContaining(destination),
      });
    }
  });

  test("every file that presents it presents it in the header, never as a bare value", () => {
    expect(productFilesWhoseCodeMatches(BARE_KEY_CALL)).toEqual([
      CLUSTER_KEY_AUTHORIZATION,
    ]);
  });

  test("no frontend code presents it", () => {
    expect(
      presenters.filter((relativePath: string): boolean => {
        return (
          relativePath.includes("/src/") ||
          relativePath.startsWith("packages/Common/UI/") ||
          relativePath.endsWith(".tsx")
        );
      }),
    ).toEqual([]);
  });
});

/*
 * A ROUTE TAKES THE CLUSTER KEY ONLY BECAUSE ONEUPTIME CALLS IT.
 *
 * Each route that takes the key is called by one of OneUptime's own
 * services, named in CLUSTER_KEY_ROUTE_CALLERS with the address it calls,
 * and each file that presents the key presents it to such a route alone.
 */
describe("the routes that take the cluster key, and who calls them", () => {
  function routeKey(route: {
    file: string;
    method: string;
    path: string;
  }): string {
    return `${route.method} ${route.file} ${route.path}`;
  }

  test("every route that takes the key has a caller in the repository, and every listed caller's route exists", () => {
    const found: Array<string> = findClusterKeyRoutes().map(routeKey).sort();

    /*
     * A route the Enterprise Edition serves (ee/) is found only where ee/
     * is checked out - the Common Test job removes it - so its entry is
     * held to the route there. Its caller is core's, and is held to the
     * rest of these checks everywhere.
     */
    const hasEe: boolean = fs.existsSync(path.join(REPOSITORY_DIRECTORY, "ee"));
    const called: Array<string> = Array.from(
      new Set([
        ...CLUSTER_KEY_ROUTE_CALLERS.filter(
          (entry: ClusterKeyRouteCaller): boolean => {
            return hasEe || !entry.route.file.startsWith("ee/");
          },
        ).map((entry: ClusterKeyRouteCaller) => {
          return routeKey(entry.route);
        }),
        // The installation's own tools: the doctor's POST, the backup run's and the ingress's certificates.
        ...CLUSTER_KEY_ROUTE_TOOL_CALLERS.map(
          (entry: ClusterKeyRouteToolCaller): string => {
            return routeKey(entry.route);
          },
        ),
      ]),
    ).sort();

    expect(found.length).toBeGreaterThan(0);
    expect(called).toEqual(found);
  });

  test("every caller presents the key and calls the address listed for it", () => {
    for (const entry of CLUSTER_KEY_ROUTE_CALLERS) {
      const code: string = codeOf(entry.caller);

      expect({
        caller: entry.caller,
        presents: code.includes(
          "ClusterKeyAuthorization.getClusterKeyHeaders()",
        ),
        callsIt: code.includes(entry.calls),
      }).toEqual({ caller: entry.caller, presents: true, callsIt: true });
    }
  });

  test("every file that presents the key is the caller of a route that takes it", () => {
    const callers: Array<string> = Array.from(
      new Set(
        CLUSTER_KEY_ROUTE_CALLERS.map((entry: ClusterKeyRouteCaller) => {
          return entry.caller;
        }),
      ),
    ).sort();

    expect(callers).toEqual(Object.keys(PRESENTERS).sort());
  });

  test("every route that takes the key answers a POST, the method its callers send", () => {
    expect(
      findClusterKeyRoutes()
        .filter((route: ClusterKeyRoute): boolean => {
          return route.method !== "POST";
        })
        .map(routeKey),
    ).toEqual([]);
  });

  test("a route that hands the request's headers on to a project takes the key's headers out first", () => {
    expect(codeOf(WEBHOOK_TRIGGER)).toContain(
      '"request-headers": ClusterKeyAuthorization.withoutClusterKeyHeaders(req.headers)',
    );
    expect(codeOf(WEBHOOK_TRIGGER)).not.toContain(
      '"request-headers": req.headers',
    );
    expect(codeOf(INCOMING_REQUEST_INGEST)).toContain(
      "ClusterKeyAuthorization.withoutClusterKeyHeaders(req.headers)",
    );
    expect(codeOf(INCOMING_REQUEST_INGEST)).not.toMatch(
      /requestHeaders: Dictionary<string> = req\.headers/,
    );
  });

  test("every file that presents the key puts it in the headers of a POST it makes, once for each route it calls, and the POST keeps its redirects on its server", () => {
    const shapes: Record<string, Array<string>> = {};
    const expected: Record<string, Array<string>> = {};

    for (const relativePath of Object.keys(PRESENTERS)) {
      const sourceFile: ts.SourceFile = parse(relativePath);

      shapes[relativePath] = [];
      expected[relativePath] = CLUSTER_KEY_ROUTE_CALLERS.filter(
        (entry: ClusterKeyRouteCaller): boolean => {
          return entry.caller === relativePath;
        },
      ).map((): string => {
        return "the headers of an API.post that keeps its redirects on its server";
      });

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (
          ts.isCallExpression(node) &&
          node.expression.getText(sourceFile) ===
            "ClusterKeyAuthorization.getClusterKeyHeaders"
        ) {
          // ...ClusterKeyAuthorization.getClusterKeyHeaders(), in `headers: {}`
          const spread: ts.Node = node.parent;
          const headers: ts.Node = spread.parent;
          const property: ts.Node = headers.parent;
          const options: ts.Node = property.parent;
          const post: ts.Node = options.parent;

          const inPostHeaders: boolean =
            ts.isSpreadAssignment(spread) &&
            ts.isObjectLiteralExpression(headers) &&
            ts.isPropertyAssignment(property) &&
            property.name.getText(sourceFile) === "headers" &&
            ts.isObjectLiteralExpression(options) &&
            ts.isCallExpression(post) &&
            post.expression.getText(sourceFile) === "API.post" &&
            post.arguments[0] === options;

          const keepsItsRedirects: boolean =
            inPostHeaders &&
            keepsRedirectsOnServer(
              propertyOf(
                options as ts.ObjectLiteralExpression,
                "options",
                sourceFile,
              ),
              sourceFile,
            );

          shapes[relativePath]!.push(
            inPostHeaders && keepsItsRedirects
              ? "the headers of an API.post that keeps its redirects on its server"
              : inPostHeaders
                ? `${placeOf(relativePath, sourceFile, post)} follows redirects off its server`
                : placeOf(relativePath, sourceFile, post),
          );
        }

        ts.forEachChild(node, visit);
      };

      visit(sourceFile);
    }

    expect(shapes).toEqual(expected);
  });

  test("a route that takes the key hands none of the request's headers on: its file reads a header by name, if at all", () => {
    const handedOn: Array<string> = [];

    for (const relativePath of Array.from(
      new Set(
        findClusterKeyRoutes().map((route: ClusterKeyRoute): string => {
          return route.file;
        }),
      ),
    )) {
      const sourceFile: ts.SourceFile = parse(relativePath);

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (
          ts.isPropertyAccessExpression(node) &&
          ts.isIdentifier(node.expression) &&
          REQUEST_NAMES.includes(node.expression.text) &&
          ["headers", "rawHeaders", "headersDistinct"].includes(node.name.text)
        ) {
          const parent: ts.Node = node.parent;
          const byName: boolean =
            node.name.text === "headers" &&
            ((ts.isElementAccessExpression(parent) &&
              parent.expression === node) ||
              (ts.isPropertyAccessExpression(parent) &&
                parent.expression === node));

          if (!byName) {
            handedOn.push(placeOf(relativePath, sourceFile, parent));
          }
        }

        if (
          ts.isCallExpression(node) &&
          ts.isPropertyAccessExpression(node.expression) &&
          ts.isIdentifier(node.expression.expression) &&
          REQUEST_NAMES.includes(node.expression.expression.text) &&
          ["get", "header"].includes(node.expression.name.text) &&
          !node.arguments.every((argument: ts.Expression): boolean => {
            return ts.isStringLiteralLike(argument);
          })
        ) {
          handedOn.push(placeOf(relativePath, sourceFile, node));
        }

        ts.forEachChild(node, visit);
      };

      visit(sourceFile);
    }

    expect(handedOn).toEqual([]);
  });
});

/*
 * THE INSTALLATION'S OWN TOOLS PRESENT IT TO THEIR OWN ROUTES ALONE, AT THE
 * INSTALLATION'S OWN ADDRESSES.
 *
 * `npm run doctor` (Scripts/Install/Doctor.js) on a Docker Compose host -
 * or, when OneUptime is not ready at the ingress, inside the app's container
 * (Scripts/Install/DoctorInAppContainer.js, #12808) - HelmChart/Public/
 * diagnose.sh inside the app pod and `helm test`'s pod (#12858) ask the app
 * what is wrong with it, with the key the installation's own configuration
 * holds (CLUSTER_KEY_ROUTE_TOOL_CALLERS, #6826). The checks above read the
 * product's TypeScript and never see them, so these hold them at least as
 * strictly as the app's own callers: the key goes in the clusterkey header
 * of one POST, to the doctor's path - or the address check's, which
 * `npm run doctor` and diagnose.sh ask beside it (#12976), each from a
 * script of its own - or, for `npm run backup`'s report
 * (#7026), the backup run's, with a body that says how the run went, or,
 * for the ingress's certificate fetch (packages/Nginx/CertificateFetch.js,
 * #12140), the certificates', with a body that names the set it copies - at
 * an address of the installation itself (the server, or the app where the
 * ingress proxies every request to), in a request that follows no redirect
 * - never to HOST or any other address, never in a URL or a body - and to
 * no other route. It goes URI-encoded, as
 * ClusterKeyAuthorization.getClusterKey() presents the app's own key and
 * isAcceptedClusterKey compares what it is sent: the key as written is
 * refused whenever encoding changes it (+ / = @ & %, a space, a letter
 * beyond ASCII), and Node's http will not send a letter beyond Latin-1 in a
 * header at all. App's Tests/ClusterKey/ClusterKeyToolsOverHttp runs the
 * tools against that comparison. Nothing else outside the product's
 * TypeScript names the key's header, so a new script that presents it fails
 * here until it is listed and held to the same.
 */

// What a file's name says holds no text: images, fonts, sounds, video, archives.
const BINARY_FILE: RegExp =
  /\.(?:png|jpe?g|gif|webp|ico|bmp|avif|ttf|otf|woff2?|eot|wav|mp3|mp4|ogg|webm|zip|gz|tgz|tar|pdf|jar|wasm)$/i;

// The folders tests and their fixtures are kept in, as TagStripScan's isTestCode names them.
const TEST_FOLDER_NAMES: Array<string> = ["Tests", "tests", "__tests__"];
const TEST_FILE_NAME: RegExp = /\.(?:test|spec)\.[A-Za-z0-9]+$/;

// A chart's templates: what Helm renders into a cluster.
const CHART_TEMPLATE: RegExp = /^HelmChart\/(?:[^/]+\/)*templates\/[^/]+$/;

// The line a KEDA TriggerAuthentication of the chart names the key's header in.
const KEDA_KEY_PARAMETER: string = "- parameter: clusterkey";

// A ScaledObject's trigger that uses a TriggerAuthentication.
const KEDA_AUTHENTICATION_USE: RegExp = /^\s*authenticationRef\s*:/m;

// What makes a line of Markdown a request rather than words: an address, a command, a header flag.
const REQUEST_ON_A_LINE: RegExp =
  /https?:\/\/|\bcurl\b|\bwget\b|\bfetch\(|(?:^|\s)-H\b|--header\b/i;

// A fence that opens or closes a Markdown code block.
const MARKDOWN_FENCE: RegExp = /^\s*(?:```|~~~)/;

// The configured key's names: ONEUPTIME_SECRET, the chart's oneuptime-secret and oneuptimeSecret.
const CONFIGURED_KEY_NAME: RegExp = /oneuptime[-_]?secret/i;

// How Doctor.js makes its requests: with Node's http and https, which follow no redirect.
const NODE_HTTP_REQUEST: Record<string, string> = {
  request: "const request = given.request || defaultRequest;",
  client: 'const client = url.indexOf("https:") === 0 ? https : http;',
  http: 'const http = require("http");',
  https: 'const https = require("https");',
};

const DOCTOR_ROUTE_KEY: string =
  'POST packages/App/API/AdminHealth.ts "/doctor"';

// The support bundle the doctor's and diagnose.sh's --bundle put in their archive (#12797), beside the doctor's POST.
const SUPPORT_BUNDLE_ROUTE_KEY: string =
  'POST packages/App/API/AdminHealth.ts "/support-bundle"';

// `npm run backup` saying it ran (#7026): the other route a tool may call.
const BACKUP_RUN_ROUTE_KEY: string =
  'POST packages/App/API/AdminHealth.ts "/backup-run"';

// The ingress asking for the TLS certificates nginx serves (#12140): the third.
const INGRESS_CERTIFICATES_ROUTE_KEY: string =
  'POST packages/App/API/IngressCertificates.ts "/certificates"';

// The scheduled doctor saying what it saw on the host or in the cluster (#12820): the fifth.
const HOST_CHECKS_ROUTE_KEY: string =
  'POST packages/App/API/AdminHealth.ts "/host-checks"';

// What the proxy in front lets through (#12976): the sixth, beside the doctor's.
const ADDRESS_CHECK_ROUTE_KEY: string =
  'POST packages/App/API/AdminHealth.ts "/address-check"';

// The routes the installation's own tools call, and no others.
const TOOL_ROUTE_KEYS: Array<string> = [
  DOCTOR_ROUTE_KEY,
  SUPPORT_BUNDLE_ROUTE_KEY,
  BACKUP_RUN_ROUTE_KEY,
  INGRESS_CERTIFICATES_ROUTE_KEY,
  HOST_CHECKS_ROUTE_KEY,
  ADDRESS_CHECK_ROUTE_KEY,
];

// How the key travels: URI-encoded with JavaScript's own function, as getClusterKey() encodes it.
const URI_ENCODING: string = "encodeURIComponent";

// Where App/Index.ts mounts the router of each file the tools' routes are in, as it imports and mounts it.
const TOOL_ROUTE_MOUNTS: Record<
  string,
  { mount: string; imports: string; mounts: string }
> = {
  "packages/App/API/AdminHealth.ts": {
    mount: "/api/admin/health",
    imports: 'import AdminHealthAPI from "./API/AdminHealth";',
    mounts: 'expressApp.use("/api/admin/health", AdminHealthAPI);',
  },
  "packages/App/API/IngressCertificates.ts": {
    mount: "/api/ingress",
    imports: 'import IngressCertificatesAPI from "./API/IngressCertificates";',
    mounts: 'expressApp.use("/api/ingress", IngressCertificatesAPI);',
  },
};

function textOf(relativePath: string): string {
  return fs.readFileSync(path.join(REPOSITORY_DIRECTORY, relativePath), "utf8");
}

function oneLine(text: string): string {
  return text.split(/\s+/).join(" ").trim();
}

/*
 * Every file of the repository the checks above do not read - all but the
 * product's TypeScript under packages/ and ee/ - by its path from the root.
 * Hidden folders but .github (the workflows), and the folders of
 * dependencies, builds and test reports, hold none of the repository's own
 * files, and a binary file names nothing.
 */
function filesBesidesTheProductTypeScript(): Array<string> {
  const readAbove: Set<string> = new Set<string>(
    listProductFiles(REPOSITORY_DIRECTORY, ["packages", "ee"]).filter(
      (relativePath: string): boolean => {
        return CODE_FILE.test(relativePath);
      },
    ),
  );
  const files: Array<string> = [];

  const walk: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const fullPath: string = path.join(directory, entry.name);
      const relativePath: string = path
        .relative(REPOSITORY_DIRECTORY, fullPath)
        .split(path.sep)
        .join("/");

      if (entry.isDirectory()) {
        if (
          !SKIPPED_FOLDER_NAMES.has(entry.name) &&
          (!entry.name.startsWith(".") || entry.name === ".github")
        ) {
          walk(fullPath);
        }
      } else if (
        entry.isFile() &&
        !BINARY_FILE.test(entry.name) &&
        !readAbove.has(relativePath)
      ) {
        files.push(relativePath);
      }
    }
  };

  walk(REPOSITORY_DIRECTORY);

  return files.sort();
}

/*
 * The image checks CI runs (rust/scripts/check_image_*.py): each starts an
 * image beside stand-ins for the servers it talks to, and never ships. The
 * ingress's (check_image_ingress_certificates.py) reads the key the image's
 * certificate sidecar presents to its stand-in for the app, and presents
 * none itself.
 */
const IMAGE_CHECK: RegExp = /^rust\/scripts\/check_image_[a-z_]+\.py$/;

/*
 * A test, or a test's fixture or helper: a file in a Tests, tests or
 * __tests__ folder, a *.test.* or *.spec.* file, a file of packages/E2E, or
 * one of CI's image checks.
 */
function isTestFile(relativePath: string): boolean {
  const parts: Array<string> = relativePath.split("/");

  return (
    relativePath.startsWith("packages/E2E/") ||
    IMAGE_CHECK.test(relativePath) ||
    TEST_FILE_NAME.test(parts[parts.length - 1]!) ||
    parts.slice(0, -1).some((folder: string): boolean => {
      return TEST_FOLDER_NAMES.includes(folder);
    })
  );
}

/*
 * Documentation that names the key's header in words alone: each line of
 * it that names the header is outside a code block and asks nothing of any
 * address.
 */
function namesTheHeaderInWordsAlone(
  relativePath: string,
  text: string,
): boolean {
  if (!relativePath.endsWith(".md")) {
    return false;
  }

  let isInCodeBlock: boolean = false;

  for (const line of text.split("\n")) {
    if (MARKDOWN_FENCE.test(line)) {
      isInCodeBlock = !isInCodeBlock;
      continue;
    }

    if (
      CLUSTER_KEY_WORD.test(line) &&
      (isInCodeBlock || REQUEST_ON_A_LINE.test(line))
    ) {
      return false;
    }
  }

  return true;
}

// A chart template that names the key's header only as a KEDA TriggerAuthentication's parameter.
function namesTheHeaderAsAKedaParameterAlone(
  relativePath: string,
  text: string,
): boolean {
  return (
    CHART_TEMPLATE.test(relativePath) &&
    text
      .split("\n")
      .filter((line: string): boolean => {
        return CLUSTER_KEY_WORD.test(line);
      })
      .every((line: string): boolean => {
        return line.trim() === KEDA_KEY_PARAMETER;
      })
  );
}

/*
 * A tool's script - its file, or what one of its shell variables holds
 * (NAME='...') - and the shell around it: the tool's text without any of
 * the scripts listed for it (diagnose.sh's SERVER_FINDINGS_SCRIPT,
 * SUPPORT_BUNDLE_SCRIPT and ADDRESS_CHECK_SCRIPT), each of which is held to
 * the rules on its own. The tool's file as it is, unless a test hands it
 * another text.
 */
function scriptOfTool(
  entry: ClusterKeyRouteToolCaller,
  text: string = textOf(entry.tool),
): {
  script: string;
  shell: string;
} {
  if (entry.script === null) {
    return { script: text, shell: "" };
  }

  // The shell's single quotes hold it whole: it has none of its own (Tests/Ops/DiagnoseServerFindings).
  const assignmentOf: (script: string) => RegExpExecArray | null = (
    script: string,
  ): RegExpExecArray | null => {
    return new RegExp(`^${escapeRegExp(script)}='([^']*)'$`, "m").exec(text);
  };
  const assignment: RegExpExecArray | null = assignmentOf(entry.script);
  let shell: string = text;

  for (const listed of CLUSTER_KEY_ROUTE_TOOL_CALLERS) {
    const listedAssignment: RegExpExecArray | null =
      listed.tool === entry.tool && listed.script
        ? assignmentOf(listed.script)
        : null;

    if (listedAssignment) {
      shell = shell.replace(listedAssignment[0], "");
    }
  }

  return {
    script: assignment ? assignment[1]! : "",
    shell: assignment ? shell : text,
  };
}

// A listed tool caller as the tests name it: its tool, and the script of it that presents the key.
function nameOfToolCaller(entry: ClusterKeyRouteToolCaller): string {
  return entry.script ? `${entry.tool} ${entry.script}` : entry.tool;
}

// A property's name as written, when it is a name or a string; what it is otherwise.
function nameOfProperty(
  property: ts.ObjectLiteralElementLike,
  sourceFile: ts.SourceFile,
): string {
  if (
    ts.isPropertyAssignment(property) &&
    (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))
  ) {
    return property.name.text;
  }

  // A spread, a shorthand, a method or a computed name.
  return `(${property.getText(sourceFile).slice(0, 60)})`;
}

// Whether a binding - a name, or a destructuring - declares this name.
function bindsName(binding: ts.BindingName, name: string): boolean {
  if (ts.isIdentifier(binding)) {
    return binding.text === name;
  }

  const elements: ReadonlyArray<ts.ArrayBindingElement> = binding.elements;

  return elements.some((element: ts.ArrayBindingElement): boolean => {
    return !ts.isOmittedExpression(element) && bindsName(element.name, name);
  });
}

/*
 * What a name used at a node refers to, as JavaScript's scopes make it: a
 * parameter of an enclosing function, or a const, let, var, function or
 * class of the nearest enclosing block that declares it. Null when none
 * does.
 */
function declarationOf(name: string, from: ts.Node): ts.Node | null {
  for (let scope: ts.Node | undefined = from; scope; scope = scope.parent) {
    if (ts.isFunctionLike(scope)) {
      for (const parameter of scope.parameters) {
        if (bindsName(parameter.name, name)) {
          return parameter;
        }
      }
    }

    if (ts.isBlock(scope) || ts.isSourceFile(scope)) {
      for (const statement of scope.statements) {
        if (ts.isVariableStatement(statement)) {
          for (const declaration of statement.declarationList.declarations) {
            if (bindsName(declaration.name, name)) {
              return declaration;
            }
          }
        } else if (
          (ts.isFunctionDeclaration(statement) ||
            ts.isClassDeclaration(statement)) &&
          statement.name?.text === name
        ) {
          return statement;
        }
      }
    }
  }

  return null;
}

// The statement that makes a declaration, as written, on one line (its first `limit` characters).
function statementTextOf(
  declaration: ts.Node | null,
  sourceFile: ts.SourceFile,
  limit: number = 160,
): string {
  if (!declaration) {
    return "(not declared)";
  }

  let statement: ts.Node = declaration;

  while (
    statement.parent &&
    !ts.isBlock(statement.parent) &&
    !ts.isSourceFile(statement.parent)
  ) {
    statement = statement.parent;
  }

  return oneLine(statement.getText(sourceFile)).slice(0, limit);
}

// The parts of a condition that must all hold: `a && (b && !c)` is a, b and !c.
function conjunctsOf(expression: ts.Expression): Array<ts.Expression> {
  if (ts.isParenthesizedExpression(expression)) {
    return conjunctsOf(expression.expression);
  }

  if (
    ts.isBinaryExpression(expression) &&
    expression.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken
  ) {
    return [...conjunctsOf(expression.left), ...conjunctsOf(expression.right)];
  }

  return [expression];
}

// The nearest `if` a node sits in the then-branch of.
function ifGuarding(node: ts.Node): ts.IfStatement | undefined {
  for (let at: ts.Node | undefined = node; at; at = at.parent) {
    if (ts.isIfStatement(at) && isWithin(node, at.thenStatement)) {
      return at;
    }
  }

  return undefined;
}

function isWithin(node: ts.Node, ancestor: ts.Node): boolean {
  for (let at: ts.Node | undefined = node; at; at = at.parent) {
    if (at === ancestor) {
      return true;
    }
  }

  return false;
}

// Whether an identifier uses a name, rather than being a property's name or a declaration's own.
function usesAName(identifier: ts.Identifier): boolean {
  const parent: ts.Node = identifier.parent;

  return !(
    ((ts.isPropertyAccessExpression(parent) ||
      ts.isPropertyAssignment(parent) ||
      ts.isVariableDeclaration(parent) ||
      ts.isParameter(parent) ||
      ts.isFunctionDeclaration(parent) ||
      ts.isClassDeclaration(parent) ||
      ts.isMethodDeclaration(parent)) &&
      parent.name === identifier) ||
    (ts.isBindingElement(parent) &&
      (parent.name === identifier || parent.propertyName === identifier))
  );
}

// The names a declaration written on its own declares (const a = ...; const { b } = ...).
function namesDeclaredBy(line: string): Array<string> {
  const statement: ts.Statement | undefined = ts.createSourceFile(
    "line.js",
    line,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  ).statements[0];
  const names: Array<string> = [];

  const collect: (binding: ts.BindingName) => void = (
    binding: ts.BindingName,
  ): void => {
    if (ts.isIdentifier(binding)) {
      names.push(binding.text);
      return;
    }

    const elements: ReadonlyArray<ts.ArrayBindingElement> = binding.elements;

    for (const element of elements) {
      if (!ts.isOmittedExpression(element)) {
        collect(element.name);
      }
    }
  };

  if (statement && ts.isVariableStatement(statement)) {
    for (const declaration of statement.declarationList.declarations) {
      collect(declaration.name);
    }
  }

  return names;
}

/*
 * What is wrong with how a tool presents the key, against how it is listed:
 * nothing, or each rule it breaks. The tool's file as it is, unless a test
 * hands it another text.
 */
function problemsOfTool(
  entry: ClusterKeyRouteToolCaller,
  text?: string | undefined,
): Array<string> {
  const problems: Array<string> = [];
  const scripted: { script: string; shell: string } = scriptOfTool(
    entry,
    text === undefined ? textOf(entry.tool) : text,
  );
  const script: string = scripted.script;
  const shell: string = scripted.shell;

  if (!script.trim()) {
    return [`${entry.script || entry.tool} holds no script`];
  }

  const sourceFile: ts.SourceFile = ts.createSourceFile(
    entry.script ? `${entry.script}.js` : path.basename(entry.tool),
    script,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  );
  const code: string = ts
    .createPrinter({ removeComments: true })
    .printFile(sourceFile);
  const where: (node: ts.Node) => string = (node: ts.Node): string => {
    return placeOf(entry.script || entry.tool, sourceFile, node);
  };

  // The shell around a tool's script names neither the key's header nor the key.
  const shellCode: string = shell
    .split("\n")
    .filter((line: string): boolean => {
      return !line.trim().startsWith("#");
    })
    .join("\n");

  if (CLUSTER_KEY_WORD.test(shellCode) || CONFIGURED_KEY_NAME.test(shellCode)) {
    problems.push(
      `${entry.tool} names the key or its header outside ${entry.script}`,
    );
  }

  // The key's header: named once in the code, as one property of a request's headers.
  const mentions: number = (
    code.match(new RegExp(CLUSTER_KEY_WORD.source, "gi")) || []
  ).length;

  if (mentions !== 1) {
    problems.push(
      `its code names the key's header ${mentions} times, not once`,
    );
  }

  const headers: Array<ts.PropertyAssignment> = [];
  const keyReads: Array<ts.Node> = [];
  const fetchCalls: Array<ts.CallExpression> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isPropertyAssignment(node) &&
      CLUSTER_KEY_WORD.test(nameOfProperty(node, sourceFile))
    ) {
      headers.push(node);
    }

    if (
      (ts.isStringLiteralLike(node) && node.text === "ONEUPTIME_SECRET") ||
      (ts.isPropertyAccessExpression(node) &&
        node.name.text === "ONEUPTIME_SECRET")
    ) {
      keyReads.push(node);
    }

    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "fetch"
    ) {
      fetchCalls.push(node);
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  const header: ts.PropertyAssignment | undefined =
    headers.length === 1 ? headers[0] : undefined;

  if (!header) {
    problems.push(
      `its code has ${headers.length} properties named for the key's header, not one`,
    );
    return problems;
  }

  const headersObject: ts.Node = header.parent;
  const headersProperty: ts.Node = headersObject.parent;
  const options: ts.Node = headersProperty.parent;
  const request: ts.Node = options.parent;

  if (
    !ts.isObjectLiteralExpression(headersObject) ||
    !ts.isPropertyAssignment(headersProperty) ||
    nameOfProperty(headersProperty, sourceFile) !== "headers" ||
    !ts.isObjectLiteralExpression(options) ||
    !ts.isCallExpression(request) ||
    request.arguments.length !== 2 ||
    request.arguments[1] !== options
  ) {
    problems.push(
      `the key is not in the headers of a request's options: ${where(header)}`,
    );
    return problems;
  }

  /*
   * The clusterkey header, as ClusterKeyAuthorization reads it, and no
   * other - but the Host header of a tool listed with one, which names the
   * ingress by the name it serves OneUptime under (#10024).
   */
  const headerNames: Array<string> = headersObject.properties.map(
    (property: ts.ObjectLiteralElementLike): string => {
      return nameOfProperty(property, sourceFile);
    },
  );
  const listedHeaderNames: Array<string> = entry.host
    ? ["Host", "clusterkey"]
    : ["clusterkey"];

  if (headerNames.join(", ") !== listedHeaderNames.join(", ")) {
    problems.push(
      `its request's headers are ${headerNames.join(", ")}, not ${entry.host ? "the Host header and then the clusterkey header" : "the clusterkey header alone"}`,
    );
  }

  /*
   * The Host header's value: as listed, and made of the declarations listed
   * for it alone, each declared as written - the ingress's own name, which
   * changes nothing of where the request goes, never the key.
   */
  if (entry.host) {
    const hostHeader: ts.ObjectLiteralElementLike | undefined =
      headersObject.properties.find(
        (property: ts.ObjectLiteralElementLike): boolean => {
          return nameOfProperty(property, sourceFile) === "Host";
        },
      );
    const hostValue: ts.Expression | null =
      hostHeader && ts.isPropertyAssignment(hostHeader)
        ? hostHeader.initializer
        : null;

    if (!hostValue || hostValue.getText(sourceFile) !== entry.host.value) {
      problems.push(
        `its Host header is ${hostValue ? hostValue.getText(sourceFile) : "not a value of its own"}, not ${entry.host.value}`,
      );
    } else {
      const hostListedNames: Array<string> = [];

      for (const line of entry.host.declarations) {
        for (const name of namesDeclaredBy(line)) {
          hostListedNames.push(name);

          const written: string = statementTextOf(
            declarationOf(name, hostValue),
            sourceFile,
          );

          if (written !== oneLine(line)) {
            problems.push(
              `${name}, of the Host header, is declared as ${written}, not ${line}`,
            );
          }
        }
      }

      const hostNames: Array<string> = [];

      const collectHostNames: (node: ts.Node) => void = (
        node: ts.Node,
      ): void => {
        if (ts.isIdentifier(node) && usesAName(node)) {
          hostNames.push(node.text);
        }

        ts.forEachChild(node, collectHostNames);
      };

      collectHostNames(hostValue);

      for (const name of hostNames) {
        if (!hostListedNames.includes(name)) {
          problems.push(
            `the Host header is made of ${name}, which is not listed`,
          );
        }
      }
    }
  }

  /*
   * A POST to the address listed, with no body but the one listed - what
   * the tool says, never the key (the key's uses are held below).
   */
  const optionNames: Array<string> = options.properties
    .map((property: ts.ObjectLiteralElementLike): string => {
      return nameOfProperty(property, sourceFile);
    })
    .sort();
  const expectedOptionNames: Array<string> = (
    entry.client === "fetch"
      ? ["headers", "method", "redirect"]
      : ["headers", "method"]
  )
    .concat(entry.body ? ["body"] : [])
    .sort();

  if (optionNames.join(", ") !== expectedOptionNames.join(", ")) {
    problems.push(
      `its request's options are ${optionNames.join(", ")}, not ${expectedOptionNames.join(", ")}`,
    );
  }

  const optionText: (name: string) => string | null = (
    name: string,
  ): string | null => {
    for (const property of options.properties) {
      if (
        ts.isPropertyAssignment(property) &&
        nameOfProperty(property, sourceFile) === name
      ) {
        return property.initializer.getText(sourceFile);
      }
    }

    return null;
  };

  if (optionText("method") !== '"POST"') {
    problems.push(`its request is not a POST (method ${optionText("method")})`);
  }

  if (entry.body && optionText("body") !== entry.body) {
    problems.push(
      `its request's body is ${optionText("body")}, not ${entry.body}`,
    );
  }

  const address: ts.Expression = request.arguments[0]!;

  if (address.getText(sourceFile) !== entry.calls) {
    problems.push(
      `it presents the key to ${address.getText(sourceFile)}, not ${entry.calls}`,
    );
  }

  // The address: each name it is made of declared as listed - an address of the server itself, and the route's path.
  const listedNames: Array<string> = [];

  for (const line of entry.address) {
    for (const name of namesDeclaredBy(line)) {
      listedNames.push(name);

      const written: string = statementTextOf(
        declarationOf(name, request),
        sourceFile,
      );

      if (written !== oneLine(line)) {
        problems.push(
          `${name}, of the address it calls, is declared as ${written}, not ${line}`,
        );
      }
    }
  }

  const addressNames: Array<string> = [];

  const collectNames: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isIdentifier(node) && usesAName(node)) {
      addressNames.push(node.text);
    }

    ts.forEachChild(node, collectNames);
  };

  collectNames(address);

  for (const name of addressNames) {
    if (!listedNames.includes(name)) {
      problems.push(
        `the address it calls is made of ${name}, which is not listed`,
      );
    }
  }

  if (
    ![entry.calls, ...entry.address].some((text: string): boolean => {
      return text.includes(JSON.stringify(entry.path));
    })
  ) {
    problems.push(`the address it calls has no path ${entry.path}`);
  }

  // A request that follows no redirect, which would hand the header to wherever it points.
  const callee: string = request.expression.getText(sourceFile);

  if (entry.client === "fetch") {
    if (callee !== "fetch" || optionText("redirect") !== '"manual"') {
      problems.push(
        `its request is not a fetch that follows no redirect (${callee}, redirect ${optionText("redirect")})`,
      );
    }
  } else {
    const defaultRequest: ts.Node | null = declarationOf(
      "defaultRequest",
      request,
    );
    const clientRequests: Array<ts.CallExpression> = [];

    const findClientRequest: (node: ts.Node) => void = (
      node: ts.Node,
    ): void => {
      if (
        ts.isCallExpression(node) &&
        node.expression.getText(sourceFile) === "client.request"
      ) {
        clientRequests.push(node);
      }

      ts.forEachChild(node, findClientRequest);
    };

    if (defaultRequest) {
      findClientRequest(defaultRequest);
    }

    const clientRequest: ts.CallExpression | undefined =
      clientRequests.length === 1 ? clientRequests[0] : undefined;

    const made: Record<string, string> = {
      request: statementTextOf(declarationOf(callee, request), sourceFile),
      client: clientRequest
        ? statementTextOf(declarationOf("client", clientRequest), sourceFile)
        : "(no client.request in defaultRequest)",
      http: clientRequest
        ? statementTextOf(declarationOf("http", clientRequest), sourceFile)
        : "(no client.request in defaultRequest)",
      https: clientRequest
        ? statementTextOf(declarationOf("https", clientRequest), sourceFile)
        : "(no client.request in defaultRequest)",
    };

    for (const name of Object.keys(NODE_HTTP_REQUEST)) {
      if (made[name] !== NODE_HTTP_REQUEST[name]) {
        problems.push(
          `its request is not made with Node's http and https: ${name} is ${made[name]}, not ${NODE_HTTP_REQUEST[name]}`,
        );
      }
    }

    // fetch would follow a redirect to any address.
    for (const fetchCall of fetchCalls) {
      problems.push(`it calls fetch: ${where(fetchCall)}`);
    }
  }

  /*
   * The key as it travels: URI-encoded, as ClusterKeyAuthorization's
   * getClusterKey() presents the app's own and isAcceptedClusterKey compares
   * what it is sent. The header's value is a call of the global
   * encodeURIComponent on the key alone, whatever the tool is listed with,
   * and nothing else in the code names encodeURIComponent, so nothing
   * declares, shadows or replaces it.
   */
  const value: ts.Expression = header.initializer;
  const encoded: ts.Expression | null =
    ts.isCallExpression(value) &&
    value.questionDotToken === undefined &&
    ts.isIdentifier(value.expression) &&
    value.expression.text === URI_ENCODING &&
    value.arguments.length === 1 &&
    !ts.isSpreadElement(value.arguments[0]!)
      ? value.arguments[0]!
      : null;
  const encodings: number = (
    code.match(new RegExp(`\\b${URI_ENCODING}\\b`, "g")) || []
  ).length;

  if (!encoded) {
    problems.push(
      `it presents the key as ${value.getText(sourceFile)}, not URI-encoded as ${URI_ENCODING}(the key), as ClusterKeyAuthorization.getClusterKey() presents it`,
    );
  }

  if (encodings !== 1) {
    problems.push(
      `its code names ${URI_ENCODING} ${encodings} times, not once, where it encodes the key`,
    );
  }

  if (value.getText(sourceFile) !== entry.presents) {
    problems.push(
      `its header's value is ${value.getText(sourceFile)}, not ${entry.presents}`,
    );
  }

  // The key: read once, from the installation's own configuration, for the header alone.
  const presented: ts.Expression = encoded || value;
  let keyExpression: ts.Expression = presented;
  let keyDeclaration: ts.VariableDeclaration | null = null;

  if (ts.isIdentifier(presented)) {
    const declaration: ts.Node | null = declarationOf(
      presented.text,
      presented,
    );

    if (
      declaration &&
      ts.isVariableDeclaration(declaration) &&
      declaration.initializer &&
      ts.isIdentifier(declaration.name) &&
      (declaration.parent.flags & ts.NodeFlags.Const) !== 0
    ) {
      keyDeclaration = declaration;
      keyExpression = declaration.initializer;
    } else {
      problems.push(
        `the header's value is not a const: ${statementTextOf(declaration, sourceFile)}`,
      );
    }
  }

  // On one line: Prettier wraps a key expression too long for its line.
  const keyText: string = oneLine(keyExpression.getText(sourceFile));

  if (keyText !== entry.key) {
    problems.push(`it reads the key as ${keyText}, not ${entry.key}`);
  }

  if (keyReads.length !== 1 || !isWithin(keyReads[0]!, keyExpression)) {
    problems.push(
      `its code reads ONEUPTIME_SECRET ${keyReads.length} times, not once where it reads the key: ${keyReads.map(where).join("; ")}`,
    );
  }

  if (!keyDeclaration || !ts.isIdentifier(keyDeclaration.name)) {
    problems.push(
      `it presents the key without asking ${entry.check} first: the header's value is not a const it can ask about`,
    );
    return problems;
  }

  const name: string = keyDeclaration.name.text;
  const declaration: ts.VariableDeclaration = keyDeclaration;

  // Only the check made before the request, that there is a key that is no value this repository ships.
  const guard: ts.IfStatement | undefined = ifGuarding(request);

  /*
   * And the request is made only when the key is no such value (#7588):
   * in the then-branch of an `if` whose condition, a chain of &&, holds
   * !<check>(<the key>).
   */
  const isAskedFirst: boolean = (
    guard ? conjunctsOf(guard.expression) : []
  ).some((conjunct: ts.Expression): boolean => {
    if (
      !ts.isPrefixUnaryExpression(conjunct) ||
      conjunct.operator !== ts.SyntaxKind.ExclamationToken
    ) {
      return false;
    }

    const asked: ts.Expression = conjunct.operand;

    return (
      ts.isCallExpression(asked) &&
      asked.questionDotToken === undefined &&
      asked.expression.getText(sourceFile) === entry.check &&
      asked.arguments.length === 1 &&
      ts.isIdentifier(asked.arguments[0]!) &&
      asked.arguments[0].text === name &&
      declarationOf(name, asked.arguments[0]) === declaration
    );
  });

  if (!isAskedFirst) {
    problems.push(
      `it presents the key without asking ${entry.check} first: its request is not in the branch of an if whose condition holds !${entry.check}(${name})`,
    );
  }

  /*
   * The check is the one listed: declared in the script as written there
   * (diagnose.sh's copy of EnvironmentConfig.isShippedSecretValue, which a
   * test below runs beside the original), or else taken from
   * ReplacePlaceholderSecrets, whose rule Tests/Ops/ReplacePlaceholderSecrets
   * ties to EnvironmentConfig's.
   */
  const checkDeclaration: ts.Node | null = declarationOf(entry.check, request);

  if (entry.checkDeclaration) {
    const written: string = statementTextOf(
      checkDeclaration,
      sourceFile,
      Number.MAX_SAFE_INTEGER,
    );

    if (written !== oneLine(entry.checkDeclaration)) {
      problems.push(
        `${entry.check}, which it asks before the request, is declared as ${written.slice(0, 200)}, not ${entry.checkDeclaration}`,
      );
    }
  } else if (
    !checkDeclaration ||
    !ts.isVariableDeclaration(checkDeclaration) ||
    !ts.isObjectBindingPattern(checkDeclaration.name) ||
    checkDeclaration.initializer?.getText(sourceFile) !==
      'require("./ReplacePlaceholderSecrets")'
  ) {
    problems.push(
      `${entry.check}, which it asks before the request, is not ReplacePlaceholderSecrets': ${statementTextOf(checkDeclaration, sourceFile)}`,
    );
  }

  const checkUse: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isIdentifier(node) &&
      node.text === name &&
      node !== presented &&
      usesAName(node) &&
      declarationOf(name, node) === declaration
    ) {
      const parent: ts.Node = node.parent;
      const isTheCheck: boolean =
        guard !== undefined &&
        isWithin(node, guard.expression) &&
        ((ts.isBinaryExpression(parent) &&
          parent.operatorToken.kind ===
            ts.SyntaxKind.AmpersandAmpersandToken) ||
          (ts.isCallExpression(parent) &&
            parent.expression.getText(sourceFile) === entry.check &&
            parent.arguments.length === 1));

      if (!isTheCheck) {
        problems.push(
          `the key is used besides its header and the check before the request: ${where(parent)}`,
        );
      }
    }

    ts.forEachChild(node, checkUse);
  };

  checkUse(sourceFile);

  return problems;
}

/*
 * The copy a tool keeps of EnvironmentConfig.isShippedSecretValue, as its
 * script declares it, run on its own: null when the script declares none.
 */
function shippedValueCheckOfTool(
  entry: ClusterKeyRouteToolCaller,
): ((value: unknown) => boolean) | null {
  if (!entry.checkDeclaration) {
    return null;
  }

  const sourceFile: ts.SourceFile = ts.createSourceFile(
    `${entry.script || "tool"}.js`,
    scriptOfTool(entry).script,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  );
  let found: ts.VariableStatement | null = null;

  for (const statement of sourceFile.statements) {
    if (
      ts.isVariableStatement(statement) &&
      statement.declarationList.declarations.some(
        (declaration: ts.VariableDeclaration): boolean => {
          return bindsName(declaration.name, entry.check);
        },
      )
    ) {
      found = statement;
    }
  }

  if (!found) {
    return null;
  }

  return vm.runInNewContext(
    `(() => { ${found.getText(sourceFile)} return ${entry.check}; })()`,
  ) as (value: unknown) => boolean;
}

describe("the installation's own tools present the key to their own routes alone, at the installation's own addresses", () => {
  const tools: Array<string> = CLUSTER_KEY_ROUTE_TOOL_CALLERS.map(
    (entry: ClusterKeyRouteToolCaller): string => {
      return entry.tool;
    },
  );

  test("no file besides the product's TypeScript names the key's header but a listed tool, a test, documentation in words, or a KEDA parameter nothing uses", () => {
    const files: Array<string> = filesBesidesTheProductTypeScript();

    /*
     * A KEDA TriggerAuthentication of the chart hands a trigger the key as
     * its clusterkey parameter, which no ScaledObject uses: their triggers
     * read the app's metrics without one. Were one to use it, KEDA would
     * present the key, and it would need listing here as a tool does.
     */
    const isKedaAuthenticationUsed: boolean = files
      .filter((relativePath: string): boolean => {
        return CHART_TEMPLATE.test(relativePath);
      })
      .some((relativePath: string): boolean => {
        return KEDA_AUTHENTICATION_USE.test(textOf(relativePath));
      });

    const naming: Record<string, string> = {};

    for (const relativePath of files) {
      /*
       * Tests and their fixtures: they present the key only to servers
       * they start themselves (Tests/Ops runs the doctor and diagnose.sh's
       * script against one), and never ship.
       */
      if (isTestFile(relativePath)) {
        continue;
      }

      const text: string = textOf(relativePath);

      if (!CLUSTER_KEY_WORD.test(text)) {
        continue;
      }

      naming[relativePath] =
        relativePath === RUST_CLUSTER_KEY_MODULE
          ? "the Rust cluster-key module"
          : tools.includes(relativePath)
            ? "a listed tool"
            : namesTheHeaderInWordsAlone(relativePath, text)
              ? "documentation, in words"
              : !isKedaAuthenticationUsed &&
                  namesTheHeaderAsAKedaParameterAlone(relativePath, text)
                ? "a KEDA parameter nothing uses"
                : "names the key's header: list it in CLUSTER_KEY_ROUTE_TOOL_CALLERS and hold it to the tools' rules, or take the header out";
    }

    // Guards the guard: the walk reads Scripts/ and HelmChart/, and finds every listed tool.
    expect(files.length).toBeGreaterThan(1000);
    expect(
      tools.filter((tool: string): boolean => {
        return naming[tool] !== "a listed tool";
      }),
    ).toEqual([]);

    expect(
      Object.keys(naming).filter((relativePath: string): boolean => {
        return naming[relativePath]!.startsWith("names the key's header");
      }),
    ).toEqual([]);
  });

  test("each tool presents the key only in the clusterkey header of one POST to its route's path, at an address of the installation itself, following no redirect, read from the installation's own configuration and URI-encoded as the app presents and compares its own", () => {
    const problems: Record<string, Array<string>> = {};
    const expected: Record<string, Array<string>> = {};

    // By the tool and its script: diagnose.sh has three (#12797, #12976).
    for (const entry of CLUSTER_KEY_ROUTE_TOOL_CALLERS) {
      problems[nameOfToolCaller(entry)] = problemsOfTool(entry);
      expected[nameOfToolCaller(entry)] = [];
    }

    expect(Object.keys(problems)).toHaveLength(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.length,
    );

    expect(tools.length).toBeGreaterThan(0);
    expect(problems).toEqual(expected);

    // The encoding the tools are held to is the app's own: getClusterKey(), which isAcceptedClusterKey compares with.
    const presentsItsOwn: string =
      (
        codeOf(CLUSTER_KEY_AUTHORIZATION).split(
          "public static getClusterKey(): string {",
        )[1] || ""
      ).split("}")[0] || "";

    expect(oneLine(presentsItsOwn)).toBe(
      `return ${URI_ENCODING}(ClusterKeyAuthorization.getInstallationClusterKey());`,
    );
  });

  /*
   * #7588: diagnose.sh's pod scripts ask the app nothing when the pod's key
   * is one the app refuses from every caller, nor do `helm test` and the
   * doctor's scripts inside the app's container - for its checks and for
   * the support bundle (#12797) - nor does the ingress's certificate fetch,
   * which copies the certificates from the database instead (#12140), nor
   * the quickstart's doctor (#12818), nor the chart's scheduled doctor,
   * which reports nothing then (#12820), nor a Kubernetes install's backup
   * check-in (#12904). None can import EnvironmentConfig, so each keeps a
   * copy of isShippedSecretValue: run here beside the original, over the
   * values this repository ships and keys an operator chooses, so the
   * copies never drift apart from it.
   */
  test("diagnose.sh's pod scripts, helm test, the doctor's scripts in the app's container, the quickstart's doctor, the chart's scheduled doctor, the ingress's certificate fetch and the backup check-in hold back exactly the keys the app refuses, by EnvironmentConfig's own rule", () => {
    const placeholders: Array<string> = textOf("config.example.env")
      .split("\n")
      .filter((line: string): boolean => {
        return !line.trim().startsWith("#") && line.includes("=");
      })
      .map((line: string): string => {
        return line.slice(line.indexOf("=") + 1).trim();
      })
      .filter((value: string): boolean => {
        return value.includes("change-this");
      });

    expect(placeholders.length).toBeGreaterThan(0);

    const values: Array<unknown> = [
      undefined,
      null,
      "",
      " ",
      "\n",
      "secret",
      " secret ",
      "secret\n",
      "Secret",
      "secretive",
      "please-change-this-to-random-value",
      "please-change-this-to-random-value-2",
      "probe-1-please-change-this-to-random-value",
      "Please-Change-This-To-Random-Value",
      "3b9f1c7e5a2d48f6b0e9c3a7d1f5b8e2",
      "Ab+c/d=e@f&g%h",
      "clé-du-cluster-ä-ø-漢字-🔑",
      ...placeholders,
    ];

    const copies: Array<ClusterKeyRouteToolCaller> =
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return Boolean(entry.checkDeclaration);
        },
      );

    expect(copies.map(nameOfToolCaller)).toEqual([
      "HelmChart/Public/diagnose.sh SERVER_FINDINGS_SCRIPT",
      "HelmChart/Public/diagnose.sh SUPPORT_BUNDLE_SCRIPT",
      // Its address check's script (#12976), with a copy of its own.
      "HelmChart/Public/diagnose.sh ADDRESS_CHECK_SCRIPT",
      "HelmChart/Public/oneuptime/files/helm-test.js",
      "Scripts/Install/DoctorInAppContainer.js",
      "Scripts/Install/SupportBundleInAppContainer.js",
      "Scripts/Install/QuickstartDoctor.js",
      "HelmChart/Public/oneuptime/files/scheduled-doctor.js",
      "packages/Nginx/CertificateFetch.js",
      "packages/App/scripts/backup-check-in.js",
    ]);

    for (const entry of copies) {
      const check: ((value: unknown) => boolean) | null =
        shippedValueCheckOfTool(entry);

      expect({
        tool: nameOfToolCaller(entry),
        declares: check !== null,
      }).toEqual({
        tool: nameOfToolCaller(entry),
        declares: true,
      });

      for (const value of values) {
        expect({ value, refused: check!(value) }).toEqual({
          value,
          refused: isShippedSecretValue(value as string | null | undefined),
        });
      }
    }
  });

  // Guards the guard: each rule above fails a tool that breaks it.
  describe("a tool that breaks a rule fails it", () => {
    const diagnose: ClusterKeyRouteToolCaller =
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return entry.tool === "HelmChart/Public/diagnose.sh";
        },
      )!;
    // diagnose.sh's other pod script, which asks for the support bundle (#12797).
    const diagnoseBundle: ClusterKeyRouteToolCaller =
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return entry.script === "SUPPORT_BUNDLE_SCRIPT";
        },
      )!;
    const supportBundle: ClusterKeyRouteToolCaller =
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return entry.tool === "Scripts/Install/SupportBundle.js";
        },
      )!;
    const doctor: ClusterKeyRouteToolCaller =
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return entry.tool === "Scripts/Install/Doctor.js";
        },
      )!;
    const ingress: ClusterKeyRouteToolCaller =
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return entry.tool === "packages/Nginx/CertificateFetch.js";
        },
      )!;

    const changed: (
      entry: ClusterKeyRouteToolCaller,
      from: string,
      to: string,
    ) => string = (
      entry: ClusterKeyRouteToolCaller,
      from: string,
      to: string,
    ): string => {
      const text: string = textOf(entry.tool);

      if (text.split(from).length - 1 === 1) {
        return text.replace(from, to);
      }

      /*
       * Within the entry's own script, when another of the tool's scripts
       * says the same (diagnose.sh's, #12797, #12976): the change applies
       * where it is meant to, once.
       */
      const script: string = scriptOfTool(entry, text).script;

      expect(script.split(from).length - 1).toBe(1);

      return text.replace(script, (): string => {
        return script.replace(from, (): string => {
          return to;
        });
      });
    };

    test("as they are, they break none", () => {
      expect(diagnose.script).toBe("SERVER_FINDINGS_SCRIPT");
      expect(problemsOfTool(diagnose)).toEqual([]);
      expect(problemsOfTool(diagnoseBundle)).toEqual([]);
      expect(problemsOfTool(doctor)).toEqual([]);
      expect(problemsOfTool(supportBundle)).toEqual([]);
      expect(problemsOfTool(ingress)).toEqual([]);
    });

    /*
     * The ingress's certificate fetch (#12140) holds the key wherever the
     * ingress runs, and asks the app with it every minute: each rule holds
     * it too.
     */
    test("the ingress's certificate fetch following a redirect", () => {
      expect(
        problemsOfTool(
          ingress,
          changed(ingress, 'redirect: "manual",', 'redirect: "follow",'),
        ),
      ).toEqual(
        expect.arrayContaining([
          'its request is not a fetch that follows no redirect (fetch, redirect "follow")',
        ]),
      );
    });

    test("the ingress's certificate fetch asking for the certificates at the address OneUptime is served under", () => {
      expect(
        problemsOfTool(
          ingress,
          changed(
            ingress,
            'const appHost = process.env.SERVER_APP_HOSTNAME || "app";',
            'const appHost = process.env.HOST || "app";',
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          'appHost, of the address it calls, is declared as const appHost = process.env.HOST || "app";, not const appHost = process.env.SERVER_APP_HOSTNAME || "app";',
        ]),
      );
    });

    test("the ingress's certificate fetch presenting the key without asking whether the app refuses it", () => {
      expect(
        problemsOfTool(
          ingress,
          changed(ingress, "if (!isShippedSecretValue(secret)) {", "{"),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isShippedSecretValue first: its request is not in the branch of an if whose condition holds !isShippedSecretValue(secret)",
        ]),
      );
    });

    test("the ingress's certificate fetch with a copy of the rule that lets a shipped value through", () => {
      expect(
        problemsOfTool(
          ingress,
          changed(ingress, '    trimmed === "secret" ||\n', ""),
        ).join("\n"),
      ).toContain(
        "isShippedSecretValue, which it asks before the request, is declared as",
      );
    });

    test("the ingress's certificate fetch sending the key in its body too", () => {
      expect(
        problemsOfTool(
          ingress,
          changed(
            ingress,
            "JSON.stringify({ set: set, etag: etag })",
            "JSON.stringify({ set: set, etag: etag, key: secret })",
          ),
        ).join("\n"),
      ).toContain(
        "the key is used besides its header and the check before the request",
      );
    });

    /*
     * The Host header beside the key's names the ingress by the name it
     * serves OneUptime under (#10024): any other value, or one made of
     * anything but its listed declaration, fails.
     */
    test("npm run doctor sending the key with a Host header of another value", () => {
      expect(
        problemsOfTool(
          doctor,
          changed(
            doctor,
            "headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },",
            'headers: { Host: settings.get("HOST"), clusterkey: encodeURIComponent(secret) },',
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          'its Host header is settings.get("HOST"), not ingressHost',
        ]),
      );
    });

    test("npm run doctor naming the Host header from a declaration other than the listed one", () => {
      expect(
        problemsOfTool(
          doctor,
          changed(
            doctor,
            'const ingressHost = ingress ? ingress.host : "localhost";',
            'const ingressHost = String(settings.get("HOST") || "localhost");',
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          'ingressHost, of the Host header, is declared as const ingressHost = String(settings.get("HOST") || "localhost");, not const ingressHost = ingress ? ingress.host : "localhost";',
        ]),
      );
    });

    test("npm run doctor sending another header beside the key's", () => {
      expect(
        problemsOfTool(
          doctor,
          changed(
            doctor,
            "headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },",
            "headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret), Referer: ingressUrl },",
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          "its request's headers are Host, clusterkey, Referer, not the Host header and then the clusterkey header",
        ]),
      );
    });

    test("a tool listed without a Host header that sends one fails, as before", () => {
      const withoutHost: ClusterKeyRouteToolCaller = {
        ...doctor,
        host: undefined,
      };

      expect(problemsOfTool(withoutHost)).toEqual(
        expect.arrayContaining([
          "its request's headers are Host, clusterkey, not the clusterkey header alone",
        ]),
      );
    });

    test("diagnose.sh presenting the key without asking whether the app refuses it", () => {
      expect(
        problemsOfTool(
          diagnose,
          changed(diagnose, "if (!isShippedSecretValue(secret)) {", "{"),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isShippedSecretValue first: its request is not in the branch of an if whose condition holds !isShippedSecretValue(secret)",
        ]),
      );
    });

    test("diagnose.sh asking only in the other branch", () => {
      expect(
        problemsOfTool(
          diagnose,
          changed(
            diagnose,
            "if (!isShippedSecretValue(secret)) {",
            "if (isShippedSecretValue(secret)) {",
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isShippedSecretValue first: its request is not in the branch of an if whose condition holds !isShippedSecretValue(secret)",
        ]),
      );
    });

    test("diagnose.sh with a copy of the rule that lets a shipped value through", () => {
      expect(
        problemsOfTool(
          diagnose,
          changed(diagnose, 'trimmed === "" || trimmed === "secret" || ', ""),
        ).join("\n"),
      ).toContain(
        "isShippedSecretValue, which it asks before the request, is declared as",
      );
    });

    test("diagnose.sh presenting the key as the environment holds it, with nothing to ask about", () => {
      expect(
        problemsOfTool(
          diagnose,
          changed(
            diagnose,
            "headers: { clusterkey: encodeURIComponent(secret) },",
            'headers: { clusterkey: encodeURIComponent(process.env.ONEUPTIME_SECRET || "") },',
          ),
        ).join("\n"),
      ).toContain("it presents the key without asking isShippedSecretValue");
    });

    test("diagnose.sh's bundle script presenting the key without asking whether the app refuses it", () => {
      expect(
        problemsOfTool(
          diagnoseBundle,
          changed(diagnoseBundle, "if (!isShippedSecretValue(key)) {", "{"),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isShippedSecretValue first: its request is not in the branch of an if whose condition holds !isShippedSecretValue(key)",
        ]),
      );
    });

    test("diagnose.sh's bundle script using the key besides its header and the check", () => {
      expect(
        problemsOfTool(
          diagnoseBundle,
          changed(
            diagnoseBundle,
            "console.log(JSON.stringify(bundle, null, 2));",
            "console.log(JSON.stringify(bundle, null, 2) + key);",
          ),
        ).join("\n"),
      ).toContain(
        "the key is used besides its header and the check before the request",
      );
    });

    test("diagnose.sh naming the key in the shell around its script", () => {
      expect(
        problemsOfTool(
          diagnose,
          changed(
            diagnose,
            'SERVER_ADDRESS_PROOF=""',
            'SERVER_ADDRESS_PROOF=""\nKEY_IN_THE_SHELL="$(kc_exec "$pod" printenv ONEUPTIME_SECRET)"',
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          "HelmChart/Public/diagnose.sh names the key or its header outside SERVER_FINDINGS_SCRIPT",
        ]),
      );
    });

    test("diagnose.sh using the key besides its header and the check", () => {
      expect(
        problemsOfTool(
          diagnose,
          changed(
            diagnose,
            'console.log("VERSION|" + clean(answer.version && answer.version.current));',
            'console.log("VERSION|" + clean(answer.version && answer.version.current) + secret);',
          ),
        ).join("\n"),
      ).toContain(
        "the key is used besides its header and the check before the request",
      );
    });

    // The address check's scripts (#12976): diagnose.sh's third, and npm run doctor's own file.
    test("diagnose.sh's address check presenting the key without asking whether the app refuses it, or naming it in the shell beside it", () => {
      const addressCheck: ClusterKeyRouteToolCaller =
        CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
          (entry: ClusterKeyRouteToolCaller): boolean => {
            return entry.script === "ADDRESS_CHECK_SCRIPT";
          },
        )!;

      expect(problemsOfTool(addressCheck)).toEqual([]);
      expect(
        problemsOfTool(
          addressCheck,
          changed(addressCheck, "if (!isShippedSecretValue(secret)) {", "{"),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isShippedSecretValue first: its request is not in the branch of an if whose condition holds !isShippedSecretValue(secret)",
        ]),
      );
      expect(
        problemsOfTool(
          addressCheck,
          changed(
            addressCheck,
            "ADDRESS_CHECK_RAN=false",
            'ADDRESS_CHECK_RAN=false\nKEY_IN_THE_SHELL="$(kc_exec "$pod" printenv ONEUPTIME_SECRET)"',
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          "HelmChart/Public/diagnose.sh names the key or its header outside ADDRESS_CHECK_SCRIPT",
        ]),
      );
    });

    test("npm run doctor's address check presenting the key at HOST, or with a client that follows redirects", () => {
      const addressCheck: ClusterKeyRouteToolCaller =
        CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
          (entry: ClusterKeyRouteToolCaller): boolean => {
            return entry.tool === "Scripts/Install/DoctorAddressCheck.js";
          },
        )!;

      expect(problemsOfTool(addressCheck)).toEqual([]);
      expect(
        problemsOfTool(
          addressCheck,
          changed(
            addressCheck,
            "return request(`${ingressUrl}${ADDRESS_CHECK_PATH}`, {",
            'return request(`${settings.get("HOST")}${ADDRESS_CHECK_PATH}`, {',
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          'it presents the key to `${settings.get("HOST")}${ADDRESS_CHECK_PATH}`, not `${ingressUrl}${ADDRESS_CHECK_PATH}`',
        ]),
      );
      expect(
        problemsOfTool(
          addressCheck,
          changed(
            addressCheck,
            'const client = url.indexOf("https:") === 0 ? https : http;',
            "const client = followRedirects;",
          ),
        ).join("\n"),
      ).toContain("its request is not made with Node's http and https");
    });

    test("npm run doctor presenting the key without asking whether it is a placeholder", () => {
      expect(
        problemsOfTool(
          doctor,
          changed(
            doctor,
            "if (ready && ready.status === 200 && secret && !isPlaceholderValue(secret)) {",
            "if (ready && ready.status === 200 && secret) {",
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isPlaceholderValue first: its request is not in the branch of an if whose condition holds !isPlaceholderValue(secret)",
        ]),
      );
    });

    test("npm run doctor -- --bundle presenting the key without asking whether it is a placeholder", () => {
      expect(
        problemsOfTool(
          supportBundle,
          changed(
            supportBundle,
            "if (secret && !isPlaceholderValue(secret)) {",
            "if (secret) {",
          ),
        ),
      ).toEqual(
        expect.arrayContaining([
          "it presents the key without asking isPlaceholderValue first: its request is not in the branch of an if whose condition holds !isPlaceholderValue(secret)",
        ]),
      );
    });

    test("npm run doctor asking a check of its own instead of ReplacePlaceholderSecrets'", () => {
      expect(
        problemsOfTool(
          doctor,
          changed(
            doctor,
            "\n  isPlaceholderValue,\n",
            "\n  isPlaceholderValue: _isPlaceholderValue,\n",
          ).replace(
            '} = require("./FollowIngressPort");',
            '} = require("./FollowIngressPort");\nconst isPlaceholderValue = () => false;',
          ),
        ).join("\n"),
      ).toContain(
        "isPlaceholderValue, which it asks before the request, is not ReplacePlaceholderSecrets'",
      );
    });
  });

  test("the tools call the doctor's POST, the support bundle's, the address check's, the backup run's, the host checks' or the ingress's certificates, and no other route that takes the key", () => {
    // The tools' routes, which the route finder finds, and nothing else.
    for (const entry of CLUSTER_KEY_ROUTE_TOOL_CALLERS) {
      expect({
        tool: entry.tool,
        route: `${entry.route.method} ${entry.route.file} ${entry.route.path}`,
      }).toEqual({
        tool: entry.tool,
        route: expect.stringMatching(
          new RegExp(
            `^(?:${TOOL_ROUTE_KEYS.map((key: string): string => {
              return escapeRegExp(key);
            }).join("|")})$`,
          ),
        ),
      });
    }

    /*
     * Only the doctor's and diagnose.sh's --bundle ask for the support
     * bundle (#12797): inside the app pod, at the ingress, and inside the
     * app's container when the ingress does not answer.
     */
    expect(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return (
            `${entry.route.method} ${entry.route.file} ${entry.route.path}` ===
            SUPPORT_BUNDLE_ROUTE_KEY
          );
        },
      ).map(nameOfToolCaller),
    ).toEqual([
      "HelmChart/Public/diagnose.sh SUPPORT_BUNDLE_SCRIPT",
      "Scripts/Install/SupportBundle.js",
      "Scripts/Install/SupportBundleInAppContainer.js",
    ]);

    /*
     * Only the backup script, and a Kubernetes install's backup check-in
     * (#12904), tell the server a backup ran.
     */
    expect(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return (
            `${entry.route.method} ${entry.route.file} ${entry.route.path}` ===
            BACKUP_RUN_ROUTE_KEY
          );
        },
      ).map((entry: ClusterKeyRouteToolCaller): string => {
        return entry.tool;
      }),
    ).toEqual([
      "Scripts/Install/BackupScriptRun.js",
      "packages/App/scripts/backup-check-in.js",
    ]);

    // Only the ingress asks for the certificates nginx serves.
    expect(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return (
            `${entry.route.method} ${entry.route.file} ${entry.route.path}` ===
            INGRESS_CERTIFICATES_ROUTE_KEY
          );
        },
      ).map((entry: ClusterKeyRouteToolCaller): string => {
        return entry.tool;
      }),
    ).toEqual(["packages/Nginx/CertificateFetch.js"]);

    // Only the scheduled doctor says what it saw on the host or in the cluster.
    expect(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return (
            `${entry.route.method} ${entry.route.file} ${entry.route.path}` ===
            HOST_CHECKS_ROUTE_KEY
          );
        },
      ).map((entry: ClusterKeyRouteToolCaller): string => {
        return entry.tool;
      }),
    ).toEqual([
      "Scripts/Install/HostChecksReport.js",
      "HelmChart/Public/oneuptime/files/scheduled-doctor.js",
    ]);

    /*
     * Only `npm run doctor` and diagnose.sh ask what the proxy in front lets
     * through (#12976), each from a script of its own.
     */
    expect(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
        (entry: ClusterKeyRouteToolCaller): boolean => {
          return (
            `${entry.route.method} ${entry.route.file} ${entry.route.path}` ===
            ADDRESS_CHECK_ROUTE_KEY
          );
        },
      ).map(nameOfToolCaller),
    ).toEqual([
      "HelmChart/Public/diagnose.sh ADDRESS_CHECK_SCRIPT",
      "Scripts/Install/DoctorAddressCheck.js",
    ]);

    for (const key of TOOL_ROUTE_KEYS) {
      expect(
        findClusterKeyRoutes().map((route: ClusterKeyRoute): string => {
          return `${route.method} ${route.file} ${route.path}`;
        }),
      ).toContain(key);
    }

    // At its path on the app: where App/Index.ts mounts its file's router, then the route's.
    const index: string = codeOf("packages/App/Index.ts");

    for (const file of Object.keys(TOOL_ROUTE_MOUNTS)) {
      expect({
        file,
        imports: index.includes(TOOL_ROUTE_MOUNTS[file]!.imports),
      }).toEqual({ file, imports: true });
      expect({
        file,
        mounts: index.includes(TOOL_ROUTE_MOUNTS[file]!.mounts),
      }).toEqual({ file, mounts: true });
    }

    for (const entry of CLUSTER_KEY_ROUTE_TOOL_CALLERS) {
      const mounted: { mount: string } | undefined =
        TOOL_ROUTE_MOUNTS[entry.route.file];

      expect({ tool: entry.tool, path: entry.path }).toEqual({
        tool: entry.tool,
        path: `${mounted ? mounted.mount : "(a file App/Index.ts mounts no router of)"}${JSON.parse(entry.route.path) as string}`,
      });
    }

    // No tool names the address of a route the app's own services call.
    const otherAddresses: Array<string> = CLUSTER_KEY_ROUTE_CALLERS.map(
      (entry: ClusterKeyRouteCaller): string => {
        return entry.calls;
      },
    )
      .filter((calls: string): boolean => {
        return calls.startsWith('"') && calls.endsWith('"');
      })
      .map((calls: string): string => {
        return JSON.parse(calls) as string;
      });

    expect(otherAddresses.length).toBeGreaterThan(5);

    for (const tool of tools) {
      const text: string = textOf(tool);

      expect({
        tool,
        names: otherAddresses.filter((address: string): boolean => {
          return text.includes(address);
        }),
      }).toEqual({ tool, names: [] });
    }
  });
});

/*
 * NOT ONE GUESS AFTER ANOTHER.
 *
 * Whichever route a request reaches, and wherever it carries the key, the
 * check it goes through compares the key, then counts a wrong one for the
 * client and refuses a client that sent too many - before the request is
 * answered as right or wrong (WrongClusterKeyLimit). ClusterKeyWrongKeys
 * drives the rule; this holds every route to the one place it is kept.
 */
describe("every check counts the different wrong keys a client sends, in one place", () => {
  // Calling next, writing to res or answering through Response.
  const ANSWERS_A_REQUEST: RegExp = /\b(?:next|res)\(|Response\./;

  // The bodies of a file's methods (ClusterKeyAuthorization's unless named), comments removed, on one line each.
  function methodBodies(
    relativePath: string = CLUSTER_KEY_AUTHORIZATION,
  ): Record<string, string> {
    const sourceFile: ts.SourceFile = ts.createSourceFile(
      path.basename(relativePath),
      codeOf(relativePath),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TS,
    );
    const bodies: Record<string, string> = {};

    const visit: (node: ts.Node) => void = (node: ts.Node): void => {
      if (
        ts.isMethodDeclaration(node) &&
        ts.isIdentifier(node.name) &&
        node.body
      ) {
        bodies[node.name.text] = node.body
          .getText(sourceFile)
          .split(/\s+/)
          .join(" ");
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);

    return bodies;
  }

  test("its one check hands the request to authorize, and nothing else answers it", () => {
    const bodies: Record<string, string> = methodBodies();

    // No check but the one ClusterKeyRoutes finds routes handed.
    expect(
      Object.keys(bodies).filter((name: string): boolean => {
        return name.startsWith("isAuthorized");
      }),
    ).toEqual(CLUSTER_KEY_MIDDLEWARES);

    for (const check of CLUSTER_KEY_MIDDLEWARES) {
      expect({ check, body: bodies[check] }).toEqual({
        check,
        body: expect.stringContaining(
          "return await ClusterKeyAuthorization.authorize({",
        ),
      });
      expect({
        check,
        answers: ANSWERS_A_REQUEST.test(bodies[check]!),
      }).toEqual({
        check,
        answers: false,
      });
    }
  });

  test("authorize compares the key, then asks WrongClusterKeyLimit, before it answers the key as wrong or lets the request through", () => {
    const authorize: string = methodBodies()["authorize"] || "";

    const compared: number = authorize.indexOf(
      "const isAccepted: boolean = ClusterKeyAuthorization.isAcceptedClusterKey(presented);",
    );
    // Asked for every key it compared, the right one too: never skipped.
    const asked: number = authorize.indexOf(
      "const refusal: WrongClusterKeyRefusal | null = await WrongClusterKeyLimit.check({ req: req, wrongKey: isAccepted ? null : ClusterKeyAuthorization.getWrongKeyDigest(presented), });",
    );
    const refused: number = authorize.indexOf(
      "if (refusal) { ClusterKeyAuthorization.setRetryAfter(res, refusal.retryAfterSeconds); return Response.sendErrorResponse(req, res, new TooManyRequestsException(WRONG_CLUSTER_KEYS_MESSAGE)); }",
    );
    const answeredWrong: number = authorize.indexOf(
      "new BadDataException(INVALID_CLUSTER_KEY_MESSAGE)",
    );
    const letThrough: number = authorize.indexOf("return next();");

    expect(compared).toBeGreaterThan(-1);
    expect(asked).toBeGreaterThan(compared);
    expect(refused).toBeGreaterThan(asked);
    expect(answeredWrong).toBeGreaterThan(refused);
    expect(letThrough).toBeGreaterThan(refused);

    // Nothing between the comparison and the question answers the request.
    expect(authorize.slice(compared, asked)).not.toMatch(
      /\bnext\(|Response\.send/,
    );

    // Asked once.
    expect(authorize.split("WrongClusterKeyLimit.check(")).toHaveLength(2);
  });

  test("what is counted of a wrong key is its HMAC under the installation's key, and anything that is not text is one value", () => {
    const digest: string = methodBodies()["getWrongKeyDigest"] || "";

    expect(digest).toContain(
      'return crypto .createHmac("sha256", ClusterKeyAuthorization.getClusterKey()) .update(presented, "utf8") .digest("hex");',
    );
    expect(digest).toContain(
      'if (typeof presented !== "string") { return NOT_TEXT_WRONG_KEY; }',
    );
  });

  test("only ClusterKeyAuthorization asks WrongClusterKeyLimit, from authorize alone", () => {
    expect(
      productFilesWhoseCodeMatches(/\bWrongClusterKeyLimit\.check\(/),
    ).toEqual([CLUSTER_KEY_AUTHORIZATION]);
    expect(
      productFilesWhoseCodeMatches(/\bWrongClusterKeyLimit\b/).filter(
        (relativePath: string): boolean => {
          return relativePath !== WRONG_CLUSTER_KEY_LIMIT;
        },
      ),
    ).toEqual([CLUSTER_KEY_AUTHORIZATION]);

    const bodies: Record<string, string> = methodBodies();

    expect(
      Object.keys(bodies).filter((name: string): boolean => {
        return bodies[name]!.includes("WrongClusterKeyLimit.check(");
      }),
    ).toEqual(["authorize"]);
  });

  test("WrongClusterKeyLimit counts through WrongKeyLimit, which counts through ClientRateLimitCounter, so a client is its address and its /64", () => {
    const code: string = codeOf(WRONG_CLUSTER_KEY_LIMIT);

    expect(code).toContain("const LIMIT: WrongKeyLimit = new WrongKeyLimit({");
    expect(code).toContain(
      "return await LIMIT.check({ req: data.req, wrongKey: data.wrongKey });",
    );
    expect(code).not.toMatch(/\bclusterkey\b/i);

    const core: string = codeOf(WRONG_KEY_LIMIT);

    expect(core).toContain("ClientRateLimitCounter.countDifferent<string>({");
    expect(core).toContain("value: data.wrongKey,");
    expect(core).not.toMatch(/\bclusterkey\b/i);
  });

  test("a key from a private network address is never counted, nor refused: WrongKeyLimit leaves such a client alone before it counts anything, for every limit built on it", () => {
    const check: string = methodBodies(WRONG_KEY_LIMIT)["check"] || "";

    const placed: number = check.indexOf(
      "const clientIp: string = WrongKeyLimit.getClientIp(data.req);",
    );
    const leftAlone: number = check.indexOf(
      "if (WrongKeyLimit.isPrivateNetworkAddress(clientIp)) { return null; }",
    );
    const counted: number = check.indexOf(
      "ClientRateLimitCounter.countDifferent<string>({",
    );

    expect(placed).toBeGreaterThan(-1);
    expect(leftAlone).toBeGreaterThan(placed);
    expect(counted).toBeGreaterThan(leftAlone);

    // Nothing is read, counted or answered for the client before that.
    expect(check.slice(0, leftAlone)).not.toMatch(
      /\bawait\b|ClientRateLimitCounter|logger\./,
    );

    // The cluster key's limit is one of those limits, asked with no way around the rule.
    expect(codeOf(WRONG_CLUSTER_KEY_LIMIT)).toContain(
      "const LIMIT: WrongKeyLimit = new WrongKeyLimit({",
    );

    /*
     * The private networks are listed once, in Utils/PrivateNetworkAddress,
     * which the Health page's report of shared addresses reads too: no rate
     * limit keeps a list of its own, and WrongKeyLimit asks that one.
     */
    expect(productFilesWhoseCodeMatches(/\bnew net\.BlockList\(/)).toEqual([
      "packages/Common/Server/Utils/PrivateNetworkAddress.ts",
    ]);
    expect(
      methodBodies(WRONG_KEY_LIMIT)["isPrivateNetworkAddress"] || "",
    ).toContain("return isPrivateNetworkAddress(address);");
    expect(codeOf(WRONG_KEY_LIMIT)).toContain(
      'import { isPrivateNetworkAddress } from "../PrivateNetworkAddress";',
    );
  });
});

describe("the cluster key an installation that kept a shipped value presents", () => {
  test("is derived from TokenSigningKey, never from ENCRYPTION_SECRET or the configured value", () => {
    const code: string = codeOf(CLUSTER_KEY_AUTHORIZATION);

    expect(code).toContain(
      "TokenSigningKey.deriveKey(INSTALLATION_CLUSTER_KEY_LABEL)",
    );
    expect(code).not.toMatch(/\bEncryptionSecret\b/);
  });

  test("a shipped value is refused before the key it is compared with is even read", () => {
    const code: string = codeOf(CLUSTER_KEY_AUTHORIZATION);
    const accepted: string =
      code.split("public static isAcceptedClusterKey(")[1] || "";
    const refusal: number = accepted.indexOf(
      "if (ClusterKeyAuthorization.isShippedClusterKey(presented)) {",
    );
    const expected: number = accepted.indexOf(
      "ClusterKeyAuthorization.getClusterKey()",
    );

    expect(refusal).toBeGreaterThan(-1);
    expect(expected).toBeGreaterThan(refusal);
    expect(accepted).toContain("crypto.timingSafeEqual(");
  });
});

/*
 * NOTHING ELSE CAN MAKE THE KEY AN INSTALLATION DERIVES FOR ITSELF.
 *
 * An installation that kept a shipped value presents HMAC-SHA256(its token
 * signing key, INSTALLATION_CLUSTER_KEY_LABEL). That is the installation's own
 * only while nothing hands anybody an HMAC of the signing key over that label:
 * so the signing key is used only by the modules listed above, each signing
 * text that can never equal the label, and the label is written once.
 */
describe("the key an installation derives for itself is made nowhere else", () => {
  test("only the listed modules use the token signing key", () => {
    expect(productFilesWhoseCodeMatches(TOKEN_SIGNING_KEY_USE)).toEqual(
      [...TOKEN_SIGNING_KEY_USERS].sort(),
    );
  });

  test("its label is written in ClusterKeyAuthorization alone, once", () => {
    const writers: Array<string> = productFilesWhoseCodeMatches(
      new RegExp(escapeRegExp(INSTALLATION_CLUSTER_KEY_LABEL)),
    );

    expect(writers).toEqual([CLUSTER_KEY_AUTHORIZATION]);
    expect(
      codeOf(CLUSTER_KEY_AUTHORIZATION).split(INSTALLATION_CLUSTER_KEY_LABEL),
    ).toHaveLength(2);
  });

  test("its label holds no dot and no colon, so no JWT and no project SSO confirmation is signed over it", () => {
    expect(INSTALLATION_CLUSTER_KEY_LABEL).toMatch(LABEL_SHAPE);
  });
});

// A Rust file of the product's: rust/'s or ee/Rust's, not a test.
function isRustProductFile(relativePath: string): boolean {
  return (
    (relativePath.startsWith("rust/") || relativePath.startsWith("ee/Rust/")) &&
    relativePath.endsWith(".rs") &&
    !isTestFile(relativePath)
  );
}

describe("the Rust codebase presents the cluster key through one module alone, refusing shipped secrets and redirects", () => {
  test("only the centralized Rust cluster-key module names the header, and enforces shipped-secret refusal, URI encoding, and no redirects", () => {
    const rustFiles: Array<string> =
      filesBesidesTheProductTypeScript().filter(isRustProductFile);

    const rustFilesNamingHeader: Array<string> = rustFiles.filter(
      (relativePath: string): boolean => {
        return CLUSTER_KEY_WORD.test(textOf(relativePath));
      },
    );

    expect(rustFilesNamingHeader).toEqual([RUST_CLUSTER_KEY_MODULE]);

    const moduleText: string = textOf(RUST_CLUSTER_KEY_MODULE);

    expect(moduleText).toContain("reqwest::redirect::Policy::none()");
    expect(moduleText).toContain("is_shipped_secret_value");
    expect(moduleText).toContain("encode_cluster_key_header_value");
    expect(moduleText).toContain("client.post(");
    expect(moduleText).not.toContain("client.get(");
  });

  test("only listed Rust presenters call post_internal_with_cluster_key", () => {
    const rustCallers: Array<string> = filesBesidesTheProductTypeScript()
      .filter((relativePath: string): boolean => {
        return (
          isRustProductFile(relativePath) &&
          relativePath !== RUST_CLUSTER_KEY_MODULE &&
          relativePath !== "rust/crates/ou-http-kit/src/lib.rs"
        );
      })
      .filter((relativePath: string): boolean => {
        return textOf(relativePath).includes("post_internal_with_cluster_key");
      })
      .sort();

    expect(rustCallers).toEqual([...RUST_CLUSTER_KEY_PRESENTERS].sort());
  });
});

/*
 * What is wrong with the Rust files `texts` holds, by path, that name the
 * header or its encoder: each must be a listed checker, which builds no HTTP
 * client, or a listed sender, which builds its own with no redirect
 * followed or, among the install tools, sends through theirs.
 */
function rustClusterKeyRefusals(texts: Map<string, string>): Array<string> {
  const refusals: Array<string> = [];
  const toolsFollowNoRedirect: boolean = (
    texts.get(RUST_INSTALL_TOOLS_HTTP) || ""
  ).includes(RUST_NO_REDIRECT);

  for (const [relativePath, text] of texts) {
    if (!RUST_CLUSTER_KEY_NAMES.test(text)) {
      continue;
    }

    if (RUST_CLUSTER_KEY_CHECKERS.includes(relativePath)) {
      if (RUST_HTTP_CLIENT.test(text)) {
        refusals.push(
          `${relativePath} is a checker that makes requests: list it as a sender`,
        );
      }
    } else if (RUST_CLUSTER_KEY_SENDERS.includes(relativePath)) {
      const throughTheTools: boolean =
        relativePath.startsWith("rust/crates/ou-ops/src/") &&
        RUST_INSTALL_TOOLS_USE.test(text) &&
        toolsFollowNoRedirect;

      if (!text.includes(RUST_NO_REDIRECT) && !throughTheTools) {
        refusals.push(
          `${relativePath} is a sender whose client may follow a redirect`,
        );
      }
    } else {
      refusals.push(
        `${relativePath} names the header or its encoder, and is neither a listed checker nor a listed sender`,
      );
    }
  }

  return refusals;
}

describe("every Rust sender of the cluster key is listed and refuses redirects, as Node's do", () => {
  test("each Rust file outside the HTTP kit that names the header or its encoder is a listed checker or a listed sender, and keeps to what it is", () => {
    const texts: Map<string, string> = new Map<string, string>(
      filesBesidesTheProductTypeScript()
        .filter((relativePath: string): boolean => {
          return (
            isRustProductFile(relativePath) &&
            !relativePath.startsWith("rust/crates/ou-http-kit/")
          );
        })
        .map((relativePath: string): [string, string] => {
          return [relativePath, textOf(relativePath)];
        }),
    );

    expect(rustClusterKeyRefusals(texts)).toEqual([]);

    // Each listed file still names one: the lists hold no file that left.
    for (const listed of [
      ...RUST_CLUSTER_KEY_CHECKERS,
      ...RUST_CLUSTER_KEY_SENDERS,
    ]) {
      expect([
        listed,
        RUST_CLUSTER_KEY_NAMES.test(texts.get(listed) || ""),
      ]).toEqual([listed, true]);
    }
  });

  test("a Rust file that breaks those rules fails them", () => {
    const naming: string = "use ou_http_kit::CLUSTER_KEY_HEADER;\n";
    const ownClient: string =
      "let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build()?;\n";
    const tools: Map<string, string> = new Map<string, string>([
      [
        RUST_INSTALL_TOOLS_HTTP,
        "reqwest::Client::builder().redirect(Policy::none())",
      ],
    ]);

    // A file of none of the lists.
    expect(
      rustClusterKeyRefusals(
        new Map<string, string>([["rust/crates/ou-new/src/lib.rs", naming]]),
      ),
    ).toEqual([
      "rust/crates/ou-new/src/lib.rs names the header or its encoder, and is neither a listed checker nor a listed sender",
    ]);

    // A sender whose client follows redirects.
    const sender: string = RUST_CLUSTER_KEY_SENDERS[0]!;
    expect(
      rustClusterKeyRefusals(
        new Map<string, string>([[sender, naming + ownClient]]),
      ),
    ).toEqual([]);
    expect(
      rustClusterKeyRefusals(
        new Map<string, string>([
          [sender, naming + "let client = reqwest::Client::new();\n"],
        ]),
      ),
    ).toEqual([`${sender} is a sender whose client may follow a redirect`]);

    // An install tool sends through the tools' client, while it follows no redirect.
    const tool: string = "rust/crates/ou-ops/src/report.rs";
    const throughTheTools: string =
      naming + "use crate::http::{ask, Request};\n";
    expect(
      rustClusterKeyRefusals(
        new Map<string, string>([...tools, [tool, throughTheTools]]),
      ),
    ).toEqual([]);
    expect(
      rustClusterKeyRefusals(
        new Map<string, string>([
          [RUST_INSTALL_TOOLS_HTTP, "reqwest::Client::builder()"],
          [tool, throughTheTools],
        ]),
      ),
    ).toEqual([`${tool} is a sender whose client may follow a redirect`]);

    // A checker that makes requests.
    const checker: string = RUST_CLUSTER_KEY_CHECKERS[0]!;
    expect(
      rustClusterKeyRefusals(
        new Map<string, string>([[checker, naming + ownClient]]),
      ),
    ).toEqual([
      `${checker} is a checker that makes requests: list it as a sender`,
    ]);
  });
});
