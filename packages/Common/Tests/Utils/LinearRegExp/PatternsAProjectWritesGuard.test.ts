import { listProductFiles } from "../../Helpers/CodeScanning";
import { REPOSITORY_DIRECTORY } from "../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * ---------------------------------------------------------------------------
 * A PATTERN A PROJECT'S PEOPLE WRITE RUNS ON THE LINEAR-TIME MATCHER.
 *
 * JavaScript's RegExp backtracks: a pattern such as (a+)+$ takes time that
 * doubles with every character of a text it does not match. The patterns a
 * project's people write - rule and grouping patterns, custom scrub rules,
 * metric pipeline filters, LIKE filters, grok - run on the servers, workers
 * and ingest every project shares, so they run on Utils/LinearRegExp
 * (getLinearRegExp), in time in line with the text they read.
 *
 * This guard reads the code the servers, workers and probes run - every
 * product file of packages/ and ee/ but what a feature set bundles for a
 * browser or a phone (its src/, beside its esbuild.config.js), which runs on
 * the device that opens it - and finds each RegExp built from text not
 * written in its file: a parameter, a field, a value read from somewhere.
 * Each file that builds one is listed below with how many it builds and
 * what they are built from. A new one fails here until it is moved onto the
 * linear-time matcher or listed with what it is built from.
 *
 * A string's match, matchAll and search build a RegExp too, from a text
 * they are handed: "title.match(rule.pattern)" runs the rule's pattern on
 * JavaScript's own engine as surely as new RegExp would. So each such call
 * whose argument is not a pattern written in its file is found as well, and
 * listed with what it reads as a pattern.
 * ---------------------------------------------------------------------------
 */

const CODE_FILE: RegExp = /\.(?:ts|tsx|js|jsx|mjs|cjs)$/;

// A module constant, by this code's naming: SECRET_BODY_PATTERN.
const CONSTANT_NAME: RegExp = /^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)*$/;

// A feature set's own source folder: packages/App/FeatureSet/<name>/src/.
const FEATURE_SET_SOURCE: RegExp = /^packages\/App\/FeatureSet\/([^/]+)\/src\//;

// ee/ is removed before the Common Test job runs; its files are read when it is there.
const EE_IS_CHECKED_OUT: boolean = fs.existsSync(
  path.join(REPOSITORY_DIRECTORY, "ee"),
);

interface BuiltPattern {
  file: string;
  line: number;
  // The text the RegExp is built from, as the code writes it.
  argument: string;
}

interface ListedFile {
  file: string;
  count: number;
  // What the file builds its patterns from.
  builtFrom: string;
}

