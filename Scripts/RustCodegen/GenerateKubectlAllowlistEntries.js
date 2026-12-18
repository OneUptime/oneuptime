#!/usr/bin/env node
"use strict";

/*
 * Writes down what the TypeScript kubectl policy says of each entry of a
 * Kubernetes cluster's kubectl allowlist below. The Dashboard checks the
 * allowlist with it (KubectlPolicy.describeAllowlistPatternProblem in
 * packages/Common/Utils/AiRemediation/KubectlPolicy.ts); the server refuses the
 * same entries in the same words when they are saved
 * (ou_kubectl_policy::allowlist_entry_problem).
 *
 *   node Scripts/RustCodegen/GenerateKubectlAllowlistEntries.js
 *
 * writes rust/crates/ou-kubectl-policy/tests/fixtures/allowlist_entries.json,
 * which a Rust test holds the server to. Run it after changing the TypeScript
 * policy or the entries below.
 */

const fs = require("fs");
const Module = require("module");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const ENTRIES_OUT = path.join(
  REPO_ROOT,
  "rust/crates/ou-kubectl-policy/tests/fixtures/allowlist_entries.json",
);

Module._extensions[".ts"] = (module, filename) => {
  const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
  }).outputText;

  module._compile(compiled, filename);
};

const KubectlPolicy = require(
  path.join(REPO_ROOT, "packages/Common/Utils/AiRemediation/KubectlPolicy.ts"),
).default;

const SIXTY_TWO_LABELS = Array.from({ length: 62 }, (_, index) => {
  return `k${index}=v`;
}).join(" ");

// Each way an entry is refused, and entries that are kept.
const ENTRIES = [
  "",
  "   ",
  `kubectl get pods ${"x".repeat(490)}`,
  "kubectl",
  "KUBECTL",
  "kubectl get pods\nx",
  "kubectl get 'pods",
  `kubectl label pod web ${SIXTY_TWO_LABELS}`,
  "scale",
  "'kubectl delete pod web'",
  "kubectl -n web",
  "'set image' deployment/web *",
  "kubectl * pod web",
  "kubectl Scale deployment/web --replicas 3",
  "kubectl Get pods",
  "kubectl exec -it web -- sh",
  "kubectl frobnicate web now",
  "kubectl run web --image nginx",
  "kubectl apply -f x.yaml",
  "kubectl edit deployment web",
  "kubectl rollout",
  "kubectl top",
  "kubectl auth",
  "kubectl create",
  "kubectl rollout -n web",
  "kubectl set -n web",
  "kubectl create -f x.yaml",
  "kubectl top -n web",
  "kubectl top pod -n web",
  "kubectl set * deployment/web",
  "kubectl auth * pods",
  "kubectl rollout Restart deployment/web",
  "kubectl 'rollout restart' deployment/web",
  "kubectl rollout 'restart now' deployment/web",
  "kubectl get pods --as admin",
  "kubectl delete pod web --bogus-flag",
  "kubectl expose deployment web --overrides {}",
  "kubectl expose deployment web --port 80 --override-type json",
  "kubectl get pods x",
  "kubectl get pods | wc",
  "kubectl set image deployment/web * -n web",
  "rollout restart deployment/web -n web",
  "Kubectl scale deployment/web --replicas *",
  "kubectl get pods",
  "kubectl auth can-i get pods",
  "kubectl create job manual-run --from=cronjob/nightly -n web",
  "kubectl cluster-info dump",
  "kubectl delete pod web --grace-period=0",
  "kubectl get pods -o json",
  "kubectl get pods --watch",
  "kubectl drain node-1",
  "kubectl cordon node-1",
  "kubectl scale deployment/web --replicas=0 -n kube-system",
  'kubectl get pods "a b"',
  "kubectl rollout status deployment/web",
  "kubectl set env deployment/web A=1",
  "kubectl patch deployment web -p '{\"spec\":{}}'",
  "kubectl label pod web a=b --overwrite",
  "kubectl --namespace web get pods",
  "kubectl -n web rollout restart deployment/web",
  "kubectl get pods -n",
  "kubectl\tget\tpods",
  "kubectl get pods\\",
  'kubectl get "pods\\"x"',
];

const answers = ENTRIES.map((entry) => {
  return {
    entry,
    problem: KubectlPolicy.describeAllowlistPatternProblem(entry),
  };
});

fs.mkdirSync(path.dirname(ENTRIES_OUT), { recursive: true });
fs.writeFileSync(ENTRIES_OUT, `${JSON.stringify(answers, null, 1)}\n`);
