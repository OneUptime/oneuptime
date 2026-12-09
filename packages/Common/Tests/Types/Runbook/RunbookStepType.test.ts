import RunbookStepType, {
  AI_AGENT_EXECUTED_STEP_TYPES,
  PAYLOAD_CARRYING_STEP_TYPES,
  RUNNER_EXECUTED_STEP_TYPES,
  isAiAgentExecutedStepType,
  isPayloadCarryingStepType,
  isRunnerExecutedStepType,
} from "../../../Types/Runbook/RunbookStepType";
import { describe, expect, test } from "@jest/globals";

/*
 * Contract under test — the one list that decides where a runbook step runs.
 *
 * Every step type is in exactly one of three lanes: it executes on a Runner
 * inside the customer's network (JavaScript, Bash, SSH, Kubernetes, Kubectl),
 * on the OneUptime Worker (Manual, HttpRequest, AI), or on an infrastructure
 * resource's AI agent (ResourceCommand). The lane is not a preference — a
 * Runner has no implementation for an AI step, the Worker has no route to a
 * customer's SSH host or cluster, and only a resource's own AI agent may run
 * a command against that resource.
 *
 * Getting the lane wrong is not a graceful failure. Classifying a Worker type
 * as Runner work enqueues a RunnerJob a Runner will claim and cannot
 * execute; classifying a Runner type as Worker work drops the step's agentId
 * on the floor and tries to run customer infrastructure commands on shared
 * OneUptime infrastructure. RunnerJobService.enqueue is the gate, and
 * it asks this function.
 *
 * So the list is pinned member by member, and the partition is checked to be
 * total and disjoint — a new step type must be placed deliberately rather
 * than defaulting into a lane.
 */

const WORKER_EXECUTED_STEP_TYPES: Array<RunbookStepType> = [
  RunbookStepType.Manual,
  RunbookStepType.HttpRequest,
  RunbookStepType.AI,
];

describe("RunbookStepType enum", () => {
  test("the full set of step types is what these tests assume", () => {
    /*
     * If this fails, a step type was added. Decide which lane it belongs in,
     * add it to RUNNER_EXECUTED_STEP_TYPES or to WORKER_EXECUTED_STEP_TYPES
     * above, and only then update this list. Leaving it unplaced is what the
     * partition tests below exist to prevent.
     */
    expect(Object.values(RunbookStepType).sort()).toEqual(
      [
        "AI",
        "Bash",
        "HttpRequest",
        "JavaScript",
        "Kubernetes",
        "Kubectl",
        "Manual",
        "McpProxy",
        "ResourceCommand",
        "SSH",
      ]
        .slice()
        .sort(),
    );
  });

  test("each member's value matches its name", () => {
    /*
     * stepType is persisted as a plain string column and travels to the
     * Runner as JSON, so the string IS the wire contract. Renaming a member
     * without keeping the value would orphan every stored step.
     */
    expect(RunbookStepType.Manual).toBe("Manual");
    expect(RunbookStepType.JavaScript).toBe("JavaScript");
    expect(RunbookStepType.HttpRequest).toBe("HttpRequest");
    expect(RunbookStepType.Bash).toBe("Bash");
    expect(RunbookStepType.AI).toBe("AI");
    expect(RunbookStepType.SSH).toBe("SSH");
    expect(RunbookStepType.Kubernetes).toBe("Kubernetes");
    expect(RunbookStepType.Kubectl).toBe("Kubectl");
    expect(RunbookStepType.ResourceCommand).toBe("ResourceCommand");
    expect(RunbookStepType.McpProxy).toBe("McpProxy");
  });

  test("Kubectl and Kubernetes are distinct members — one is not an alias of the other", () => {
    /*
     * Kubernetes is the structured runbook step (restart/scale + credential);
     * Kubectl is the AI-only single-argv step tiered by KubectlPolicy. The
     * Runner routes them to different executors, so they must never collapse
     * into one value.
     */
    expect(RunbookStepType.Kubectl).not.toBe(RunbookStepType.Kubernetes);
  });
});