const LISTED: ReadonlyArray<ListedFile> = [
  {
    file: "packages/App/FeatureSet/APIReference/Service/DataTypeDetail.ts",
    count: 1,
    builtFrom: "a type name of TypeToDocPath, checked to be letters only",
  },
  {
    file: "packages/App/FeatureSet/Workflow/Utils/SecretRedaction.ts",
    count: 1,
    builtFrom: "secret values, each escaped with escapeRegExp to match itself",
  },
  {
    file: "packages/Common/Server/Infrastructure/Postgres/OnlineDdl.ts",
    count: 1,
    builtFrom:
      "DELETE or UPDATE, and the referential actions REFERENTIAL_ACTION lists, to read a foreign key's definition as pg_get_constraintdef writes it",
  },
  {
    file: "packages/Common/Server/Infrastructure/Postgres/QueryPropertyNames.ts",
    count: 1,
    builtFrom:
      "the aliases of a query TypeORM builds - entity and relation names - each escaped with escapeRegExp to match itself, as TypeORM's own function builds it",
  },
  {
    file: "packages/Common/Server/Types/MarkdownDocsExtensions.ts",
    count: 1,
    builtFrom: "the container names DOCS_CONTAINER_NAMES lists",
  },
  {
    file: "packages/Common/Server/Utils/AI/AIRunOutputReadFilter.ts",
    count: 1,
    builtFrom:
      "the names of the SQL parameters it and PrivateRecordReadFilter make up, a prefix and ten random letters (Text.generateRandomText), to write them as positional parameters",
  },
  {
    file: "packages/Common/Server/Utils/AI/Eval/DataSecurity/DataSecurityEval.ts",
    count: 2,
    builtFrom:
      "the mustMatch and mustNotMatch patterns of the Data Security AI eval's own cases (DataSecurityEvalCases, written in code), held to the fix a model proposed: no project writes them",
  },
  {
    file: "packages/Common/Server/Utils/AI/Toolbox/Serializer.ts",
    count: 1,
    builtFrom:
      "a copy of one of its own redaction rules' pattern literals (REDACTION_RULES), with their flags, to read a tool result with its percent-escapes read (#11031): no project writes them",
  },
  {
    file: "packages/Common/Server/Utils/AnalyticsDatabase/Statement.ts",
    count: 1,
    builtFrom: "a count of spaces",
  },
  {
    file: "packages/Common/Server/Utils/DataObservability/DataCheckValidation.ts",
    count: 1,
    builtFrom:
      "a Format Mismatch check's pattern, whose syntax JavaScript checks; it is never run here, but in the project's own database (DataCheckSql: !~ or NOT REGEXP)",
  },
  {
    file: "packages/Common/Server/Utils/DataSource/SqlQueryGuard.ts",
    count: 1,
    builtFrom: "the keywords FORBIDDEN_KEYWORDS lists",
  },
  {
    file: "packages/Common/Server/Utils/LogRedaction.ts",
    count: 1,
    builtFrom: "the secret words the file lists",
  },
  {
    file: "packages/Common/Server/Utils/Mcp/McpOAuthSecret.ts",
    count: 1,
    builtFrom: "the token prefixes PREFIX_BY_TOKEN_TYPE lists",
  },
  {
    file: "packages/Common/Server/Utils/Monitor/MonitorPayloadRedaction.ts",
    count: 1,
    builtFrom: "the address prefixes its callers name: monitor, workflow",
  },
  {
    file: "packages/Common/Server/Utils/SecretPatternRules.ts",
    count: 2,
    builtFrom:
      "the patterns of SecretPatterns.json, the repository's own list of the setting names that hold secrets and the secrets found in text, which the support bundles share (#12797): written by OneUptime, never by a project's people, and held by SecretPatterns.test.ts and TokenPatternsGuard",
  },
  {
    file: "packages/Common/Server/Utils/Telemetry/ExceptionGrouping.ts",
    count: 1,
    builtFrom:
      "the placeholders the normalizer folds a value into, which the file lists (FOLDED_VALUE_PLACEHOLDERS), each escaped with escapeRegExp to match itself",
  },
  {
    file: "packages/Common/Server/Utils/VM/VMAPI.ts",
    count: 1,
    builtFrom: "a random slot marker of letters and digits",
  },
  {
    file: "packages/Common/Types/DataSecurity/ScanWarnings.ts",
    count: 1,
    builtFrom:
      "a scan warning's own template (SCAN_WARNINGS, written in code): its English escaped, each value a pattern of this file's, to read a stored warning back (#10930): no project writes them",
  },
  {
    file: "packages/Common/Types/Host/AndroidAgentPermissions.ts",
    count: 1,
    builtFrom:
      "the adb names of the grants AndroidAgentPermission lists (READ_LOGS, READ_DROPBOX_DATA, GET_USAGE_STATS), letters and underscores only, to read the missing grants the Android agent reports - the same test getStatusSql writes for Postgres",
  },
  {
    file: "packages/Common/Types/HtmlMarkup.ts",
    count: 1,
    builtFrom: "the element names NAMED_ELEMENTS lists",
  },
  {
    file: "packages/Common/Types/NoBreakSpaces.ts",
    count: 1,
    builtFrom:
      "the spaces the file writes from its own characters and the English duration words ENGLISH_DURATION_WORDS lists (second, minutes, hr ...), letters only",
  },
  {
    file: "packages/Common/Types/OnCallDutyPolicy/OnCallLogLine.ts",
    count: 1,
    builtFrom:
      "the record kinds ON_CALL_POLICY_RUN_RECORD_KINDS lists (incident, alert and their episodes), letters and spaces only, to read back the observer line getOnCallObserverPageSeenMessage writes",
  },
  {
    file: "packages/Common/Types/StorageArray/StorageArrayMetricUnitUtil.ts",
    count: 1,
    builtFrom:
      "the unit rules of the storage platforms OneUptime ships (StorageArrayPlatform.unitRules, such as NetApp ONTAP's ONTAP_UNIT_RULES, pattern strings written in code), run only on a metric name that starts with that platform's own prefix (#11001): no project writes them",
  },
  {
    file: "packages/Common/Types/Telemetry/ScrubRule.ts",
    count: 1,
    builtFrom: "a copy of one of the built-in scrub patterns",
  },
  {
    file: "packages/Common/UI/Components/Feed/FeedOptions.ts",
    count: 1,
    builtFrom: "the words EVENT_TYPE_WORDS lists",
  },
  {
    file: "packages/Common/UI/Components/Workflow/WebhookTriggerPanel.tsx",
    count: 1,
    builtFrom: "the HTTP method names WEBHOOK_TRIGGER_HTTP_METHODS lists",
  },
  {
    file: "packages/Common/Utils/AI/MeaningMatch.ts",
    count: 1,
    builtFrom:
      "the concept patterns MEANING_CONCEPTS lists, each a pattern literal, made global to count its matches",
  },
  {
    file: "packages/Common/Utils/AiRemediation/KubectlOutputRedactor.ts",
    count: 7,
    builtFrom:
      "the file's JSON string forms, quote marks, tool names and flag letters",
  },
  {
    file: "packages/Common/Utils/AiRemediation/Resource/ProxmoxCommandPolicy.ts",
    count: 1,
    builtFrom: "the reads GUEST_AGENT_READS lists",
  },
  {
    file: "packages/Common/Utils/AiRemediation/Resource/ResourceOutputRedactor.ts",
    count: 7,
    builtFrom:
      "the file's JSON string forms, quote marks, tool names and flag letters",
  },
  {
    file: "packages/Common/Utils/AiRemediation/Resource/XcpNgCommandPolicy.ts",
    count: 1,
    builtFrom:
      "a /regular expression/ in an xo-cli filter OneUptime AI writes, at most MAX_XO_FILTER_REGEX_CHARS long and refused by describeUnsafeRegex when a repeated group repeats itself or it holds a back-reference, whose syntax JavaScript checks; it is never run here, and Xen Orchestra runs the filter",
  },
  {
    file: "packages/Common/Utils/Call/CallSpeech.ts",
    count: 1,
    builtFrom:
      "a project's record number prefixes (NumberPrefix: at most 20 letters, digits and - _ . : # /), each escaped with escapeRegExp to match itself, then a run of digits - literals, nothing repeated inside a repetition - run on a call's sentences",
  },
  {
    file: "packages/Common/Utils/DataSecurity/DetectorPrefilter.ts",
    count: 1,
    builtFrom:
      "a data type's pattern, a detector's own or one a project wrote, whose syntax JavaScript checks before toRe2Prefilter writes it as an RE2 expression; it is never run here, and ClickHouse runs the expression",
  },
  {
    file: "packages/Common/Utils/DeveloperDocs/TerraformSchema.ts",
    count: 1,
    builtFrom: "the words TERRAFORM_MIXED_CASE_WORDS lists",
  },
  {
    file: "packages/Common/Utils/LinearRegExp/LinearRegExp.ts",
    count: 1,
    builtFrom:
      "a pattern whose syntax JavaScript checks, for its own error message; it is never run",
  },
  {
    file: "packages/Common/Utils/LogQL/LogQLPipeline.ts",
    count: 1,
    builtFrom:
      "the escape character (String.fromCharCode(27), which no-control-regex keeps out of a pattern literal) and the parameters and letter of an ANSI escape sequence, for LogQL's decolorize; a query's own line and label patterns run on PromQLRegex",
  },
  {
    file: "packages/Common/Utils/Metrics/RetiredCloudMetricMoves.ts",
    count: 1,
    builtFrom:
      "the Pub/Sub response labels PUBSUB_RESPONSE_LABELS lists (response_code, response_class), to find one named in a read's filter",
  },
  {
    file: "packages/Common/Utils/Monitor/MonitorSecretTotp.ts",
    count: 1,
    builtFrom:
      "a one-time code a check made from a monitor's TOTP secret, checked to be digits only first, to take it out of what the check reports",
  },
  {
    file: "packages/Common/Utils/Monitor/StatusChangeNotes.ts",
    count: 1,
    builtFrom:
      "the note templates STATUS_CHANGE_NOTES lists, OneUptime's own: their words escaped with escapeRegExp, each value bounded (MAX_VALUE_LENGTH) or of its shape, and a value named twice matched by a back-reference, which the linear-time matcher refuses; run only on a stored note of at most MAX_NOTE_LENGTH",
  },
  {
    file: "packages/Common/Utils/PromQL/RE2UnicodeClass.ts",
    count: 1,
    builtFrom:
      "a Unicode property escape, \\p{gc=...} or \\p{sc=...}, of a category or script name the file lists (Go's tables), never a pattern's text; run on one character at a time, to read which characters the table holds",
  },
  {
    file: "packages/Common/Utils/SecurityEvent/SecurityUserErasureUnnaming.ts",
    count: 1,
    builtFrom:
      "the indicator types ThreatIntelIndicatorType lists, and the word indicator, each escaped with escapeRegExp to match itself, to read a threat intel match's (type, confidence N) (#11447)",
  },
  {
    file: "packages/Common/Utils/Telemetry/LogErrorPattern.ts",
    count: 1,
    builtFrom: "the rules LOG_ERROR_PATTERN_RULES lists",
  },
  {
    file: "packages/Home/Static/js/book-reader-core.js",
    count: 1,
    builtFrom: "a chapter number",
  },
  {
    file: "packages/Home/Static/js/getCookies.js",
    count: 1,
    builtFrom: "a cookie name the site's own scripts pass",
  },
  {
    file: "packages/Home/Utils/Claims.ts",
    count: 1,
    builtFrom: "the edition and sign-on names the file lists",
  },
  {
    file: "packages/Probe/Utils/Monitors/SyntheticRuntime/PlaywrightCapabilityBroker.ts",
    count: 1,
    builtFrom:
      "a synthetic monitor script's own argument, in the process of that one run, which the probe stops at the run's time limit",
  },
  {
    file: "packages/Runner/Utils/ReproductionVerification.ts",
    count: 1,
    builtFrom:
      "the pattern literals the file lists - ASSERTION_PATTERNS, TEST_CASE_DECLARATION_PATTERNS and the rules of SKIP_DIRECTIVE_RULES, EMPTY_OR_TAUTOLOGY_RULES and SWALLOWED_EXCEPTION_RULES - each built again with the g flag to count its matches",
  },
];

