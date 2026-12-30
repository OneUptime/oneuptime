"use strict";

/**
 * The workflows that measure OneUptime AI with a real model
 * (Docs/ai/evals.md): the Data Security AI Eval, the AI Benchmark, the Code
 * Agent Benchmark and the Ask AI Eval. Each builds the program
 * oneuptime-ai-eval (rust/crates/ou-ai-eval) and runs one of its evaluations.
 *
 * None of them turns red when it stops measuring. A path filter that no longer
 * names a prompt's file runs nothing; an option the program does not know is
 * ignored, so a renamed --changed-files has a pull request pay for every
 * feature; a key that is not there skips the evaluation. So this suite plays
 * the workflows without a model: their scripts run in bash as they do on
 * GitHub, with a stand-in for the program that writes down what it was given.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const { evaluateExpressions, stepRuns } = require("./Utils/WorkflowExpression");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOWS = ".github/workflows";
const BUILD_ACTION = "./.github/actions/ai-eval";
const PROGRAM = "rust/target/debug/oneuptime-ai-eval";
const PROGRAM_SOURCES = "rust/crates/ou-ai-eval/src";
const KEY = "a-key-made-up-for-this-test";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const EVALUATIONS = [
  {
    file: "data-security-ai-eval.yml",
    job: "eval",
    secret: "AI_EVAL_LLM_API_KEY",
    subcommand: "data-security",
    source: "data_security.rs",
    results: "ai-data-security-eval-results.json",
    events: ["pull_request", "schedule", "workflow_dispatch"],
  },
  {
    file: "ai-benchmark.yml",
    job: "benchmark",
    secret: "AI_EVAL_LLM_API_KEY",
    subcommand: "benchmark",
    source: "benchmark.rs",
    results: "ai-benchmark-results.json",
    events: ["pull_request", "schedule", "workflow_dispatch"],
  },
  {
    file: "code-agent-benchmark.yml",
    job: "benchmark",
    secret: "CODE_AGENT_BENCHMARK_LLM_API_KEY",
    subcommand: "code-agent",
    source: "code_agent.rs",
    results: "code-agent-benchmark-results.json",
    events: ["schedule", "workflow_dispatch"],
  },
  {
    file: "ask-ai-eval.yml",
    job: "eval",
    secret: "AI_EVAL_LLM_API_KEY",
    subcommand: "ask-ai",
    source: "ask_ai.rs",
    results: "ask-ai-eval-results.json",
    events: ["workflow_dispatch"],
  },
].map((evaluation) => {
  const workflow = yaml.load(read(`${WORKFLOWS}/${evaluation.file}`));
  const steps = workflow.jobs[evaluation.job].steps;
  return {
    ...evaluation,
    workflow,
    triggers: workflow.on,
    keyJob: workflow.jobs.key,
    evaluationJob: workflow.jobs[evaluation.job],
    steps,
    runStep: steps.find((step) => {
      return (step.run || "").includes(PROGRAM);
    }),
  };
});

const EACH = EVALUATIONS.map((evaluation) => {
  return [evaluation.workflow.name, evaluation];
});
const ON_PULL_REQUESTS = EACH.filter(([, evaluation]) => {
  return evaluation.events.includes("pull_request");
});
const [DATA_SECURITY, BENCHMARK, CODE_AGENT, ASK_AI] = EVALUATIONS;

let folder;

beforeEach(() => {
  folder = fs.mkdtempSync(path.join(os.tmpdir(), "ai-eval-workflow-"));
  const program = path.join(folder, PROGRAM);
  fs.mkdirSync(path.dirname(program), { recursive: true });
  fs.writeFileSync(
    program,
    [
      "#!/bin/bash",
      "printf '%s\\n' \"$@\" > given.txt",
      "env > environment.txt",
      "echo 'Running...'",
      "echo '| Task | Shape |'",
      "echo '| slow-suite | bug |'",
      "[ -f fails ] && exit 1 || exit 0",
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
});

afterEach(() => {
  fs.rmSync(folder, { recursive: true, force: true });
});

function written(name) {
  const file = path.join(folder, name);
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
}

/**
 * Runs a step's script as GitHub does: `bash -e`, and with pipefail when the
 * step says `shell: bash`.
 * @param {object} evaluation - One of EVALUATIONS
 * @param {object} job - The job the step belongs to
 * @param {object} step - The step
 * @param {object} contexts - What its expressions read: github, inputs, secrets
 * @returns {{ status: number, output: string }}
 */
