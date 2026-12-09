import { MAX_OUTPUT_BYTES } from "../Config";
import {
  HostProcessDriver,
  RunnerSandboxDriver,
  SandboxExecutionResult,
  SandboxNetworkPolicy,
} from "../Sandbox/RunnerSandboxDriver";
import GlobalRunnerMode from "./GlobalRunnerMode";
import { truncateToBytes } from "./OutputTruncation";

/*
 * Running a script with bash on this Runner: what a Bash step does, and what
 * a kubectl step does with KUBECONFIG pointing at its cluster
 * (KubectlScriptExecutor).
 *
 * Delegates to a `RunnerSandboxDriver` (defaulting to `HostProcessDriver` on
 * project-owned Runners so runbook Bash/kubectl steps reach the host network
 * and kubeconfigs as designed, and accepting an isolated
 * `ContainerSandboxDriver` when provided). Kills the entire process group
 * with SIGKILL at the step's timeout and reaps lingering descendants on close.
 * stdout and stderr are kept apart, each to MAX_OUTPUT_BYTES, and reported as
 * "[stdout]" then "[stderr]"; a non-zero exit code fails the step.
 *
 * On a Global Runner, un-sandboxed host execution is ALWAYS refused
 * (fail-closed) even if a caller reaches `runBash` directly.
 *
 * The script runs with the Runner's environment - or the one a step built
 * from it, with the run's inputs - less the Runner's own settings, its id
 * and key among them (RunnerOwnEnvironment): a step is written by the
 * project, and nothing it does talks to OneUptime as this Runner.
 */

export interface BashRunResult {
  success: boolean;
  output: string;
  exitCode?: number | undefined;
  errorMessage?: string | undefined;
}

const defaultHostBashDriver: HostProcessDriver = new HostProcessDriver();

export function truncateOutput(s: string): string {
  return truncateToBytes(s, MAX_OUTPUT_BYTES);
}

export async function runBash(data: {
  script: string;
  timeoutInMs: number;
  /*
   * Left out: the Runner's own environment. Either way without the
   * Runner's own settings (withoutRunnerOwnEnvironment).
   */
  environment?: NodeJS.ProcessEnv | undefined;
  workspacePath?: string | undefined;
  sandboxDriver?: RunnerSandboxDriver | undefined;
  networkPolicy?: SandboxNetworkPolicy | undefined;
  requireIsolatedSandbox?: boolean | undefined;
  redactSecrets?: boolean | undefined;
}): Promise<BashRunResult> {
  const driver: RunnerSandboxDriver =
    data.sandboxDriver ?? defaultHostBashDriver;
  const requireIsolated: boolean =
    data.requireIsolatedSandbox === true || GlobalRunnerMode.isActive();

  const execution: SandboxExecutionResult = await driver.execute({
    command: data.script,
    workspacePath: data.workspacePath || process.cwd(),
    timeoutMs: data.timeoutInMs,
    env: data.environment ?? process.env,
    networkPolicy: data.networkPolicy ?? SandboxNetworkPolicy.None,
    requireIsolatedSandbox: requireIsolated,
    // RunbookExecutor applies runbook-secret + Runner-credential redaction separately.
    redactSecrets: data.redactSecrets ?? false,
    applyCodeFixEnvironment: false,
    reapProcessGroupOnClose: true,
    maxStdoutBytes: MAX_OUTPUT_BYTES,
    maxStderrBytes: MAX_OUTPUT_BYTES,
  });

  if (execution.refused) {
    return {
      success: false,
      output: "",
      errorMessage:
        execution.refusalReason || "Refused by Runner sandbox policy.",
    };
  }

  if (execution.spawnError) {
    return {
      success: false,
      output: "",
      errorMessage: execution.spawnError,
    };
  }

  const combined: string = [
    execution.stdout && `[stdout]\n${execution.stdout}`,
    execution.stderr && `[stderr]\n${execution.stderr}`,
  ]
    .filter(Boolean)
    .join("\n");

  if (execution.timedOut || execution.signal === "SIGKILL") {
    return {
      success: false,
      output: truncateOutput(combined),
      errorMessage: `Killed (timeout ${data.timeoutInMs}ms)`,
    };
  }

  if (execution.exitCode === 0) {
    return {
      success: true,
      output: truncateOutput(combined),
      exitCode: 0,
    };
  }

  return {
    success: false,
    output: truncateOutput(combined),
    exitCode: execution.exitCode ?? undefined,
    errorMessage: `Exit code ${execution.exitCode ?? "?"}`,
  };
}
