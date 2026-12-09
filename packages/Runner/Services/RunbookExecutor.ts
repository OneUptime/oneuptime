import { JOB_HEARTBEAT_INTERVAL_MS, MAX_OUTPUT_BYTES } from "../Config";
import AgentClient, {
  ClaimedJob,
  RunnerIngestUnavailableError,
} from "./RunnerClient";
import SSHExecutor from "./SSHExecutor";
import KubernetesExecutor from "./KubernetesExecutor";
import KubectlExecutor from "./KubectlExecutor";
import KubectlScriptExecutor from "./KubectlScriptExecutor";
import McpProxyExecutor from "./McpProxyExecutor";
import { runBash } from "../Utils/RunBash";
import JavaScriptSandbox from "../Utils/JavaScriptSandbox/SandboxProcess";
import { getJavaScriptStepOutcome } from "../Utils/JavaScriptSandbox/JavaScriptStepResult";
import { redactSecretValues } from "Common/Types/Runbook/SecretOutputRedaction";
import { redactRunnerOwnCredentials } from "../Utils/RunnerCredentialRedaction";
import { KUBECONFIG_CREDENTIAL_TYPE } from "Common/Types/Runbook/RunnerFeatures";
import RunnerCapabilities from "../Utils/RunnerCapabilities";
import KubernetesAgentMode from "../Utils/KubernetesAgentMode";
import GlobalRunnerMode from "../Utils/GlobalRunnerMode";
import logger from "Common/Server/Utils/Logger";
import Telemetry, { Span, SpanStatusCode } from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryContext from "Common/Server/Utils/Telemetry/TelemetryContext";
import VMUtil from "Common/Server/Utils/VM/VMAPI";
import CommandPolicy from "Common/Utils/AiRemediation/CommandPolicy";
import ReturnResult from "Common/Types/IsolatedVM/ReturnResult";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import RunnerJobOrigin, {
  AI_COMMAND_JOB_ORIGINS,
} from "Common/Types/Runbook/RunnerJobOrigin";
import { JSONObject } from "Common/Types/JSON";
import {
  getRunbookInputArgs,
  getRunbookInputVariables,
} from "Common/Types/Runbook/RunbookInputs";

interface ExecResult {
  success: boolean;
  output: string;
  exitCode?: number | undefined;
  errorMessage?: string | undefined;
}

/*
 * The environment a Bash step runs with: the Runner's own, plus the run's
 * inputs as ONEUPTIME_INPUT_<NAME>, ONEUPTIME_INPUTS and ONEUPTIME_TRIGGER
 * when the server sent them. Every name it adds starts with ONEUPTIME_, so
 * a value a caller sent can neither run as a command nor replace PATH,
 * LD_PRELOAD or anything else the shell or this Runner reads. Without
 * inputs - an older server, or a step type that takes none - the step gets
 * the Runner's environment as it always did. Either way RunBash takes the
 * Runner's own settings out of it - its id and key among them
 * (RunnerOwnEnvironment) - before the script runs.
 */
export function getBashEnvironment(
  job: Pick<ClaimedJob, "inputs" | "trigger">,
  base: NodeJS.ProcessEnv = process.env,
): NodeJS.ProcessEnv | undefined {
  if (job.inputs === undefined) {
    return undefined;
  }

  return {
    ...base,
    ...getRunbookInputVariables({ inputs: job.inputs, trigger: job.trigger }),
  };
}

function runBashLocally(data: {
  script: string;
  timeoutInMs: number;
  environment?: NodeJS.ProcessEnv | undefined;
}): Promise<ExecResult> {
  return runBash(data);
}

/*
 * A step's result with every secret runbook variable it was given
 * (job.secretValues) replaced by [REDACTED], in its output and its error,
 * before anything leaves this host (Types/Runbook/SecretOutputRedaction).
 * The server does the same again before it stores the result.
 */
export function redactJobResult(
  result: ExecResult,
  job: Pick<ClaimedJob, "secretValues">,
): ExecResult {
  const secretValues: Array<string> = Array.isArray(job.secretValues)
    ? job.secretValues.filter((value: unknown): value is string => {
        return typeof value === "string";
      })
    : [];

  if (secretValues.length === 0) {
    return result;
  }

  return {
    ...result,
    output: redactSecretValues(result.output, secretValues),
    ...(typeof result.errorMessage === "string"
      ? {
          errorMessage: redactSecretValues(result.errorMessage, secretValues),
        }
      : {}),
  };
}