function play(evaluation, job, step, contexts) {
  const environment = {
    ...evaluation.workflow.env,
    ...job.env,
    ...step.env,
  };
  const result = spawnSync(
    "bash",
    [
      ...(step.shell === "bash"
        ? ["--noprofile", "--norc", "-eo", "pipefail"]
        : ["-e"]),
      "-c",
      step.run,
    ],
    {
      cwd: folder,
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        GITHUB_OUTPUT: path.join(folder, "output.txt"),
        GITHUB_STEP_SUMMARY: path.join(folder, "summary.md"),
        GITHUB_REPOSITORY_OWNER: "OneUptime",
        ...Object.fromEntries(
          Object.entries(environment).map(([name, value]) => {
            return [name, evaluateExpressions(String(value), contexts)];
          }),
        ),
      },
    },
  );
  return { status: result.status, output: `${result.stdout}${result.stderr}` };
}

function secretsOf(evaluation) {
  return { [evaluation.secret]: KEY };
}

/**
 * What the program is given when a run reaches it.
 * @param {object} evaluation - One of EVALUATIONS
 * @param {object} contexts - What the run's expressions read
 * @returns {string[]} The program's arguments
 */
function argumentsOf(evaluation, contexts) {
  const { status, output } = play(
    evaluation,
    evaluation.evaluationJob,
    evaluation.runStep,
    { secrets: secretsOf(evaluation), ...contexts },
  );
  expect({ status, output }).toEqual({ status: 0, output: expect.any(String) });
  return written("given.txt").trimEnd().split("\n");
}

describe("when they run", () => {
  test.each(EACH)(
    "%s: on its events, and never on a push",
    (name, evaluation) => {
      expect(Object.keys(evaluation.triggers).sort()).toEqual(
        evaluation.events,
      );
      if (evaluation.triggers.schedule) {
        expect(evaluation.triggers.schedule).toHaveLength(1);
      }
    },
  );

  test.each(EACH)(
    "%s: by hand, it asks for nothing it cannot do without",
    (name, evaluation) => {
      const { inputs } = evaluation.triggers.workflow_dispatch;
      for (const input of Object.values(inputs)) {
        expect(input).toEqual({
          description: expect.any(String),
          required: false,
          default: expect.any(String),
        });
      }
    },
  );

  test.each(EACH)(
    "%s: its token reads the repository, nothing more",
    (name, evaluation) => {
      expect(evaluation.workflow.permissions).toEqual({ contents: "read" });
      for (const job of Object.values(evaluation.workflow.jobs)) {
        expect(job.permissions).toBeUndefined();
      }
    },
  );
});

