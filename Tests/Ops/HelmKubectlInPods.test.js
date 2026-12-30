"use strict";

/*
 * No script the charts run in a pod gives kubectl a flag that makes it forget
 * the pod's own cluster (#22198).
 *
 * In a pod, kubectl reaches the API server with the pod's service account, but
 * only while its configuration is the default one. A flag that changes the
 * configuration - one as harmless as --request-timeout - makes it read a
 * kubeconfig instead, and with none it asks localhost:8080, where nothing
 * answers. The scheduled doctor asked for the cluster's version that way from
 * 18.5.0, was refused every time, and so checked nothing in any cluster, while
 * each of its runs ended well. -n and --namespace change nothing.
 *
 * diagnose.sh and configure.sh, which also run on a computer with a context,
 * add the flag only with one: DiagnoseKubernetesAccess.test.js and
 * HelmConfigure.test.js run them as in a pod, and HelmScheduledDoctor.test.js
 * runs the doctor's script with OneUptime's own diagnose.sh. The Runner and the
 * Kubernetes agent write a kubeconfig that names the pod's service account.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHARTS = path.join(REPO_ROOT, "HelmChart", "Public");

// What a chart renders, or hands its pods as a file.
const RENDERED = /(^|\/)(templates|files)\//;

// Flags of kubectl alone, which no script here needs for anything else.
const ONLY_KUBECTL =
  /--(request-timeout(?!=0\b)|insecure-skip-tls-verify|certificate-authority|tls-server-name|as|as-group|as-uid)(?=[=\s"']|$)/;

// Flags other programs have too: looked for where kubectl is called, by its
// name or as k, as the scripts that call it often do.
const SHARED =
  /--(server|token|context|cluster|user|username|password|client-certificate|client-key)(?=[=\s"']|$)/;
const CALLS_KUBECTL = /(^|[^\w-])(kubectl|k)\s/;

function filesUnder(folder) {
  return fs
    .readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => {
      return entry.isFile();
    })
    .map((entry) => {
      return path.join(entry.parentPath || entry.path, entry.name);
    });
}

// A script's lines without its comments, a call split over several lines
// joined, each with the number of its first line.
function commandsOf(text) {
  const commands = [];
  const lines = text
    // Helm's comments, whose lines still count.
    .replace(/\{\{-?\s*\/\*[\s\S]*?\*\/\s*-?\}\}/g, (comment) => {
      return comment.replace(/[^\n]/g, "");
    })
    .split("\n");

  let open = null;
  lines.forEach((line, index) => {
    if (/^\s*#/.test(line)) {
      return;
    }
    const goesOn = /\\\s*$/.test(line);
    const words = line.replace(/\\\s*$/, "").trim();
    if (open) {
      open.text += ` ${words}`;
    } else {
      open = { line: index + 1, text: words };
      commands.push(open);
    }
    if (!goesOn) {
      open = null;
    }
  });
  return commands;
}

function flagThatChangesTheCluster(command) {
  const flag =
    ONLY_KUBECTL.exec(command) ||
    (CALLS_KUBECTL.test(command) ? SHARED.exec(command) : null);
  return flag ? flag[0] : null;
}

const FILES = filesUnder(CHARTS)
  .map((file) => {
    return path.relative(REPO_ROOT, file).split(path.sep).join("/");
  })
  .filter((file) => {
    // NOTES.txt is read by the person who ran helm, on their computer.
    return RENDERED.test(file) && path.basename(file) !== "NOTES.txt";
  })
  .sort();

describe("kubectl in the charts' pods asks the pods' own cluster (#22198)", () => {
  test("finds the scripts that call it", () => {
    const calling = FILES.filter((file) => {
      return commandsOf(
        fs.readFileSync(path.join(REPO_ROOT, file), "utf8"),
      ).some((command) => {
        return /(^|[^\w-])kubectl (get|patch|create|delete|describe|apply|--namespace)\b/.test(
          command.text,
        );
      });
    });

    expect(calling).toEqual(
      expect.arrayContaining([
        "HelmChart/Public/oneuptime/files/scheduled-doctor.script",
        "HelmChart/Public/oneuptime/templates/cleanup-cron-job.yaml",
        "HelmChart/Public/oneuptime/templates/clickhouse-altinity-move.yaml",
        "HelmChart/Public/oneuptime/templates/postgresql-cnpg-move.yaml",
        "HelmChart/Public/oneuptime/templates/secrets-generate-job.yaml",
        "HelmChart/Public/oneuptime/templates/storage-grow.yaml",
        "HelmChart/Public/oneuptime/templates/storage-sync-job.yaml",
      ]),
    );
  });

  test("none of them gives it a flag that changes its configuration", () => {
    const found = FILES.flatMap((file) => {
      return commandsOf(fs.readFileSync(path.join(REPO_ROOT, file), "utf8"))
        .filter((command) => {
          return flagThatChangesTheCluster(command.text);
        })
        .map((command) => {
          return `${file}:${command.line}: ${flagThatChangesTheCluster(command.text)} in ${command.text}`;
        });
    });

    expect(found).toEqual([]);
  });

  test.each([
    ["kubectl get --raw /version --request-timeout=10s", "--request-timeout"],
    [
      'kubectl get pods \\\n  -n "$NAMESPACE" \\\n  --request-timeout "10s"',
      "--request-timeout",
    ],
    ['k get pods --server="$API"', "--server"],
    ['k() { kubectl --token "$TOKEN" "$@"; }', "--token"],
    ["kubectl get pods --as=system:admin", "--as"],
  ])("would find it in %j", (script, flag) => {
    expect(
      commandsOf(script).map((command) => {
        return flagThatChangesTheCluster(command.text);
      }),
    ).toEqual([flag]);
  });

  test.each([
    'kubectl get pods -n "$NAMESPACE" -o name',
    'kubectl --namespace "$NAMESPACE" get pods --request-timeout=0',
    "# kubectl is given no --request-timeout",
    "{{- /* kubectl get pods\n  --request-timeout=10s */ -}}",
    'clickhouse-client --user default --password "$PASSWORD"',
    'valkey-cli --user default --cluster check "$HOST"',
  ])("leaves %j alone", (script) => {
    expect(
      commandsOf(script).filter((command) => {
        return flagThatChangesTheCluster(command.text);
      }),
    ).toEqual([]);
  });
});
