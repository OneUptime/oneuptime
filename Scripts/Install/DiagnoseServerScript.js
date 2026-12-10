/*
 * Writes diagnose.sh's copy of the doctors' one renderer of OneUptime's
 * answer to its own checks (#12819).
 *
 *   node Scripts/Install/DiagnoseServerScript.js --check   exits 1 when diagnose.sh's copy is not the one written now
 *   node Scripts/Install/DiagnoseServerScript.js --write   writes it into diagnose.sh
 *
 * WHY
 *
 * npm run doctor, `oneuptime doctor --kubernetes` and diagnose.sh say what
 * OneUptime found of itself - each finding with its fix and where to make
 * it, an old server that cannot answer, a key it refuses, the products
 * switched off - and they used to say it each in its own code, which
 * drifted: diagnose.sh dropped the Admin Dashboard's links and told a
 * server too old to answer apart from none at all. ServerFindings.js says
 * it now, for all three. diagnose.sh is bash, and asks inside the app pod
 * with `kubectl exec <pod> -- node -e "$SERVER_FINDINGS_SCRIPT"`, where no
 * file of this repository is: so its script holds ServerFindings.js, and
 * the modules it needs, as this writes them, between the BEGIN and END
 * lines. Tests/Ops/DiagnoseServerScript holds the copy to the modules: a
 * change to them is a change to diagnose.sh, made by running this with
 * --write.
 *
 * The script lives in a single-quoted shell string, which a single quote
 * would end: the copy is the modules' code without their comments, each
 * single quote in it - all are in strings - written as \x27, which is the
 * same character to JavaScript. Each module runs in a function of its own,
 * as Node.js runs a module, so the copy declares one name: doctorModules,
 * each module's exports by the name it is required by
 * (doctorModules["./ServerFindings"]).
 *
 * Needs the repository's typescript, to read the modules: a tool for the
 * repository, not for an installation.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const DIAGNOSE_FILE = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "diagnose.sh",
);

// The modules, each after the ones it requires.
const MODULES = [
  "DoctorFinding",
  "StartOutput",
  "UncheckedChecks",
  "ServerFindings",
];

const BEGIN =
  "/* BEGIN doctorRenderer: Scripts/Install/ServerFindings.js and the modules it needs, written by Scripts/Install/DiagnoseServerScript.js. Edit those, then run it with --write. */";
const END = "/* END doctorRenderer */";

const OTLP_GRPC_MODULE = "OtlpGrpcCheck";
const OTLP_GRPC_BEGIN =
  "/* BEGIN otlpGrpcCheck: Scripts/Install/OtlpGrpcCheck.js, written by Scripts/Install/DiagnoseServerScript.js. Edit it, then run it with --write. */";
const OTLP_GRPC_END = "/* END otlpGrpcCheck */";

/*
 * Names the pod script's own code holds to ClusterKeyGuard's rules: the
 * key's header, the key's name and how it is encoded are said once, where
 * the script asks the app. The renderer names none of them.
 */
const GUARDED_WORDS = /\bclusterkey\b|\bencodeURIComponent\b|\bfetch\b/i;