/*
 * A step's result with the Runner's own credentials - its key above all -
 * replaced by [REDACTED], in its output and its error, before anything
 * leaves this host (RunnerCredentialRedaction). A step runs without them in
 * its environment, but as this Runner's user, and one that read the key
 * from elsewhere and printed it would hand it to everyone who reads the
 * run. The server does the same again with the key the result is sent with.
 */
export function redactRunnerCredentialsFromResult(
  result: ExecResult,
): ExecResult {
  const output: string = redactRunnerOwnCredentials(result.output);
  const errorMessage: string | undefined =
    typeof result.errorMessage === "string"
      ? redactRunnerOwnCredentials(result.errorMessage)
      : undefined;

  if (output === result.output && errorMessage === result.errorMessage) {
    return result;
  }

  return {
    ...result,
    output: output,
    ...(errorMessage !== undefined ? { errorMessage: errorMessage } : {}),
  };
}

// A step's kubeconfig, as the server sent it; "" for the Runner's own access.
export function getKubeconfigFromCredential(credential: unknown): string {
  if (!credential || typeof credential !== "object") {
    return "";
  }

  const values: Record<string, unknown> = credential as Record<string, unknown>;

  if (values["credentialType"] !== KUBECONFIG_CREDENTIAL_TYPE) {
    return "";
  }

  return typeof values["kubeconfig"] === "string" ? values["kubeconfig"] : "";
}

/*
 * What a JavaScript step that requests a private address is told it can do
 * instead, appended to the refusal's own sentence (so each starts with a
 * space). No setting widens a JavaScript step's sandbox on any Runner, so
 * neither names one: the way to an address on a network is a Bash step on a
 * Runner inside it, which has that host's own network access. Picking
 * another Runner for the JavaScript step would change nothing.
 */
export const OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT: string =
  " A JavaScript step reaches public addresses only. Use a Bash step to call an address on this Runner's network.";

export const GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT: string =
  " Global Runners reach the internet only, and so do JavaScript steps on your own Runners. Use a Bash step on one of your own Runners to call an address on your network.";

/*
 * The egress policy of a JavaScript step's sandbox. On any Runner the
 * strict one applies, because nothing here asks for more: public addresses
 * only. A global Runner - one OneUptime runs for every project - says so
 * explicitly and authoritatively (privateNetworkAccessIsAllowed: false, so
 * nothing in this host's environment can widen it), and keeps DNS answers
 * out of a refusal's words, as a shared probe does: one project's script
 * must not learn what the network the global Runner sits in looks like.
 *
 * Either way a refusal of a private address says what does reach one. On a
 * project's own Runner the guard would otherwise name the API server's
 * webhook settings, which no Runner reads (issue #6589).
 */
export function getJavaScriptSandboxPolicy(): {
  allowPrivateNetworkRequests?: boolean;
  privateNetworkAccessIsAllowed?: boolean;
  privateNetworkHint?: string;
  includeResolutionDetailInError?: boolean;
} {
  if (!GlobalRunnerMode.isActive()) {
    return {
      privateNetworkHint: OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT,
    };
  }

  return {
    allowPrivateNetworkRequests: false,
    privateNetworkAccessIsAllowed: false,
    privateNetworkHint: GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT,
    includeResolutionDetailInError: false,
  };
}

/*
 * JavaScript runs inside the same isolated-vm sandbox the server used to use,
 * but now on the agent's machine rather than on the OneUptime Worker. The
 * isolate has no fs or process access and is killed at the timeout.
 *
 * The host bridges axios into the isolate, through VMRunner's SSRF guard.
 * Nothing here passes allowPrivateNetworkRequests, so the guard's strict
 * policy applies: a script reaches public addresses only, and private,
 * loopback and link-local ones (this host, the networks it sits in, a cloud
 * metadata endpoint) are refused. A step that has to reach those runs as Bash,
 * with this host's own network access. Run agents where you would run any
 * other operator-authored automation - the trust boundary is the Runbook
 * author, not the isolate.
 *
 * In this Runner's own process: what a project's own Runner does, whose
 * JavaScript steps are its project's own, as its Bash steps are. A global
 * Runner runs each in a process of its own (runJavaScriptInOwnProcess).
 */