describe("what a pull request runs", () => {
  /*
   * The paths rust/crates/ou-ai-eval/src/data_security.rs maps to the features
   * whose cases a change to them runs: a folder ends in "/".
   */
  function mappedPaths() {
    const source = read(
      DATA_SECURITY.triggers.pull_request.paths.find((file) => {
        return file.endsWith("/ou-ai-eval/src/data_security.rs");
      }),
    );
    const map = /\nconst FEATURES_OF_FILE: [^=]+= &\[\n([^]*?)\n\];/.exec(
      source,
    )[1];
    const paths = [...map.matchAll(/^ {4}\(\s*"([^"]+)",/gm)].map((entry) => {
      return entry[1];
    });
    // Every entry was read.
    expect(paths).toHaveLength(map.match(/^ {4}\(/gm).length);
    return paths;
  }

  test("Data Security: exactly the files the program maps to a feature are watched", () => {
    const mapped = mappedPaths().map((file) => {
      return file.endsWith("/") ? `${file}**` : file;
    });

    expect(mapped.length).toBeGreaterThan(40);
    expect([...DATA_SECURITY.triggers.pull_request.paths].sort()).toEqual(
      mapped.sort(),
    );
  });

  test.each(ON_PULL_REQUESTS)(
    "%s: every path it watches is in the repository",
    (name, evaluation) => {
      const { paths } = evaluation.triggers.pull_request;
      const wrong = paths.filter((pattern) => {
        const isFolder = pattern.endsWith("/**");
        const target = isFolder ? pattern.slice(0, -"/**".length) : pattern;
        const found = path.join(REPO_ROOT, target);
        return (
          target.includes("*") ||
          !fs.existsSync(found) ||
          fs.statSync(found).isDirectory() !== isFolder
        );
      });

      expect(wrong).toEqual([]);
      expect(paths).toContain(`${WORKFLOWS}/${evaluation.file}`);
    },
  );

  test("the AI Benchmark watches the investigation, not each tool's own words", () => {
    const { paths } = BENCHMARK.triggers.pull_request;

    expect(paths).toEqual(
      expect.arrayContaining([
        "rust/crates/ou-ai/src/investigation_engine.rs",
        "rust/crates/ou-ai/src/agentic/**",
        "rust/crates/ou-ai/src/llm/**",
        "rust/crates/ou-ai-eval/data/benchmark_scenarios.json",
      ]),
    );
    expect(paths).not.toContain("rust/crates/ou-ai/data/tool_definitions.json");
  });

  test("Data Security: only the features of the files the pull request itself changes", () => {
    const listed = DATA_SECURITY.steps.find((step) => {
      return (step.run || "").includes("changed-files.txt") && step.if;
    });
    const git = (...args) => {
      const result = spawnSync(
        "git",
        ["-c", "user.name=Test", "-c", "user.email=test@example.com", ...args],
        { cwd: folder, encoding: "utf8" },
      );
      expect({ args, status: result.status, error: result.stderr }).toEqual({
        args,
        status: 0,
        error: expect.any(String),
      });
    };
    const write = (name, text) => {
      fs.writeFileSync(path.join(folder, name), text);
    };

    // What actions/checkout checks out for a pull request: its merge with a
    // base branch that has moved on since.
    git("init", "--quiet", "--initial-branch=main");
    write("prompt.rs", "one\n");
    write("moved.rs", "the same text before and after\n");
    write("README.md", "one\n");
    git("add", "prompt.rs", "moved.rs", "README.md");
    git("commit", "--quiet", "--message=base");
    git("checkout", "--quiet", "-b", "change");
    write("prompt.rs", "two\n");
    git("mv", "moved.rs", "renamed.rs");
    git("commit", "--quiet", "--all", "--message=change");
    git("checkout", "--quiet", "main");
    write("README.md", "two\n");
    git("commit", "--quiet", "--all", "--message=meanwhile");
    git("merge", "--quiet", "--no-ff", "--no-edit", "change");

    expect(DATA_SECURITY.steps[0].with["fetch-depth"]).toBe(2);
    expect(
      ["pull_request", "schedule", "workflow_dispatch"].filter((event) => {
        return stepRuns(listed.if, {
          contexts: { github: { event_name: event } },
        });
      }),
    ).toEqual(["pull_request"]);
    expect(
      play(DATA_SECURITY, DATA_SECURITY.evaluationJob, listed, {}).status,
    ).toBe(0);
    expect(written("changed-files.txt").trim().split("\n").sort()).toEqual([
      "moved.rs",
      "prompt.rs",
      "renamed.rs",
    ]);
    expect(argumentsOf(DATA_SECURITY, {})).toContain(
      "--changed-files=changed-files.txt",
    );
  });
});