describe("RUNNER_EXECUTED_STEP_TYPES", () => {
  test("contains exactly JavaScript, Bash, SSH, Kubernetes, Kubectl and McpProxy", () => {
    /*
     * Pinned as an exact list, order included. This array is the whole
     * definition of "work a Runner may be handed" — a silent addition would
     * widen it everywhere at once.
     */
    expect(RUNNER_EXECUTED_STEP_TYPES).toEqual([
      RunbookStepType.JavaScript,
      RunbookStepType.Bash,
      RunbookStepType.SSH,
      RunbookStepType.Kubernetes,
      RunbookStepType.Kubectl,
      RunbookStepType.McpProxy,
    ]);
  });

  test("has exactly six entries and no duplicates", () => {
    expect(RUNNER_EXECUTED_STEP_TYPES).toHaveLength(6);
    expect(new Set(RUNNER_EXECUTED_STEP_TYPES).size).toBe(
      RUNNER_EXECUTED_STEP_TYPES.length,
    );
  });

  test("places Kubectl after Kubernetes and McpProxy last", () => {
    /*
     * New lanes are appended, not inserted: the order is part of the pinned
     * contract above, and a Runner built before a lane existed must never
     * find it ahead of the types it does implement.
     */
    expect(RUNNER_EXECUTED_STEP_TYPES.indexOf(RunbookStepType.McpProxy)).toBe(
      RUNNER_EXECUTED_STEP_TYPES.length - 1,
    );
    expect(RUNNER_EXECUTED_STEP_TYPES.indexOf(RunbookStepType.Kubectl)).toBe(
      RUNNER_EXECUTED_STEP_TYPES.indexOf(RunbookStepType.McpProxy) - 1,
    );
    expect(RUNNER_EXECUTED_STEP_TYPES.indexOf(RunbookStepType.Kubernetes)).toBe(
      RUNNER_EXECUTED_STEP_TYPES.indexOf(RunbookStepType.Kubectl) - 1,
    );
  });

  test("every entry is a real member of the enum", () => {
    /*
     * The array is typed Array<RunbookStepType>, but the values reach the
     * database and the Runner as strings. A typo'd literal that widened past
     * the type (or arrived through a cast) would be a lane nobody can enter.
     */
    const members: Array<string> = Object.values(RunbookStepType);

    for (const type of RUNNER_EXECUTED_STEP_TYPES) {
      expect(members).toContain(type);
    }
  });

  test("contains no Worker-executed type", () => {
    for (const type of WORKER_EXECUTED_STEP_TYPES) {
      expect(RUNNER_EXECUTED_STEP_TYPES).not.toContain(type);
    }
  });

  test("holds the two step types the credential store exists for", () => {
    // SSH and Kubernetes are useless unless a Runner can be handed them.
    expect(RUNNER_EXECUTED_STEP_TYPES).toContain(RunbookStepType.SSH);
    expect(RUNNER_EXECUTED_STEP_TYPES).toContain(RunbookStepType.Kubernetes);
  });

  test("holds Kubectl — the only way an AI kubectl command reaches a cluster", () => {
    /*
     * The Worker never runs kubectl itself: every AI kubectl command, read
     * or write, is a RunnerJob a cluster-bound Runner claims. Dropping
     * Kubectl from this lane would make RunnerJobService refuse to enqueue
     * it, and the cluster lane would silently do nothing.
     */
    expect(RUNNER_EXECUTED_STEP_TYPES).toContain(RunbookStepType.Kubectl);
  });
});