// A module's code as the copy holds it: no comment, no single quote.
const codeOf = (name) => {
  const ts = require("typescript");
  const file = path.join(__dirname, `${name}.js`);
  const sourceFile = ts.createSourceFile(
    `${name}.js`,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  );
  const printed = ts
    .createPrinter({ removeComments: true, newLine: ts.NewLineKind.LineFeed })
    .printFile(sourceFile);
  const quoted = [];

  // Every single quote must be inside a string, a template or a regular expression, where \x27 means the same.
  const visit = (node) => {
    if (
      ts.isStringLiteral(node) &&
      node.getText(sourceFile).charAt(0) === "'"
    ) {
      quoted.push(node.getText(sourceFile));
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  if (quoted.length > 0) {
    throw new Error(
      `${name}.js writes a string in single quotes, which diagnose.sh's shell string cannot hold: ${quoted[0]}`,
    );
  }

  if (GUARDED_WORDS.test(printed)) {
    throw new Error(
      `${name}.js names ${GUARDED_WORDS.exec(printed)[0]}, which only the pod script's request may name (ClusterKeyGuard).`,
    );
  }

  return printed.replace(/'/g, "\\x27").trim();
};

// The copy, from BEGIN to END.
const rendererScript = () => {
  const lines = [
    BEGIN,
    "const doctorModules = (() => {",
    "const modules = {};",
    "const doctorRequire = (name) => modules[name];",
  ];

  for (const name of MODULES) {
    lines.push(
      `modules["./${name}"] = (() => {`,
      "const module = { exports: {} };",
      "((require, module, exports) => {",
      codeOf(name),
      "})(doctorRequire, module, module.exports);",
      "return module.exports;",
      "})();",
    );
  }

  lines.push("return modules;", "})();", END);

  return lines.join("\n");
};

// The copy of OtlpGrpcCheck.js, from OTLP_GRPC_BEGIN to OTLP_GRPC_END (#13104).
const otlpGrpcScript = () => {
  return [
    OTLP_GRPC_BEGIN,
    "const otlpGrpcModule = (() => {",
    "const module = { exports: {} };",
    "((require, module, exports) => {",
    codeOf(OTLP_GRPC_MODULE),
    "})(require, module, module.exports);",
    "return module.exports;",
    "})();",
    OTLP_GRPC_END,
  ].join("\n");
};

// diagnose.sh's text, with the copy between `beginMarker` and `endMarker` written anew.
const replaceSection = (text, beginMarker, endMarker, script) => {
  const begin = text.indexOf(beginMarker);
  const end = text.indexOf(endMarker);

  if (begin === -1 || end === -1 || end < begin) {
    throw new Error(
      `${path.relative(REPO_ROOT, DIAGNOSE_FILE)} has no ${beginMarker} ... ${endMarker} lines to write the renderer between.`,
    );
  }

  return `${text.slice(0, begin)}${script}${text.slice(end + endMarker.length)}`;
};

// diagnose.sh's text, with the renderer copy between BEGIN and END written anew.
const diagnoseWith = (text, script) => {
  return replaceSection(text, BEGIN, END, script);
};

// diagnose.sh's text, with the OTLP gRPC check copy between OTLP_GRPC_BEGIN and OTLP_GRPC_END written anew.
const diagnoseWithOtlpGrpc = (text, script) => {
  return replaceSection(text, OTLP_GRPC_BEGIN, OTLP_GRPC_END, script);
};

const main = (argv) => {
  const text = fs.readFileSync(DIAGNOSE_FILE, "utf8");
  const written = diagnoseWithOtlpGrpc(
    diagnoseWith(text, rendererScript()),
    otlpGrpcScript(),
  );

  if (argv.indexOf("--write") !== -1) {
    if (written !== text) {
      fs.writeFileSync(DIAGNOSE_FILE, written);
      console.log(
        `Wrote the renderer and OTLP gRPC check into ${path.relative(REPO_ROOT, DIAGNOSE_FILE)}.`,
      );
    } else {
      console.log(
        `${path.relative(REPO_ROOT, DIAGNOSE_FILE)} holds the renderer as written now.`,
      );
    }

    return 0;
  }

  if (written !== text) {
    console.log(
      `${path.relative(REPO_ROOT, DIAGNOSE_FILE)} holds another copy than ServerFindings.js, OtlpGrpcCheck.js and the modules they need make: run node Scripts/Install/DiagnoseServerScript.js --write.`,
    );
    return 1;
  }

  console.log(
    `${path.relative(REPO_ROOT, DIAGNOSE_FILE)} holds the renderer as written now.`,
  );
  return 0;
};

module.exports = {
  DIAGNOSE_FILE,
  MODULES,
  BEGIN,
  END,
  OTLP_GRPC_MODULE,
  OTLP_GRPC_BEGIN,
  OTLP_GRPC_END,
  rendererScript,
  otlpGrpcScript,
  diagnoseWith,
  diagnoseWithOtlpGrpc,
};

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}