describe("the model's key", () => {
  function playKeyJob(evaluation, contexts) {
    expect(evaluation.keyJob.steps).toHaveLength(1);
    const { status, output } = play(
      evaluation,
      evaluation.keyJob,
      evaluation.keyJob.steps[0],
      contexts,
    );
    expect(status).toBe(0);
    const present = /^present=(.*)$/m.exec(written("output.txt"))[1];
    const runs = stepRuns(evaluation.evaluationJob.if, {
      contexts: { needs: { key: { outputs: { present } } } },
    });
    return { runs, output, summary: written("summary.md") };
  }

  test.each(EACH)(
    "%s: without it the evaluation is skipped, with one line that says why",
    (name, evaluation) => {
      const { runs, output, summary } = playKeyJob(evaluation, {});

      expect(runs).toBe(false);
      expect(evaluation.evaluationJob.needs).toBe("key");
      expect(evaluation.keyJob.outputs.present).toBe(
        "${{ steps.key.outputs.present }}",
      );
      expect(evaluation.keyJob.steps[0].id).toBe("key");
      expect(summary.trimEnd().split("\n")).toHaveLength(1);
      expect(summary).toMatch(/^Skipped: /);
      expect(summary).toContain(
        `the repository secret ${evaluation.secret} is not set`,
      );
      expect(output).toBe(`::notice title=${name}::${summary}`);
    },
  );

  test.each(ON_PULL_REQUESTS)(
    "%s: a pull request from a fork is told that it is one",
    (name, evaluation) => {
      const { runs, summary } = playKeyJob(evaluation, {
        github: { event: { pull_request: { head: { repo: { fork: true } } } } },
      });

      expect(runs).toBe(false);
      expect(summary).toContain("a pull request from a fork");
      expect(summary).not.toContain("is not set");
    },
  );

  test.each(EACH)(
    "%s: with it the evaluation runs, and the key is in no output",
    (name, evaluation) => {
      const { runs, output, summary } = playKeyJob(evaluation, {
        secrets: secretsOf(evaluation),
      });

      expect(runs).toBe(true);
      expect({ output, summary }).toEqual({ output: "", summary: "" });
      expect(written("output.txt")).toBe("present=true\n");
    },
  );

  test.each(EACH)(
    "%s: only the check and the finished program have it, in their environment",
    (name, evaluation) => {
      const { jobs, ...rest } = evaluation.workflow;
      const steps = Object.values(jobs).flatMap((job) => {
        return job.steps;
      });
      const holders = steps.filter((step) => {
        return JSON.stringify(step).includes("secrets.");
      });

      expect(holders).toEqual([evaluation.keyJob.steps[0], evaluation.runStep]);
      for (const { env, ...step } of holders) {
        expect(env.AI_EVAL_LLM_API_KEY).toBe(
          `\${{ secrets.${evaluation.secret} }}`,
        );
        expect(JSON.stringify(step)).not.toContain("secrets.");
      }
      for (const job of Object.values(jobs)) {
        const { steps: ignored, ...ofTheJob } = job;
        expect(JSON.stringify(ofTheJob)).not.toContain("secrets.");
      }
      expect(JSON.stringify(rest)).not.toContain("secrets.");

      const build = evaluation.steps.findIndex((step) => {
        return step.uses === BUILD_ACTION;
      });
      expect(build).toBeGreaterThan(0);
      expect(build).toBeLessThan(evaluation.steps.indexOf(evaluation.runStep));
    },
  );

  test("no script pastes an expression: what was asked for and the key are in the environment", () => {
    const action = yaml.load(read(`${BUILD_ACTION}/action.yml`));
    const scripts = [
      ...action.runs.steps,
      ...EVALUATIONS.flatMap((evaluation) => {
        return [...evaluation.keyJob.steps, ...evaluation.steps];
      }),
    ]
      .map((step) => {
        return step.run;
      })
      .filter(Boolean);

    expect(scripts.length).toBeGreaterThan(8);
    for (const script of scripts) {
      expect(script).not.toContain("${{");
    }
  });
});