async function runJavaScriptLocally(data: {
  script: string;
  timeoutInMs: number;
  // The run's inputs and trigger, as `args` (a copy inside the isolate).
  args?: JSONObject | undefined;
}): Promise<ExecResult> {
  try {
    const result: ReturnResult = await VMUtil.runCodeInSandbox({
      code: data.script,
      options: {
        args: data.args || {},
        timeout: data.timeoutInMs,
        ...getJavaScriptSandboxPolicy(),
      },
    });

    return getJavaScriptStepOutcome(result, MAX_OUTPUT_BYTES);
  } catch (err) {
    return {
      success: false,
      output: "",
      errorMessage: err instanceof Error ? err.message : String(err),
    };
  }
}

/*
 * A global Runner's JavaScript step: the same isolate, with the same limits
 * and the same egress policy, in a process started for this step alone - as
 * a user of its own where the container allows it, with none of this
 * Runner's environment or files - and ended with it (JavaScriptSandbox).
 * The Runner's key and a code fix's token and workspace are then out of the
 * step's reach even if its code got out of the isolate.
 */
function runJavaScriptInOwnProcess(data: {
  script: string;
  timeoutInMs: number;
  args?: JSONObject | undefined;
}): Promise<ExecResult> {
  return JavaScriptSandbox.runStep({
    script: data.script,
    args: data.args || {},
    timeoutInMs: data.timeoutInMs,
    maxOutputBytes: MAX_OUTPUT_BYTES,
    policy: getJavaScriptSandboxPolicy(),
  });
}

/*
 * What the Runner will do with a claimed job: refuse it, with the reason, or
 * hand it to an executor. The executor-independent checks are all made here,
 * before anything runs, so a step refused here is never announced to the
 * server as starting (see runStep). `run` holds the executor call; nothing
 * has run until it is called. The executors keep their own checks (the
 * kubectl argv, write scope and node-operation checks run inside
 * KubectlExecutor, after the announcement).
 */
type PreparedStep =
  | { isRefused: true; errorMessage: string }
  | { isRefused: false; run: () => Promise<ExecResult> };

function refuseStep(errorMessage: string): PreparedStep {
  return { isRefused: true, errorMessage };
}