describe("isRunnerExecutedStepType", () => {
  test.each([
    RunbookStepType.JavaScript,
    RunbookStepType.Bash,
    RunbookStepType.SSH,
    RunbookStepType.Kubernetes,
    RunbookStepType.Kubectl,
    RunbookStepType.McpProxy,
  ])("%s runs on a Runner", (type: RunbookStepType) => {
    expect(isRunnerExecutedStepType(type)).toBe(true);
  });

  test.each([
    RunbookStepType.Manual,
    RunbookStepType.HttpRequest,
    RunbookStepType.AI,
  ])("%s runs on the Worker, not a Runner", (type: RunbookStepType) => {
    /*
     * Manual waits on a human, HttpRequest is an outbound call the Worker can
     * already make, and AI needs the model provider and the project's budget
     * — none of which exist on a Runner. Answering true here would hand a
     * Runner a step it has no executor for, and the job would sit claimed
     * until it timed out.
     */
    expect(isRunnerExecutedStepType(type)).toBe(false);
  });

  test("returns a boolean for every member of the enum", () => {
    /*
     * No member may fall through to undefined: RunnerJobService.enqueue
     * branches on `!isRunnerExecutedStepType(...)`, so an undefined answer
     * would read as "the Worker handles it" and quietly refuse to dispatch.
     */
    for (const type of Object.values(RunbookStepType)) {
      const answer: boolean = isRunnerExecutedStepType(type);

      expect(typeof answer).toBe("boolean");
    }
  });

  test("the three lanes together cover every member exactly once", () => {
    /*
     * Total and disjoint. A future step type that is added to the enum but to
     * no lane fails here rather than being discovered by whichever
     * dispatcher happens to see it first.
     */
    const members: Array<RunbookStepType> = Object.values(RunbookStepType);
    const runner: Array<RunbookStepType> = members.filter(
      (type: RunbookStepType) => {
        return isRunnerExecutedStepType(type);
      },
    );
    const aiAgent: Array<RunbookStepType> = members.filter(
      (type: RunbookStepType) => {
        return isAiAgentExecutedStepType(type);
      },
    );
    const worker: Array<RunbookStepType> = members.filter(
      (type: RunbookStepType) => {
        return (
          !isRunnerExecutedStepType(type) && !isAiAgentExecutedStepType(type)
        );
      },
    );

    expect(runner.length + aiAgent.length + worker.length).toBe(members.length);
    expect(
      runner.filter((type: RunbookStepType) => {
        return aiAgent.includes(type);
      }),
    ).toEqual([]);
    expect(runner.slice().sort()).toEqual(
      RUNNER_EXECUTED_STEP_TYPES.slice().sort(),
    );
    expect(aiAgent.slice().sort()).toEqual(
      AI_AGENT_EXECUTED_STEP_TYPES.slice().sort(),
    );
    expect(worker.slice().sort()).toEqual(
      WORKER_EXECUTED_STEP_TYPES.slice().sort(),
    );
  });

  test("agrees with the exported list for every member", () => {
    /*
     * The point of exporting both is that callers may read either one. They
     * must never disagree — the list is the source, the function is a lookup
     * over it.
     */
    for (const type of Object.values(RunbookStepType)) {
      expect(isRunnerExecutedStepType(type)).toBe(
        RUNNER_EXECUTED_STEP_TYPES.includes(type),
      );
    }
  });

  test("does not match on anything that is not a step type", () => {
    /*
     * stepType arrives from a stored JSON step config, so at run time it is
     * whatever string is in the row — not necessarily an enum member.
     */
    const notStepTypes: Array<string> = [
      "",
      " ",
      "Runner",
      "Shell",
      "Docker",
      "undefined",
      "null",
    ];

    for (const value of notStepTypes) {
      expect(isRunnerExecutedStepType(value as RunbookStepType)).toBe(false);
    }
  });

  test("is case- and whitespace-sensitive", () => {
    /*
     * "ssh" is not SSH. A near-miss must be refused outright rather than
     * normalised here, so that the mismatch surfaces at enqueue with a
     * message naming the bad type instead of silently selecting a lane.
     */
    const nearMisses: Array<string> = [
      "ssh",
      "Ssh",
      "SSH ",
      " SSH",
      "kubernetes",
      "KUBERNETES",
      "kubectl",
      "KUBECTL",
      "Kubectl ",
      "bash",
      "JAVASCRIPT",
    ];

    for (const value of nearMisses) {
      expect(isRunnerExecutedStepType(value as RunbookStepType)).toBe(false);
    }
  });

  test("null and undefined are not Runner work", () => {
    // Older step rows can carry no stepType at all.
    expect(
      isRunnerExecutedStepType(undefined as unknown as RunbookStepType),
    ).toBe(false);
    expect(isRunnerExecutedStepType(null as unknown as RunbookStepType)).toBe(
      false,
    );
  });
});

/*
 * The second partition, inside the Runner lane: how a job carries its
 * instruction.
 *
 * A Bash or JavaScript job carries a script. An SSH or Kubernetes job carries
 * structured instructions plus a credential resolved at claim time, and an
 * EMPTY script — which is the whole reason this split has to be named
 * somewhere. Issue #3209 was RunnerJob.script being declared a required
 * column: an empty string is falsy, so the required-column check rejected
 * every SSH and Kubernetes job at create() with "script is required". The rule
 * is per-type and cannot be written as column metadata, so it lives in
 * RunnerJobService.enqueue and reads this list. A Kubectl job is the same
 * shape: an argv (never a shell line) plus the cluster and an optional
 * credential, so it carries a payload too.
 */