/*
 * Calls of match, matchAll or search, with one argument, that is not a
 * pattern written in the file: what each file's calls read as a pattern.
 */
const LISTED_PATTERN_ARGUMENTS: ReadonlyArray<ListedFile> = [
  {
    file: "packages/App/FeatureSet/Notification/Services/EmailEvents/EmailEventReader.ts",
    count: 1,
    builtFrom:
      "the SMTP status code patterns the file writes (ENHANCED_CODE, REPLY_CODE), pattern literals of bounded quantifiers, run over what a mail service said of a bounce (#12950)",
  },
  {
    file: "packages/Common/Server/Utils/AI/Eval/Benchmark/BenchmarkScorer.ts",
    count: 1,
    builtFrom:
      "the citation marker pattern InvestigationReport writes (getCitationMarkerRegex), a pattern literal",
  },
  {
    file: "packages/Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewDataImpact.ts",
    count: 1,
    builtFrom:
      "the migration patterns of Rails, Alembic, Django, Sequelize, TypeORM and Knex the file lists (RAILS, PYTHON, JAVASCRIPT), each a pattern literal",
  },
  {
    file: "packages/Common/Server/Utils/CodeRepository/ProductionReview/SensitiveData/MigrationRules.ts",
    count: 5,
    builtFrom:
      "the column a line of Alembic, Rails or Django declares, read with the patterns the file lists (LINE_PATTERNS), each a pattern literal of bounded quantifiers; the table a line opens a block for (#10779), read with the pattern literals of TABLE_HEADERS, DJANGO_MODEL_HEADERS and TABLE_NAMED_BELOW, each of bounded quantifiers; and SensitiveNameMatcher's own match method, handed a column's name",
  },
  {
    file: "packages/Common/Server/Utils/CodeRepository/ProductionReview/SensitiveData/TelemetryWriteRules.ts",
    count: 2,
    builtFrom:
      "nothing: SensitiveNameMatcher's own match method, handed an attribute's key or a value's name",
  },
  {
    file: "packages/Common/Server/Utils/DataSecurity/DataSecurityChangeSignals.ts",
    count: 1,
    builtFrom:
      "nothing: DataStoreChangeMatcher's own match method, handed a cloud change",
  },
  {
    file: "packages/Common/Server/Utils/DataSecurity/ExposureAssessmentReader.ts",
    count: 1,
    builtFrom:
      "nothing: DataStoreChangeMatcher's own match method, handed a cloud change to the exposed store (#10377)",
  },
  {
    file: "packages/Common/Types/DataSecurity/ExposureAssessment.ts",
    count: 1,
    builtFrom:
      "the law names a draft's text is read for (LAW_NAMES_IN_TEXT), each a pattern literal of words and section numbers (#10377)",
  },
  {
    file: "packages/Common/Types/DataSecurity/ScanWarnings.ts",
    count: 1,
    builtFrom:
      "a scan warning's own templates' patterns (SCAN_WARNINGS, written in code), handed a stored warning of at most MAX_READ_SCAN_WARNING_LENGTH characters (#10930)",
  },
  {
    file: "packages/Common/Types/NoBreakSpaces.ts",
    count: 2,
    builtFrom:
      "the space patterns the file writes from its own characters (SPACES_BEFORE_A_COLON and the others), and what it leaves as written (AS_WRITTEN_IN_TEXT, AS_WRITTEN_IN_HTML), each global",
  },
  {
    file: "packages/Common/Types/StatusPage/SubscriberNotificationTemplateCompiler.ts",
    count: 1,
    builtFrom:
      "the placeholder pattern the class writes (getPlaceholderPattern)",
  },
  {
    file: "packages/Common/Types/Telemetry/ScrubRule.ts",
    count: 1,
    builtFrom:
      "nothing: the linear-time matcher's own matchAll, over the file's probe texts",
  },
  {
    file: "packages/Common/UI/Components/CommandPalette/UseProviderSearch.ts",
    count: 1,
    builtFrom:
      "nothing: a command palette provider's own search, handed what was typed",
  },
  {
    file: "packages/Common/Utils/Call/OnCallPageCallMessage.ts",
    count: 1,
    builtFrom:
      "the placeholder pattern the file writes (getPlaceholderPattern), a pattern literal with no nested quantifier, run over a project's call message (#12596)",
  },
  {
    file: "packages/Common/Utils/DataSecurity/CustomDataTypeDetector.ts",
    count: 1,
    builtFrom:
      "nothing: the linear-time matcher's own matchAll, built by getLinearRegExp from a custom data type's pattern",
  },
  {
    file: "packages/Common/Utils/Host/AndroidAgentRedactor.ts",
    count: 1,
    builtFrom:
      "the redactor's own two email address patterns (ASCII_EMAIL_ADDRESS, EMAIL_ADDRESS), pattern literals of bounded parts, as the Android agent's Kotlin writes them",
  },
  {
    file: "packages/Common/Utils/DataSecurity/TextScanner.ts",
    count: 1,
    builtFrom:
      "the built-in detectors' patterns, each a pattern literal of Utils/DataSecurity/Detectors that DetectorCatalog holds to bounded quantifiers",
  },
  {
    file: "packages/Common/Utils/Markdown/MarkdownDataUrls.ts",
    count: 1,
    builtFrom: "nothing: a scanner's own match method, handed a position",
  },
  {
    file: "packages/Common/Utils/Markdown/UntrustedMarkdown.ts",
    count: 1,
    builtFrom: "the global patterns the file passes, each written in it",
  },
  {
    file: "packages/Common/Utils/Monitor/MetricValueFormatter.ts",
    count: 1,
    builtFrom: "the braced-unit pattern the class writes",
  },
  {
    file: "packages/Common/Utils/Syslog/SyslogVendorParser.ts",
    count: 1,
    builtFrom: "the vendor parsers' own rule patterns, each a pattern literal",
  },
  {
    file: "packages/Common/Utils/VersionUtil.ts",
    count: 1,
    builtFrom: "the version pattern the class writes",
  },
  {
    file: "packages/Home/Static/js/animate.js",
    count: 1,
    builtFrom:
      "the number pattern the site's animation script writes, in a visitor's browser",
  },
  {
    file: "packages/Probe/Utils/Monitors/MonitorTypes/SqlMonitor.ts",
    count: 1,
    builtFrom: "the patterns FORBIDDEN_CONSTRUCTS lists",
  },
  {
    file: "packages/Probe/Utils/Monitors/SyntheticRuntime/ProcessTreeMemory.ts",
    count: 1,
    builtFrom: "the kilobyte-line patterns the file passes, each a literal",
  },
];