function prepareStep(job: ClaimedJob): PreparedStep {
  /*
   * The kubernetes-agent Runner runs kubectl and nothing else, whatever the
   * origin and whatever the server sent. Checked before any capability,
   * policy or executor is consulted: a Bash or SSH step inside the agent
   * pod would reach the same kubectl and the mounted ServiceAccount token
   * with none of the kubectl safeguards below in the way.
   */
  const agentRefusal: string | null = KubernetesAgentMode.getStepTypeRefusal(
    job.stepType,
  );

  if (agentRefusal) {
    return refuseStep(agentRefusal);
  }

  /*
   * A global Runner runs a runbook's own JavaScript steps and nothing else,
   * whatever the server sent (GlobalRunnerMode): checked before any
   * executor is consulted, so a shell, an SSH hop or a credential never
   * reaches a host that serves every project.
   */
  const globalRefusal: string | null = GlobalRunnerMode.getJobRefusal(job);

  if (globalRefusal) {
    return refuseStep(globalRefusal);
  }

  /*
   * Defense in depth for AI-composed command jobs. The server already gates
   * these on the dashboard capability and validates the command at enqueue,
   * but this binary runs on the customer's host — so the host's own refusal
   * (local env override) and the command denylist are re-checked HERE, where
   * no server compromise can skip them.
   */
  const isAiOrigin: boolean = AI_COMMAND_JOB_ORIGINS.includes(
    (job.origin || "") as RunnerJobOrigin,
  );

  if (isAiOrigin) {
    if (!RunnerCapabilities.resolve().canRunAiCommands) {
      return refuseStep(
        "This Runner does not accept AI-composed commands (disabled locally or by the dashboard).",
      );
    }

    /*
     * An investigation is read-only by construction: the only thing it may
     * ask a Runner to do is a Read-tier kubectl command, which
     * KubectlExecutor re-checks on the argv. Everything else is refused
     * before any executor is consulted.
     */
    if (
      job.origin === RunnerJobOrigin.AiInvestigation &&
      job.stepType !== RunbookStepType.Kubectl
    ) {
      return refuseStep(
        `AI investigation jobs may only run read-only kubectl, not ${String(job.stepType)}.`,
      );
    }

    if (
      job.stepType !== RunbookStepType.Bash &&
      job.stepType !== RunbookStepType.SSH &&
      job.stepType !== RunbookStepType.Kubectl
    ) {
      return refuseStep(
        `AI-composed jobs may not use step type ${String(job.stepType)}.`,
      );
    }

    /*
     * An AI-composed SSH command is a command, never a script: the policy
     * below reads the command, so a job that carried a script beside it
     * would run something the policy never read.
     */
    if (
      job.stepType === RunbookStepType.SSH &&
      typeof job.payload?.["script"] === "string" &&
      (job.payload["script"] as string).trim()
    ) {
      return refuseStep(
        "AI-composed SSH jobs carry a command, never a script.",
      );
    }

    if (job.stepType !== RunbookStepType.Kubectl) {
      const command: string =
        job.stepType === RunbookStepType.Bash
          ? job.script
          : String(job.payload?.["command"] || "");

      const denyReason: string | null = CommandPolicy.getDenyReason(command);
      if (denyReason) {
        return refuseStep(
          `Refused by the Runner's command policy: ${denyReason}.`,
        );
      }
    }
  }

  /*
   * McpProxy: a framed external MCP JSON-RPC call routed through this
   * project's Runner to a private-VPC HTTP/SSE endpoint or an allowlisted
   * stdio MCP server (issue #13206). Global Runners and kubernetes-agent
   * Runners already refused this stepType above (and McpProxyExecutor
   * re-checks both as defense in depth).
   */
  if (job.stepType === RunbookStepType.McpProxy) {
    const mcpPayload: JSONObject | undefined = job.payload;

    if (!mcpPayload) {
      return refuseStep("MCP proxy job arrived without its request payload.");
    }

    return {
      isRefused: false,
      run: (): Promise<ExecResult> => {
        return McpProxyExecutor.execute({
          payload: mcpPayload,
          credential: job.credential,
          timeoutInMs: job.timeoutInMs,
        });
      },
    };
  }

  /*
   * kubectl: an argv plus, for a Runner outside the cluster, the credential
   * the server resolved. In-cluster, no credential arrives and kubectl uses
   * the pod's own ServiceAccount — so unlike SSH/Kubernetes, a missing
   * credential is not a refusal here; KubectlExecutor decides.
   */
  if (job.stepType === RunbookStepType.Kubectl) {
    const kubectlPayload: JSONObject | undefined = job.payload;

    if (!kubectlPayload) {
      return refuseStep("Kubectl step arrived without its instructions.");
    }

    return {
      isRefused: false,
      run: (): Promise<ExecResult> => {
        return KubectlExecutor.execute({
          payload: kubectlPayload,
          credential: job.credential,
          timeoutInMs: job.timeoutInMs,
          origin: job.origin,
        });
      },
    };
  }

  if (job.stepType === RunbookStepType.JavaScript) {
    const step: {
      script: string;
      timeoutInMs: number;
      args?: JSONObject | undefined;
    } = {
      script: job.script,
      timeoutInMs: job.timeoutInMs,
      ...(job.inputs !== undefined
        ? {
            args: getRunbookInputArgs({
              inputs: job.inputs,
              trigger: job.trigger,
            }),
          }
        : {}),
    };

    return {
      isRefused: false,
      run: (): Promise<ExecResult> => {
        return GlobalRunnerMode.isActive()
          ? runJavaScriptInOwnProcess(step)
          : runJavaScriptLocally(step);
      },
    };
  }

  if (job.stepType === RunbookStepType.Bash) {
    return {
      isRefused: false,
      run: (): Promise<ExecResult> => {
        return runBashLocally({
          script: job.script,
          timeoutInMs: job.timeoutInMs,
          environment: getBashEnvironment(job),
        });
      },
    };
  }

  /*
   * A kubectl step that takes a script: bash on this host, with KUBECONFIG
   * pointing at the kubeconfig the server sent - or the Runner's own access
   * when it sent none - and the run's inputs in its environment, as a Bash
   * step gets them.
   */
  if (
    job.stepType === RunbookStepType.Kubernetes &&
    typeof job.payload?.["script"] === "string" &&
    (job.payload["script"] as string).trim()
  ) {
    const script: string = job.payload["script"] as string;
    const kubeconfig: string = getKubeconfigFromCredential(job.credential);

    /*
     * A credential that is not a kubeconfig is refused rather than ignored:
     * ignoring it would run the script with this Runner's own access - a
     * cluster the step never named.
     */
    if (job.credential && !kubeconfig.trim()) {
      return refuseStep(
        "This kubectl step was handed a credential that is not a kubeconfig, so it was not run.",
      );
    }

    return {
      isRefused: false,
      run: (): Promise<ExecResult> => {
        return KubectlScriptExecutor.execute({
          script,
          kubeconfig,
          timeoutInMs: job.timeoutInMs,
          environment: getBashEnvironment(job),
        });
      },
    };
  }

  /*
   * SSH steps, and Kubernetes steps written before kubectl scripts, act on
   * OTHER systems, so they arrive as structured instructions plus the
   * credential the server resolved for this Runner. A missing credential
   * means the server declined to hand one over, which is a refusal, not
   * something to retry against the target.
   */
  if (
    job.stepType === RunbookStepType.SSH ||
    job.stepType === RunbookStepType.Kubernetes
  ) {
    const payload: JSONObject | undefined = job.payload;
    const credential: JSONObject | undefined = job.credential;

    if (!payload || !credential) {
      return refuseStep(
        `${job.stepType} step arrived without its ${
          payload ? "credential" : "instructions"
        }.`,
      );
    }

    if (job.stepType === RunbookStepType.SSH) {
      return {
        isRefused: false,
        run: (): Promise<ExecResult> => {
          return SSHExecutor.execute({
            payload,
            credential,
            timeoutInMs: job.timeoutInMs,
          });
        },
      };
    }

    return {
      isRefused: false,
      run: (): Promise<ExecResult> => {
        return KubernetesExecutor.execute({
          payload,
          credential,
          timeoutInMs: job.timeoutInMs,
        });
      },
    };
  }

  return refuseStep(`Unsupported step type: ${String(job.stepType)}`);
}