describe("PAYLOAD_CARRYING_STEP_TYPES", () => {
  test("contains exactly SSH, Kubernetes, Kubectl and McpProxy", () => {
    expect(PAYLOAD_CARRYING_STEP_TYPES).toEqual([
      RunbookStepType.SSH,
      RunbookStepType.Kubernetes,
      RunbookStepType.Kubectl,
      RunbookStepType.McpProxy,
    ]);
    expect(new Set(PAYLOAD_CARRYING_STEP_TYPES).size).toBe(
      PAYLOAD_CARRYING_STEP_TYPES.length,
    );
  });

  test("places Kubectl after Kubernetes and McpProxy last", () => {
    expect(PAYLOAD_CARRYING_STEP_TYPES.indexOf(RunbookStepType.McpProxy)).toBe(
      PAYLOAD_CARRYING_STEP_TYPES.length - 1,
    );
    expect(PAYLOAD_CARRYING_STEP_TYPES.indexOf(RunbookStepType.Kubectl)).toBe(
      PAYLOAD_CARRYING_STEP_TYPES.indexOf(RunbookStepType.McpProxy) - 1,
    );
    expect(
      PAYLOAD_CARRYING_STEP_TYPES.indexOf(RunbookStepType.Kubernetes),
    ).toBe(PAYLOAD_CARRYING_STEP_TYPES.indexOf(RunbookStepType.Kubectl) - 1);
  });

  test("Kubectl never carries a script — an argv payload is the whole point", () => {
    /*
     * A kubectl command handed to a Runner as a shell line would reopen every
     * shell-injection door the argv payload closes. Being payload-carrying
     * is what makes RunnerJobService.enqueue accept an empty script for it.
     */
    expect(PAYLOAD_CARRYING_STEP_TYPES).toContain(RunbookStepType.Kubectl);
    expect(isPayloadCarryingStepType(RunbookStepType.Kubectl)).toBe(true);
  });

  test("every entry is also a Runner-executed type", () => {
    /*
     * A payload-carrying type that the Worker executes would be a
     * contradiction: the payload exists to be handed to a Runner.
     */
    for (const type of PAYLOAD_CARRYING_STEP_TYPES) {
      expect(RUNNER_EXECUTED_STEP_TYPES).toContain(type);
    }
  });
});

describe("isPayloadCarryingStepType", () => {
  test.each([
    RunbookStepType.SSH,
    RunbookStepType.Kubernetes,
    RunbookStepType.Kubectl,
    RunbookStepType.McpProxy,
  ])("%s carries a payload rather than a script", (type: RunbookStepType) => {
    expect(isPayloadCarryingStepType(type)).toBe(true);
  });

  test.each([RunbookStepType.Bash, RunbookStepType.JavaScript])(
    "%s carries a script rather than a payload",
    (type: RunbookStepType) => {
      /*
       * Answering true for a script type would let a Bash job with no script
       * through enqueue, and the Runner would spawn an empty shell and report
       * success — indistinguishable from a step that actually ran.
       */
      expect(isPayloadCarryingStepType(type)).toBe(false);
    },
  );

  test("the Runner lane splits cleanly into script-carrying and payload-carrying", () => {
    /*
     * Total and disjoint within the Runner lane. enqueue treats the two as
     * complementary — anything not payload-carrying is required to bring a
     * script — so a new Runner type that belongs in neither set does not
     * exist, and a new one added to the enum must be placed here deliberately.
     */
    const payload: Array<RunbookStepType> = RUNNER_EXECUTED_STEP_TYPES.filter(
      (type: RunbookStepType) => {
        return isPayloadCarryingStepType(type);
      },
    );
    const script: Array<RunbookStepType> = RUNNER_EXECUTED_STEP_TYPES.filter(
      (type: RunbookStepType) => {
        return !isPayloadCarryingStepType(type);
      },
    );

    expect(payload.slice().sort()).toEqual(
      PAYLOAD_CARRYING_STEP_TYPES.slice().sort(),
    );
    expect(script.slice().sort()).toEqual(
      [RunbookStepType.JavaScript, RunbookStepType.Bash].slice().sort(),
    );
    expect(payload.length + script.length).toBe(
      RUNNER_EXECUTED_STEP_TYPES.length,
    );
  });

  test("agrees with the exported list for every member of the enum", () => {
    for (const type of Object.values(RunbookStepType)) {
      const answer: boolean = isPayloadCarryingStepType(type);

      expect(typeof answer).toBe("boolean");
      expect(answer).toBe(PAYLOAD_CARRYING_STEP_TYPES.includes(type));
    }
  });

  test("no Worker-executed type carries a payload", () => {
    for (const type of WORKER_EXECUTED_STEP_TYPES) {
      expect(isPayloadCarryingStepType(type)).toBe(false);
    }
  });

  test("near misses, null and undefined do not carry a payload", () => {
    /*
     * Falling back to false is the safe direction: an unrecognised type is
     * then required to bring a script, and enqueue rejects it rather than
     * creating a job with nothing in it.
     */
    const notPayloadTypes: Array<unknown> = [
      "",
      " ",
      "ssh",
      "SSH ",
      "kubernetes",
      "kubectl",
      "KUBECTL",
      " Kubectl",
      "Docker",
      null,
      undefined,
    ];

    for (const value of notPayloadTypes) {
      expect(isPayloadCarryingStepType(value as RunbookStepType)).toBe(false);
    }
  });
});