/*
 * The code that runs the patterns a project's people write: each imports
 * the linear-time matcher, or RulePatternMatchUtil, which runs them on it.
 */
const RUNS_PATTERNS_A_PROJECT_WRITES: ReadonlyArray<string> = [
  "packages/Common/Utils/Rules/RulePatternMatchUtil.ts",
  "packages/Common/Utils/Rules/RuleCriteriaMatcher.ts",
  "packages/Common/Types/Telemetry/ScrubRule.ts",
  "packages/Common/Utils/Grok/Grok.ts",
  "packages/Common/Utils/PromQL/PromQLRegex.ts",
  "packages/Common/Server/Utils/Telemetry/MetricPipelineEngine.ts",
  "packages/App/FeatureSet/Telemetry/Utils/LogFilterEvaluator.ts",
  // A detection rule exception's value, with * for any run (#10630).
  "packages/Common/Server/Utils/SecurityEvent/DetectionRuleExceptions.ts",
  // The pattern of a Runbook's or a Workflow's AI step's output schema (#13296).
  "packages/Common/Utils/AI/StructuredOutput.ts",
  // The pattern an HTTP SMS or call gateway's answer reads as sent by (#13358).
  "packages/App/FeatureSet/Notification/Providers/HttpTemplate/HttpTemplateRenderer.ts",
];