/*
 * The lease the server grants on a claim and renews on every job heartbeat
 * (DEFAULT_LEASE_MS in RunnerJobService; the Runner heartbeats at a third of
 * it). The server also sends the lease's end, as leaseExpiresAt, but on its
 * own clock: comparing that with this host's clock would make the result
 * retry window depend on clock skew, so the Runner counts the lease on its
 * own clock from the moment it last asked for it.
 */
export const JOB_LEASE_MS: number = 30_000;

/*
 * How long the heartbeat sent just before a step runs may hold the step up.
 * It is best effort: a server that does not answer within this gets no more
 * of the step's time, and the step runs.
 */
export const PRE_SPAWN_HEARTBEAT_TIMEOUT_MS: number = 5_000;

/*
 * Delivering a result: at most this many attempts, the n-th retry after
 * RESULT_RETRY_BASE_DELAY_MS * 2^(n-1), capped at RESULT_RETRY_MAX_DELAY_MS
 * (0.5 s, 1 s, 2 s, 4 s, 8 s: about 15 s of waiting in all), and never past
 * the end of the lease as the Runner last had it confirmed.
 */
export const RESULT_SUBMIT_MAX_ATTEMPTS: number = 6;
export const RESULT_RETRY_BASE_DELAY_MS: number = 500;
export const RESULT_RETRY_MAX_DELAY_MS: number = 8_000;

/*
 * Reported, instead of running the step, when the server answers the
 * pre-spawn heartbeat that the job is no longer this Runner's. It carries
 * no exit code and no output, which is how the server reads "did not run".
 */
export const NOT_RUN_LEASE_LOST_MESSAGE: string =
  "The Runner did not run this step: when it was about to start it, the server answered that the job is no longer this Runner's (its lease lapsed and it was timed out, or it already ended).";

/*
 * Reported, followed by the server's reason, instead of running the step
 * when a heartbeat of the job said to stop before the step started:
 * OneUptime AI was turned off for the project (Enable AI) after this Runner
 * claimed the AI command. No exit code and no output: it did not run.
 */
export const NOT_RUN_STOPPED_MESSAGE: string =
  "The Runner did not run this step: when it was about to start it, OneUptime said to stop";

export function getResultRetryDelayMs(retryNumber: number): number {
  return Math.min(
    RESULT_RETRY_BASE_DELAY_MS * Math.pow(2, Math.max(0, retryNumber - 1)),
    RESULT_RETRY_MAX_DELAY_MS,
  );
}

/*
 * What this Runner knows about its lease on one job, on its own clock.
 */
interface JobLease {
  /*
   * Until when (epoch ms, this host's clock) the server has confirmed the
   * job is this Runner's: the send time of the last heartbeat the server
   * renewed, plus JOB_LEASE_MS. The server set the lease from a moment
   * after that send, so the real lease lasts at least this long. Until the
   * first renewal it is counted from when the job reached the executor,
   * right after the claim that granted it.
   */
  confirmedUntilMs: number;
  // The server answered a heartbeat that the job is no longer this Runner's.
  isLost: boolean;
  // The job is done here; a heartbeat answered after this is ignored.
  isFinished: boolean;
  /*
   * Why the server said to stop the job (a heartbeat that renewed the lease
   * answered stop: true), or null. Kept from the first heartbeat that says
   * it. A step it reaches before it starts never starts.
   */
  stopReason: string | null;
  // The step was started: a stop from now on leaves it to finish.
  hasStarted: boolean;
}