describe("what they run", () => {
  test("Data Security: every feature against its threshold at night, and what was asked for by hand", () => {
    const common = [
      "--enforce-thresholds",
      `--report-markdown=${path.join(folder, "summary.md")}`,
    ];

    expect(argumentsOf(DATA_SECURITY, {})).toEqual([
      "data-security",
      "--llm-type=Anthropic",
      "--model=claude-opus-5-5",
      "--feature=",
      "--case=",
      "--repeat=1",
      ...common,
    ]);
    expect(
      argumentsOf(DATA_SECURITY, {
        inputs: { features: "ExplainIssue, FixIssue", cases: "", repeat: "3" },
      }),
    ).toEqual([
      "data-security",
      "--llm-type=Anthropic",
      "--model=claude-opus-5-5",
      "--feature=ExplainIssue, FixIssue",
      "--case=",
      "--repeat=3",
      ...common,
    ]);
  });

  test("AI Benchmark: every scenario at night, held to a share of them", () => {
    const given = argumentsOf(BENCHMARK, {});
    const failUnder = BENCHMARK.evaluationJob.env.AI_BENCHMARK_FAIL_UNDER;

    expect(given).toEqual([
      "benchmark",
      "--llm-type=Anthropic",
      "--model=claude-opus-5-5",
      "--repeat=1",
      "--scenario=",
      `--fail-under=${failUnder}`,
      `--report-markdown=${path.join(folder, "summary.md")}`,
    ]);
    expect(failUnder).toMatch(/^([1-9]\d?|100)%$/);
    expect(
      argumentsOf(BENCHMARK, { inputs: { repeat: "2", scenarios: "a,b" } }),
    ).toEqual(expect.arrayContaining(["--repeat=2", "--scenario=a,b"]));
  });

  test("Ask AI Eval: every case by hand, or those asked for", () => {
    expect(argumentsOf(ASK_AI, {})).toEqual([
      "ask-ai",
      "--llm-type=Anthropic",
      "--model=claude-opus-5-5",
      "--suite=",
      "--case=",
      "--repeat=1",
      "--fail-under=0",
      `--report-markdown=${path.join(folder, "summary.md")}`,
    ]);
    expect(
      argumentsOf(ASK_AI, {
        inputs: { suite: "setup", cases: "", repeat: "3", fail_under: "60%" },
      }),
    ).toEqual(
      expect.arrayContaining([
        "--suite=setup",
        "--repeat=3",
        "--fail-under=60%",
      ]),
    );
  });

  test("Code Agent Benchmark: the model the run names, else the repository's, else Anthropic's default", () => {
    const vars = {
      CODE_AGENT_BENCHMARK_LLM_TYPE: "OpenAICompatible",
      CODE_AGENT_BENCHMARK_MODEL: "a-model",
    };
    const inputs = { "llm-type": "Mistral", model: "another", tasks: "a,b" };

    expect(argumentsOf(CODE_AGENT, {})).toEqual([
      "code-agent",
      "--llm-type=Anthropic",
      "--model=",
      "--task=",
      "--require-key",
    ]);
    expect(argumentsOf(CODE_AGENT, { vars })).toEqual(
      expect.arrayContaining([
        "--llm-type=OpenAICompatible",
        "--model=a-model",
      ]),
    );
    expect(argumentsOf(CODE_AGENT, { vars, inputs })).toEqual(
      expect.arrayContaining([
        "--llm-type=Mistral",
        "--model=another",
        "--task=a,b",
      ]),
    );
  });

  test("Code Agent Benchmark: the program sees nothing of the runner's own, and its table is the summary", () => {
    argumentsOf(CODE_AGENT, {});
    const environment = written("environment.txt");

    expect(environment).toContain(`AI_EVAL_LLM_API_KEY=${KEY}`);
    expect(environment).not.toMatch(/^GITHUB_/m);

    const table = CODE_AGENT.steps.find((step) => {
      return (step.run || "").includes("GITHUB_STEP_SUMMARY");
    });
    expect(play(CODE_AGENT, CODE_AGENT.evaluationJob, table, {}).status).toBe(
      0,
    );
    expect(written("summary.md")).toBe(
      "| Task | Shape |\n| slow-suite | bug |\n",
    );
  });

  test.each(EACH)(
    "%s: the program knows what it is asked for",
    (name, evaluation) => {
      const program = [evaluation.source, "cli.rs", "main.rs"]
        .map((file) => {
          return read(`${PROGRAM_SOURCES}/${file}`);
        })
        .join("\n");
      fs.writeFileSync(path.join(folder, "changed-files.txt"), "");
      const [subcommand, ...options] = argumentsOf(evaluation, {});

      expect(subcommand).toBe(evaluation.subcommand);
      for (const known of [
        subcommand,
        ...options.map((option) => {
          return /^--([a-z-]+)/.exec(option)[1];
        }),
      ]) {
        expect(program).toContain(`"${known}"`);
      }
    },
  );

  test.each(EACH)(
    "%s: it is red when the program says no",
    (name, evaluation) => {
      fs.writeFileSync(path.join(folder, "fails"), "");
      const { status } = play(
        evaluation,
        evaluation.evaluationJob,
        evaluation.runStep,
        { secrets: secretsOf(evaluation) },
      );

      expect(status).toBe(1);
      expect(evaluation.runStep["continue-on-error"]).toBeUndefined();
      expect(evaluation.evaluationJob["continue-on-error"]).toBeUndefined();
    },
  );

  test.each(EACH)(
    "%s: what the program writes is kept, also when it says no",
    (name, evaluation) => {
      const kept = evaluation.steps[evaluation.steps.length - 1];

      expect(kept.uses).toMatch(/^actions\/upload-artifact@/);
      expect(kept.with.path).toBe(evaluation.results);
      expect(kept.with["retention-days"]).toBe(30);
      expect(stepRuns(kept.if, { failed: true })).toBe(true);
      expect(read(`${PROGRAM_SOURCES}/${evaluation.source}`)).toMatch(
        new RegExp(`_OUTPUT_PATH: &str = "\\./${evaluation.results}";`),
      );
      expect(read(".gitignore").split("\n")).toContain(evaluation.results);
    },
  );

  test("the build action builds the program the workflows run", () => {
    const build = yaml
      .load(read(`${BUILD_ACTION}/action.yml`))
      .runs.steps.find((step) => {
        return /\bcargo build\b/.test(step.run || "");
      });

    expect(build.run.split(/\s+/)).toEqual(
      expect.arrayContaining([
        "--locked",
        "rust/Cargo.toml",
        path.basename(PROGRAM),
      ]),
    );
    expect(build.run).not.toContain("--release");
    expect(read("rust/crates/ou-ai-eval/Cargo.toml")).toContain(
      `name = "${path.basename(PROGRAM)}"`,
    );
  });
});