// The string methods that read their argument as a pattern.
const PATTERN_READING_METHODS: ReadonlySet<string> = new Set<string>([
  "match",
  "matchAll",
  "search",
]);

const PATTERN_READING_CALL: RegExp = /\.(?:match|matchAll|search)\(/;

// A class's name, by this code's naming: QueryHelper.
const CLASS_NAME: RegExp = /^[A-Z]/;

const LINEAR_REGEXP_IMPORT: RegExp =
  /from "[^"]*(?:\/LinearRegExp\/(?:LinearRegExp|PatternCache)|\/RulePatternMatchUtil)"/;

function constInitializer(
  source: ts.SourceFile,
  name: string,
): ts.Expression | null {
  let found: ts.Expression | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === name &&
      node.initializer &&
      ts.isVariableDeclarationList(node.parent) &&
      (node.parent.flags & ts.NodeFlags.Const) !== 0
    ) {
      found = node.initializer;
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

/*
 * Whether a pattern's text is written in its file: a literal, a module
 * constant, a const of the file that holds such text, the source of a
 * pattern literal or of a module constant, text escaped to match itself
 * (escapeRegExp), and templates and sums of these.
 */
function isWrittenHere(
  source: ts.SourceFile,
  expression: ts.Expression,
  depth: number = 0,
): boolean {
  if (depth > 6) {
    return false;
  }

  if (ts.isStringLiteralLike(expression) || ts.isNumericLiteral(expression)) {
    return true;
  }

  if (
    ts.isParenthesizedExpression(expression) ||
    ts.isAsExpression(expression)
  ) {
    return isWrittenHere(source, expression.expression, depth + 1);
  }

  if (ts.isTemplateExpression(expression)) {
    return expression.templateSpans.every((span: ts.TemplateSpan): boolean => {
      return isWrittenHere(source, span.expression, depth + 1);
    });
  }

  if (
    ts.isBinaryExpression(expression) &&
    expression.operatorToken.kind === ts.SyntaxKind.PlusToken
  ) {
    return (
      isWrittenHere(source, expression.left, depth + 1) &&
      isWrittenHere(source, expression.right, depth + 1)
    );
  }

  if (ts.isIdentifier(expression)) {
    if (CONSTANT_NAME.test(expression.text)) {
      return true;
    }

    const initializer: ts.Expression | null = constInitializer(
      source,
      expression.text,
    );

    return (
      initializer !== null && isWrittenHere(source, initializer, depth + 1)
    );
  }

  // A class's or a module's constant: this.WORKSPACE_NAME_PREFIX.
  if (
    ts.isPropertyAccessExpression(expression) &&
    CONSTANT_NAME.test(expression.name.text)
  ) {
    return true;
  }

  if (
    ts.isPropertyAccessExpression(expression) &&
    expression.name.text === "source"
  ) {
    const owner: ts.Expression = expression.expression;

    if (owner.kind === ts.SyntaxKind.RegularExpressionLiteral) {
      return true;
    }

    if (ts.isIdentifier(owner)) {
      const initializer: ts.Expression | null = constInitializer(
        source,
        owner.text,
      );

      return (
        CONSTANT_NAME.test(owner.text) ||
        initializer?.kind === ts.SyntaxKind.RegularExpressionLiteral
      );
    }

    return false;
  }

  return (
    ts.isCallExpression(expression) &&
    ts.isIdentifier(expression.expression) &&
    expression.expression.text === "escapeRegExp"
  );
}

// Every RegExp a file's code builds from text not written in the file.
function builtPatternsIn(file: string, text: string): Array<BuiltPattern> {
  const found: Array<BuiltPattern> = [];

  if (!text.includes("RegExp")) {
    return found;
  }

  const source: ts.SourceFile = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith("x") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      (ts.isNewExpression(node) || ts.isCallExpression(node)) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "RegExp" &&
      node.arguments?.[0] &&
      !isWrittenHere(source, node.arguments[0])
    ) {
      found.push({
        file: file,
        line:
          source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1,
        argument: node.arguments[0]
          .getText(source)
          .replace(/\s+/g, " ")
          .slice(0, 80),
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

// Whether an argument is a pattern written in the file: a RegExp, never a text.
function isPatternWrittenHere(
  source: ts.SourceFile,
  expression: ts.Expression,
  depth: number = 0,
): boolean {
  if (depth > 6) {
    return false;
  }

  if (expression.kind === ts.SyntaxKind.RegularExpressionLiteral) {
    return true;
  }

  if (
    ts.isParenthesizedExpression(expression) ||
    ts.isAsExpression(expression) ||
    ts.isNonNullExpression(expression)
  ) {
    return isPatternWrittenHere(source, expression.expression, depth + 1);
  }

  if (ts.isConditionalExpression(expression)) {
    return (
      isPatternWrittenHere(source, expression.whenTrue, depth + 1) &&
      isPatternWrittenHere(source, expression.whenFalse, depth + 1)
    );
  }

  // Built where it is passed: the RegExp finder above judges what from.
  if (
    (ts.isNewExpression(expression) || ts.isCallExpression(expression)) &&
    ts.isIdentifier(expression.expression) &&
    expression.expression.text === "RegExp"
  ) {
    return true;
  }

  if (ts.isIdentifier(expression)) {
    if (CONSTANT_NAME.test(expression.text)) {
      return true;
    }

    const initializer: ts.Expression | null = constInitializer(
      source,
      expression.text,
    );

    return (
      initializer !== null &&
      isPatternWrittenHere(source, initializer, depth + 1)
    );
  }

  return (
    ts.isPropertyAccessExpression(expression) &&
    CONSTANT_NAME.test(expression.name.text)
  );
}

/*
 * Every call of a string's match, matchAll or search - one argument, on a
 * value rather than a class - whose argument is not a pattern written in the
 * file: a text handed to one is read as a pattern.
 */
function patternArgumentsIn(file: string, text: string): Array<BuiltPattern> {
  const found: Array<BuiltPattern> = [];

  if (!PATTERN_READING_CALL.test(text)) {
    return found;
  }

  const source: ts.SourceFile = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith("x") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      PATTERN_READING_METHODS.has(node.expression.name.text) &&
      node.arguments.length === 1
    ) {
      const argument: ts.Expression = node.arguments[0]!;
      const receiver: ts.Expression = node.expression.expression;
      // QueryHelper.search(...): a class's own method, not a string's.
      const isClass: boolean =
        ts.isIdentifier(receiver) && CLASS_NAME.test(receiver.text);

      if (
        !isClass &&
        !ts.isObjectLiteralExpression(argument) &&
        !isPatternWrittenHere(source, argument)
      ) {
        found.push({
          file: file,
          line:
            source.getLineAndCharacterOfPosition(node.getStart(source)).line +
            1,
          argument: node.getText(source).replace(/\s+/g, " ").slice(0, 80),
        });
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

// Whether a file is bundled for a browser or a phone, so runs on the device.
function isBundledForADevice(file: string): boolean {
  const featureSet: string | undefined = FEATURE_SET_SOURCE.exec(file)?.[1];

  return (
    featureSet !== undefined &&
    fs.existsSync(
      path.join(
        REPOSITORY_DIRECTORY,
        "packages/App/FeatureSet",
        featureSet,
        "esbuild.config.js",
      ),
    )
  );
}

function builtPatternsInServerCode(
  finder: (file: string, text: string) => Array<BuiltPattern> = builtPatternsIn,
): Map<string, Array<BuiltPattern>> {
  const byFile: Map<string, Array<BuiltPattern>> = new Map();

  for (const file of listProductFiles(REPOSITORY_DIRECTORY, [
    "packages",
    "ee",
  ])) {
    if (!CODE_FILE.test(file) || isBundledForADevice(file)) {
      continue;
    }

    const built: Array<BuiltPattern> = finder(
      file,
      fs.readFileSync(path.join(REPOSITORY_DIRECTORY, file), "utf8"),
    );

    if (built.length > 0) {
      byFile.set(file, built);
    }
  }

  return byFile;
}

// What each file builds that is not listed as it is: empty when all are.
function unlistedIn(
  byFile: Map<string, Array<BuiltPattern>>,
  listedFiles: ReadonlyArray<ListedFile>,
): Array<string> {
  const problems: Array<string> = [];

  for (const [file, built] of byFile) {
    const listed: ListedFile | undefined = listedFiles.find(
      (entry: ListedFile): boolean => {
        return entry.file === file;
      },
    );

    if (!listed || listed.count !== built.length) {
      problems.push(
        [
          `${file} builds ${built.length} (listed: ${listed ? listed.count : 0}). Run a pattern a project's people write with getLinearRegExp (Common/Utils/LinearRegExp/PatternCache), or list what these are built from:`,
          ...built.map((entry: BuiltPattern): string => {
            return `    ${entry.line}: ${entry.argument}`;
          }),
        ].join("\n"),
      );
    }
  }

  for (const listed of listedFiles) {
    if (
      !byFile.has(listed.file) &&
      (EE_IS_CHECKED_OUT || !listed.file.startsWith("ee/"))
    ) {
      problems.push(`${listed.file} is listed, but builds none now.`);
    }
  }

  return problems;
}

describe("the finder", () => {
  function argumentsFound(code: string): Array<string> {
    return builtPatternsIn("Example.ts", code).map(
      (built: BuiltPattern): string => {
        return built.argument;
      },
    );
  }

  test("finds a RegExp built from a rule's field, a parameter, or another object's source", () => {
    expect(
      argumentsFound(
        [
          'const a: RegExp = new RegExp(rule.monitorNamePattern, "i");',
          "function b(pattern: string): boolean { return RegExp(pattern).test(x); }",
          "const c: RegExp = new RegExp(`^${value}$`);",
          "const d: RegExp = new RegExp(descriptor.source, descriptor.flags);",
          "let e: string = read(); const f: RegExp = new RegExp(e);",
        ].join("\n"),
      ),
    ).toEqual([
      "rule.monitorNamePattern",
      "pattern",
      "`^${value}$`",
      "descriptor.source",
      "e",
    ]);
  });

  test("passes over a RegExp built from text written in the file", () => {
    expect(
      argumentsFound(
        [
          'const A: RegExp = new RegExp("^api-");',
          'const PREFIX: string = "db"; const B: RegExp = new RegExp(`^${PREFIX}-\\\\d+`);',
          'const prefix: string = "db"; const C: RegExp = new RegExp(prefix + "$");',
          'const D: RegExp = new RegExp(/x+/.source, "g");',
          'const E: RegExp = new RegExp(WORD_PATTERN.source, "g");',
          "const F: RegExp = new RegExp(`^${escapeRegExp(name)}$`);",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("reads the code the servers run, and finds what it should there", () => {
    const byFile: Map<
      string,
      Array<BuiltPattern>
    > = builtPatternsInServerCode();

    expect(byFile.size).toBeGreaterThan(10);
    expect(
      byFile.has("packages/Common/Server/Utils/DataSource/SqlQueryGuard.ts"),
    ).toBe(true);
  });

  test("finds a string's match, matchAll or search handed a text, as a pattern", () => {
    expect(
      patternArgumentsIn(
        "Example.ts",
        [
          "const a: boolean = title.match(rule.alertTitlePattern) !== null;",
          "const b: number = value.search(pattern);",
          "for (const m of text.matchAll(source)) { use(m); }",
          "const c: unknown = name.match(`^${prefix}`);",
          'const d: unknown = name.match(enabled ? "a+" : PATTERN);',
        ].join("\n"),
      ).map((found: BuiltPattern): string => {
        return found.argument;
      }),
    ).toEqual([
      "title.match(rule.alertTitlePattern)",
      "value.search(pattern)",
      "text.matchAll(source)",
      "name.match(`^${prefix}`)",
      'name.match(enabled ? "a+" : PATTERN)',
    ]);
  });

  test("passes over a pattern written in the file, and calls that are not a string's", () => {
    expect(
      patternArgumentsIn(
        "Example.ts",
        [
          "const A: unknown = line.match(/^(\\d+)/);",
          "const B: unknown = line.match(WORD_PATTERN);",
          "const C: unknown = line.match(Parser.DIGITS);",
          "const local: RegExp = /x+/g; const D: unknown = line.matchAll(local);",
          "const E: unknown = line.match(first ? HEAD : TAIL);",
          'const F: unknown = line.match(new RegExp("^a"));',
          "const G: unknown = QueryHelper.search(text);",
          "const H: unknown = service.search({ text: text });",
          "const I: unknown = this.match(item, id, note);",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("leaves out what is bundled for a browser or a phone", () => {
    expect(
      isBundledForADevice(
        "packages/App/FeatureSet/Dashboard/src/Utils/ErrorPatternInsights.ts",
      ),
    ).toBe(true);
    expect(
      isBundledForADevice(
        "packages/App/FeatureSet/Telemetry/Utils/LogFilterEvaluator.ts",
      ),
    ).toBe(false);
    expect(isBundledForADevice("packages/Common/Utils/Grok/Grok.ts")).toBe(
      false,
    );
  });
});

describe("RegExps the servers, workers and probes build from text not written in their code", () => {
  test("each is in a file listed with what it builds them from", () => {
    expect(unlistedIn(builtPatternsInServerCode(), LISTED)).toEqual([]);
  });

  test("each listed file says what it builds them from", () => {
    for (const listed of [...LISTED, ...LISTED_PATTERN_ARGUMENTS]) {
      expect(listed.builtFrom.length).toBeGreaterThan(10);
      expect(listed.count).toBeGreaterThan(0);
    }
  });
});

describe("texts the servers, workers and probes hand a string's match, matchAll or search", () => {
  test("each is in a file listed with what it reads as a pattern", () => {
    expect(
      unlistedIn(
        builtPatternsInServerCode(patternArgumentsIn),
        LISTED_PATTERN_ARGUMENTS,
      ),
    ).toEqual([]);
  });
});

describe("the code that runs the patterns a project's people write", () => {
  test.each(RUNS_PATTERNS_A_PROJECT_WRITES)(
    "%s runs them on the linear-time matcher",
    (file: string) => {
      const text: string = fs.readFileSync(
        path.join(REPOSITORY_DIRECTORY, file),
        "utf8",
      );

      expect(text).toMatch(LINEAR_REGEXP_IMPORT);
      expect(builtPatternsIn(file, text).length).toBe(
        LISTED.find((entry: ListedFile): boolean => {
          return entry.file === file;
        })?.count || 0,
      );
    },
  );
});
