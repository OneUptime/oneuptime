import TaskLogger from "../Utils/TaskLogger";
import { FixReproductionEvidence } from "Common/Types/AI/FixReproductionStatus";

/*
 * Configuration for the code agent's LLM access. Completions are
 * server-mediated (POST /ai-agent-data/llm-completion), metered and held
 * to the run's limits on the server — NO provider secret ever reaches the worker.
 */
export interface CodeAgentLLMConfig {
  /*
   * The AIRun id this agent works for — completions are validated by the
   * server against the claimed run.
   */
  taskId: string;
}

// The task to be executed by the code agent
export interface CodeAgentTask {
  workingDirectory: string;
  prompt: string;
  context?: string;
  /*
   * The time this step may take, when it has its own (a build repair pass):
   * the agent winds down at the sooner of it and the run's time limit, which
   * the server gives it. Without it, the run's time limit alone.
   */
  timeoutMs?: number;
  servicePath?: string; // Path within the repo where the service code lives
  /*
   * The task may end by asking the person who made the request a question
   * (a request from Code): the agent is offered an ask_question tool, and a
   * question ends its turn with needsInput set.
   */
  allowQuestions?: boolean;
  /*
   * The task may query production: the agent asks the server for the
   * production telemetry tools of its run (the traces, logs, metrics,
   * exceptions, incidents and deploys of the services its repository
   * serves) and offers them alongside the file tools. The server decides
   * whether there are any and what they read; the worker names only the
   * run. A review and the fixes of an exception, a slow trace or an
   * incident ask.
   */
  productionTelemetry?: boolean;
  /*
   * The agent is not told to build and test its change before it finishes:
   * a review, which changes nothing, and a regression test, written to fail
   * until its bug is fixed. It still reads how the repository says to work
   * in it (RepositoryInstructions).
   */
  skipsChangeChecks?: boolean;
  /*
   * When true (FixException, FixFromIncident, FixPerformance on a Runner that
   * can execute commands), the agent tracks Red-to-Green reproduction phases
   * and returns structured FixReproductionEvidence (issue #13198).
   */
  reproduceBeforeFixing?: boolean;
  /*
   * Compact, budgeted, untrusted-fenced episodic memory brief assembled
   * server-side (issue #13191): top repository PR lessons, past Verified /
   * Regressed fix outcomes, service team notes, and recurring failure modes /
   * postmortem prevention takeaways. Injected as a clearly fenced
   * reference-only section inside the code agent's system prompt.
   */
  memoryBrief?: string;
}

// Result from the code agent execution
export interface CodeAgentResult {
  success: boolean;
  filesModified: Array<string>;
  summary: string;
  logs: Array<string>;
  error?: string;
  exitCode?: number;
  // The turn ended by asking the person a question (allowQuestions).
  needsInput?: boolean;
  // Structured Red-to-Green reproduction evidence when reproduceBeforeFixing was enabled.
  reproductionEvidence?: FixReproductionEvidence;
  /*
   * Exact contents of reproduction test file(s) at Red confirmation so the
   * surrounding pipeline can re-check test weakening after repair passes.
   */
  reproductionRedSnapshots?: Record<string, string>;
}

// Progress event from the code agent
export interface CodeAgentProgressEvent {
  type: "stdout" | "stderr" | "status";
  message: string;
  timestamp: Date;
}

// Callback type for progress events
export type CodeAgentProgressCallback = (
  event: CodeAgentProgressEvent,
) => void | Promise<void>;

/*
 * Abstract interface for code agents
 * This allows us to support multiple agent implementations in the future.
 */
export interface CodeAgent {
  // Name of the agent (e.g., "InHouse")
  readonly name: string;

  // Initialize the agent with LLM configuration
  initialize(config: CodeAgentLLMConfig, logger?: TaskLogger): Promise<void>;

  // Execute a task and return the result
  executeTask(task: CodeAgentTask): Promise<CodeAgentResult>;

  // Set a callback for progress events (streaming output)
  onProgress(callback: CodeAgentProgressCallback): void;

  // Check if the agent is available on the system
  isAvailable(): Promise<boolean>;

  // Abort the current task execution
  abort(): Promise<void>;

  // Clean up any resources used by the agent
  cleanup(): Promise<void>;
}

// Enum for supported code agent types
export enum CodeAgentType {
  /*
   * The default: in-house tool-loop agent whose completions are
   * server-mediated and metered (B4 Tier 0).
   */
  InHouse = "InHouse",
}

// Helper function to get display name for agent type
export function getCodeAgentDisplayName(type: CodeAgentType): string {
  switch (type) {
    case CodeAgentType.InHouse:
      return "OneUptime Code Agent";
    default:
      return type;
  }
}

// Helper function to check if an agent type is valid
export function isValidCodeAgentType(type: string): type is CodeAgentType {
  return Object.values(CodeAgentType).includes(type as CodeAgentType);
}