function describeError(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function renewLease(lease: JobLease, sentAtMs: number): void {
  lease.confirmedUntilMs = Math.max(
    lease.confirmedUntilMs,
    sentAtMs + JOB_LEASE_MS,
  );
}

function markLeaseLost(data: { job: ClaimedJob; lease: JobLease }): void {
  if (data.lease.isLost) {
    return;
  }

  data.lease.isLost = true;

  logger.warn(
    `The server says job ${data.job.jobId} is no longer this Runner's (its lease lapsed and it was timed out, or it already ended). Its result will not be retried.`,
  );
}

/*
 * A heartbeat that renewed the lease and said to stop (RunnerClient
 * .jobHeartbeat's onStop): OneUptime AI was turned off for the project
 * since this Runner claimed the AI command. The first reason is kept, and
 * runStep starts no step that has one. A step already running is left to
 * finish, and its result reported: one command, which stopping halfway
 * could leave worse off than finishing it, as a resource AI agent leaves a
 * command it started. The log says so, since nothing else will.
 */
function noteStop(
  data: { job: ClaimedJob; lease: JobLease },
  reason: string,
): void {
  if (data.lease.isFinished || data.lease.stopReason) {
    return;
  }

  data.lease.stopReason = reason;

  if (data.lease.hasStarted) {
    logger.warn(
      `The server said to stop job ${data.job.jobId} (${reason}). Its step had already started, so it is left to finish and its result is reported.`,
    );
  }
}

/*
 * The heartbeat that keeps a running step's lease alive. It also moves the
 * Runner's view of the lease: a renewal extends it, and "no longer yours"
 * ends it, so the result is not retried against a job the server has let go.
 * A renewal that says to stop is still a renewal (noteStop). A heartbeat
 * that gets no answer changes nothing.
 */
function renewLeaseInBackground(data: {
  job: ClaimedJob;
  lease: JobLease;
}): void {
  if (data.lease.isLost || data.lease.isFinished) {
    return;
  }

  const sentAtMs: number = Date.now();

  AgentClient.jobHeartbeat(data.job.jobId, {
    onStop: (reason: string): void => {
      noteStop(data, reason);
    },
  })
    .then((isStillOurs: boolean) => {
      if (data.lease.isFinished) {
        return;
      }

      if (isStillOurs) {
        renewLease(data.lease, sentAtMs);
        return;
      }

      markLeaseLost(data);
    })
    .catch((err: unknown) => {
      logger.warn(
        `Job heartbeat for ${data.job.jobId} failed: ${describeError(err)}`,
      );
    });
}

/*
 * Tell the server the step is about to run, right before it does, so the
 * job's startedAt (set by its first heartbeat) means "about to run" rather
 * than "10 s into running", and a fast step whose result is lost still
 * shows it started.
 *
 * Best effort: when the heartbeat gets no answer, or no answer in
 * PRE_SPAWN_HEARTBEAT_TIMEOUT_MS, or the server cannot take it right now,
 * the step runs anyway. Only an answer that the job is no longer this
 * Runner's stops it (returns false): the server has already given up on the
 * job, possibly recorded it as never started, and may have moved on, so
 * running it now would act on the cluster behind the platform's back. An
 * answer that renews the lease may also say to stop (noteStop): runStep
 * then does not start the step.
 */
async function markStepStarting(data: {
  job: ClaimedJob;
  lease: JobLease;
}): Promise<boolean> {
  const sentAtMs: number = Date.now();

  try {
    const isStillOurs: boolean = await AgentClient.jobHeartbeat(
      data.job.jobId,
      {
        timeoutInMs: PRE_SPAWN_HEARTBEAT_TIMEOUT_MS,
        onStop: (reason: string): void => {
          noteStop(data, reason);
        },
      },
    );

    if (isStillOurs) {
      renewLease(data.lease, sentAtMs);
      return true;
    }

    markLeaseLost(data);
    return false;
  } catch (err) {
    logger.warn(
      `Could not tell the server job ${data.job.jobId} is starting (${describeError(
        err,
      )}); running it anyway.`,
    );
    return true;
  }
}

/*
 * Run the step, or refuse it, and return what to report. Nothing here is
 * about delivering the result: whatever this returns is exactly what is
 * reported, however many attempts the delivery takes.
 */
async function runStep(data: {
  job: ClaimedJob;
  lease: JobLease;
}): Promise<ExecResult> {
  try {
    const prepared: PreparedStep = prepareStep(data.job);

    if (prepared.isRefused) {
      return {
        success: false,
        output: "",
        errorMessage: prepared.errorMessage,
      };
    }

    const isStillOurs: boolean = await markStepStarting(data);

    if (!isStillOurs) {
      return {
        success: false,
        output: "",
        errorMessage: NOT_RUN_LEASE_LOST_MESSAGE,
      };
    }

    /*
     * Told to stop before the step started - by that heartbeat, or one
     * before it: OneUptime AI was turned off for the project since the
     * claim. The step does not run; the result says why, with no exit code.
     */
    if (data.lease.stopReason) {
      logger.warn(
        `The server said to stop job ${data.job.jobId} before its step started (${data.lease.stopReason}); it was not run.`,
      );

      return {
        success: false,
        output: "",
        errorMessage: `${NOT_RUN_STOPPED_MESSAGE}: ${data.lease.stopReason}`,
      };
    }

    data.lease.hasStarted = true;

    return await prepared.run();
  } catch (err) {
    logger.error(`Executor error for job ${data.job.jobId}`);
    logger.error(err);

    return { success: false, output: "", errorMessage: describeError(err) };
  }
}

/*
 * Deliver a step's result, and keep delivering THAT result: a kubectl that
 * ran and whose first POST was lost must be recorded with its exit code and
 * output, never replaced by the transport error (a Failed row with neither
 * reads as "never ran" on the server).
 *
 * A send that got no answer, or a 5xx/408/429, is retried with exponential
 * backoff (getResultRetryDelayMs), up to RESULT_SUBMIT_MAX_ATTEMPTS, and
 * only while the lease is confirmed: after that the server times the job
 * out and no longer takes its result. Resending is safe, because the server
 * refuses a second result for a job that already has one. The server's
 * answer that it will not take the result (a 4xx, or accepted: false) ends
 * delivery.
 */
async function deliverResult(data: {
  job: ClaimedJob;
  result: ExecResult;
  lease: JobLease;
}): Promise<void> {
  const submission: {
    jobId: string;
    success: boolean;
    output?: string | undefined;
    exitCode?: number | undefined;
    errorMessage?: string | undefined;
  } = {
    jobId: data.job.jobId,
    success: data.result.success,
    ...(typeof data.result.output === "string"
      ? { output: data.result.output }
      : {}),
    ...(typeof data.result.exitCode === "number"
      ? { exitCode: data.result.exitCode }
      : {}),
    ...(typeof data.result.errorMessage === "string"
      ? { errorMessage: data.result.errorMessage }
      : {}),
  };

  for (
    let attempt: number = 1;
    attempt <= RESULT_SUBMIT_MAX_ATTEMPTS;
    attempt++
  ) {
    let failure: string;
    let retryAfterSeconds: number | null = null;

    try {
      const isAccepted: boolean = await AgentClient.submitJobResult(submission);

      if (!isAccepted) {
        logger.error(
          `The server did not store the result of job ${data.job.jobId}: it answered that it will not take it (the job is no longer this Runner's, typically because its lease lapsed and it was timed out${
            attempt > 1
              ? ", or an earlier attempt that got no answer already stored it"
              : ""
          }).`,
        );
      }

      return;
    } catch (err) {
      failure = describeError(err);
      if (err instanceof RunnerIngestUnavailableError) {
        retryAfterSeconds = err.retryAfterSeconds;
      }
    }

    if (attempt >= RESULT_SUBMIT_MAX_ATTEMPTS) {
      logger.error(
        `Could not deliver the result of job ${data.job.jobId} after ${attempt} attempts (last: ${failure}). The server will time the job out.`,
      );
      return;
    }

    const baseDelayMs: number = getResultRetryDelayMs(attempt);
    const delayMs: number =
      retryAfterSeconds !== null && retryAfterSeconds > 0
        ? Math.max(
            baseDelayMs,
            Math.ceil(retryAfterSeconds * 1000) +
              Math.round(Math.random() * 500),
          )
        : baseDelayMs;

    if (
      data.lease.isLost ||
      Date.now() + delayMs >= data.lease.confirmedUntilMs
    ) {
      logger.error(
        `Could not deliver the result of job ${data.job.jobId} (attempt ${attempt}: ${failure}), and the lease on it ${
          data.lease.isLost ? "is gone" : "ends before another attempt"
        }. The server will time the job out.`,
      );
      return;
    }

    logger.warn(
      `Delivering the result of job ${data.job.jobId} failed (attempt ${attempt} of ${RESULT_SUBMIT_MAX_ATTEMPTS}: ${failure}); retrying in ${delayMs} ms.`,
    );

    await sleep(delayMs);
  }
}

export default class Executor {
  public static async executeAndReport(job: ClaimedJob): Promise<void> {
    const subtype: string = String(job.stepType || "unknown");

    await TelemetryContext.runWithIsolatedContext(
      {
        runbookExecutionId: job.jobId,
      },
      async (): Promise<void> => {
        await Telemetry.startActiveSpan({
          name: `runner.job runbook/${subtype}`,
          options: {
            root: true,
            attributes: {
              "job.kind": "runbook",
              "job.subtype": subtype,
            },
          },
          fn: async (span: Span): Promise<void> => {
            const metricsEnabled: boolean =
              typeof Telemetry.isMetricsEnabled === "function" &&
              Telemetry.isMetricsEnabled();
            const startNs: bigint = process.hrtime.bigint();
            let activeIncremented: boolean = false;
            let outcome: "success" | "failed" | "error" = "error";

            if (
              metricsEnabled &&
              typeof AppMetrics.getRunnerJobsActive === "function"
            ) {
              try {
                AppMetrics.getRunnerJobsActive().add(1, {
                  "job.kind": "runbook",
                });
                activeIncremented = true;
              } catch {
                // Ignore metrics errors.
              }
            }

            const lease: JobLease = {
              confirmedUntilMs: Date.now() + JOB_LEASE_MS,
              isLost: false,
              isFinished: false,
              stopReason: null,
              hasStarted: false,
            };

            /*
             * Refresh the lease in the background so a long-running script
             * doesn't get reclaimed by another agent or marked TimedOut by the
             * Worker. It keeps going while the result is being delivered, so a
             * retry is not cut short by a lease the Runner let lapse itself, and is
             * cleared in finally.
             */
            const heartbeatTimer: ReturnType<typeof setInterval> = setInterval(
              () => {
                renewLeaseInBackground({ job, lease });
              },
              JOB_HEARTBEAT_INTERVAL_MS,
            );

            try {
              logger.info(
                `Executing ${job.stepType} job ${job.jobId} (step ${job.stepId})`,
              );

              const result: ExecResult = redactRunnerCredentialsFromResult(
                redactJobResult(await runStep({ job, lease }), job),
              );

              outcome = result.success ? "success" : "failed";

              await deliverResult({ job, result, lease });

              span.setAttribute("runner.job.outcome", outcome);
              span.setStatus({
                code: result.success ? SpanStatusCode.OK : SpanStatusCode.ERROR,
                ...(result.success
                  ? {}
                  : {
                      message: result.errorMessage || "Runbook step failed",
                    }),
              });
            } catch (err) {
              outcome = "error";
              span.setAttribute("runner.job.outcome", outcome);
              Telemetry.recordExceptionOnSpan({ span, exception: err });
              // runStep and deliverResult handle their own failures; this is a net.
              logger.error(`Executor error for job ${job.jobId}`);
              logger.error(err);
            } finally {
              lease.isFinished = true;
              clearInterval(heartbeatTimer);

              if (activeIncremented) {
                try {
                  AppMetrics.getRunnerJobsActive().add(-1, {
                    "job.kind": "runbook",
                  });
                } catch {
                  // Ignore metrics errors.
                }
              }

              if (metricsEnabled) {
                const durationMs: number =
                  Number(process.hrtime.bigint() - startNs) / 1e6;
                const attrs: Record<string, string> = {
                  "job.kind": "runbook",
                  "job.subtype": subtype,
                  outcome,
                };

                try {
                  if (typeof AppMetrics.getRunnerJobCounter === "function") {
                    AppMetrics.getRunnerJobCounter().add(1, attrs);
                  }
                  if (typeof AppMetrics.getRunnerJobDuration === "function") {
                    AppMetrics.getRunnerJobDuration().record(durationMs, attrs);
                  }
                } catch {
                  // Ignore metrics errors.
                }
              }

              span.end();
            }
          },
        });
      },
    );
  }
}