describe("the guides", () => {
  const evals = read("Docs/ai/evals.md");
  const releasing = read("RELEASING.md");

  test.each(EACH)(
    "Docs/ai/evals.md: when %s runs, with which key and model",
    (name, evaluation) => {
      const row = evals.split("\n").find((line) => {
        return line.startsWith(`| \`${evaluation.file}\``);
      });

      expect(row).toContain(`\`${evaluation.secret}\``);
      expect(row.includes("Every ")).toBe(
        evaluation.events.includes("schedule"),
      );
      expect(row.includes("a pull request")).toBe(
        evaluation.events.includes("pull_request"),
      );
      if (evaluation.evaluationJob.env) {
        expect(evals).toContain(
          `**The model.** \`${evaluation.evaluationJob.env.EVAL_MODEL}\``,
        );
      }
    },
  );

  test("every workflow they name by its file is there, and can be started where they start it", () => {
    const named = [evals, releasing].flatMap((guide) => {
      return [
        ...guide.matchAll(
          /(\.github\/workflows\/|gh workflow run |--workflow[= ])([\w.-]+\.ya?ml)/g,
        ),
      ].map(([, by, file]) => {
        return { file, isStarted: by.startsWith("gh ") };
      });
    });

    expect(named.length).toBeGreaterThan(8);
    for (const { file, isStarted } of named) {
      expect(fs.readdirSync(path.join(REPO_ROOT, WORKFLOWS))).toContain(file);
      if (isStarted) {
        expect({
          file,
          events: Object.keys(yaml.load(read(`${WORKFLOWS}/${file}`)).on),
        }).toEqual({
          file,
          events: expect.arrayContaining(["workflow_dispatch"]),
        });
      }
    }
  });

  test("every workflow RELEASING.md says checks the release pull request runs on pull requests", () => {
    const onPullRequests = fs
      .readdirSync(path.join(REPO_ROOT, WORKFLOWS))
      .map((file) => {
        return yaml.load(read(`${WORKFLOWS}/${file}`));
      })
      .filter((workflow) => {
        return Object.keys(workflow.on).includes("pull_request");
      })
      .map((workflow) => {
        return workflow.name;
      });
    // The names begin with a capital; "the Terraform workflows" is a group.
    const named =
      /Every workflow that runs on `pull_request` runs on it - ([^]*?) - on the merge/
        .exec(releasing)[1]
        .replace(/\([^)]*\)/g, "")
        .split(",")
        .map((name) => {
          return name.replace(/\s+/g, " ").trim();
        })
        .filter((name) => {
          return /^[A-Z]/.test(name);
        });

    expect(named.length).toBeGreaterThan(5);
    expect(onPullRequests).toEqual(expect.arrayContaining(named));
  });

  test("RELEASING.md runs the Data Security AI Eval on the release branch", () => {
    expect(releasing).toMatch(
      /gh workflow run data-security-ai-eval\.yml --ref release-/,
    );
  });
});