/*
 * The third lane: a command for an infrastructure resource's AI agent. The
 * job is targeted at a ResourceAiAgent row (targetResourceAiAgentId), never
 * at a Runner, so the one thing that must never happen is a Runner or the
 * Worker being handed it — RunnerJobService.enqueue asks
 * isRunnerExecutedStepType, and a Runner claim may only name
 * RUNNER_EXECUTED_STEP_TYPES.
 */
describe("AI_AGENT_EXECUTED_STEP_TYPES", () => {
  test("contains exactly ResourceCommand", () => {
    expect(AI_AGENT_EXECUTED_STEP_TYPES).toEqual([
      RunbookStepType.ResourceCommand,
    ]);
  });

  test("shares nothing with the Runner lane", () => {
    for (const type of AI_AGENT_EXECUTED_STEP_TYPES) {
      expect(RUNNER_EXECUTED_STEP_TYPES).not.toContain(type);
      expect(isRunnerExecutedStepType(type)).toBe(false);
    }
  });

  test("shares nothing with the Worker lane", () => {
    for (const type of AI_AGENT_EXECUTED_STEP_TYPES) {
      expect(WORKER_EXECUTED_STEP_TYPES).not.toContain(type);
    }
  });

  test("is not payload-carrying — that list is the payload half of the Runner lane", () => {
    /*
     * PAYLOAD_CARRYING_STEP_TYPES is documented (and tested above) as a
     * subset of the Runner lane. Listing ResourceCommand there would make
     * RunnerJobService.enqueue's payload branch look like it applied to a
     * type enqueue refuses outright.
     */
    expect(PAYLOAD_CARRYING_STEP_TYPES).not.toContain(
      RunbookStepType.ResourceCommand,
    );
    expect(isPayloadCarryingStepType(RunbookStepType.ResourceCommand)).toBe(
      false,
    );
  });

  test("every entry is a real member of the enum", () => {
    const members: Array<string> = Object.values(RunbookStepType);

    for (const type of AI_AGENT_EXECUTED_STEP_TYPES) {
      expect(members).toContain(type);
    }
  });
});

describe("isAiAgentExecutedStepType", () => {
  test("ResourceCommand runs on a resource's AI agent", () => {
    expect(isAiAgentExecutedStepType(RunbookStepType.ResourceCommand)).toBe(
      true,
    );
  });

  test.each([
    RunbookStepType.Manual,
    RunbookStepType.JavaScript,
    RunbookStepType.HttpRequest,
    RunbookStepType.Bash,
    RunbookStepType.AI,
    RunbookStepType.SSH,
    RunbookStepType.Kubernetes,
    RunbookStepType.Kubectl,
    RunbookStepType.McpProxy,
  ])("%s does not run on a resource AI agent", (type: RunbookStepType) => {
    /*
     * Kubectl included: the Kubernetes AI agent claims Kubectl jobs through
     * its own lane (targetKubernetesAiAgentId) and its own claim SQL, and
     * Kubectl stays a Runner-executed type for the legacy in-cluster Runner.
     */
    expect(isAiAgentExecutedStepType(type)).toBe(false);
  });

  test("agrees with the exported list for every member of the enum", () => {
    for (const type of Object.values(RunbookStepType)) {
      const answer: boolean = isAiAgentExecutedStepType(type);

      expect(typeof answer).toBe("boolean");
      expect(answer).toBe(AI_AGENT_EXECUTED_STEP_TYPES.includes(type));
    }
  });

  test("near misses, null and undefined are not AI agent work", () => {
    const notAgentTypes: Array<unknown> = [
      "",
      " ",
      "resourcecommand",
      "RESOURCECOMMAND",
      "ResourceCommand ",
      " ResourceCommand",
      "Resource",
      "Command",
      null,
      undefined,
    ];

    for (const value of notAgentTypes) {
      expect(isAiAgentExecutedStepType(value as RunbookStepType)).toBe(false);
    }
  });

  test("a Runner is never handed ResourceCommand, in any spelling", () => {
    const spellings: Array<string> = [
      RunbookStepType.ResourceCommand,
      "resourcecommand",
      "RESOURCECOMMAND",
    ];

    for (const value of spellings) {
      expect(isRunnerExecutedStepType(value as RunbookStepType)).toBe(false);
    }
  });
});
