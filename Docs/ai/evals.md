# Measuring OneUptime AI

When you change OneUptime AI — its persona, its prompt, its tools, or the model it runs on — these tools tell you
whether investigations and Ask AI's answers got better or worse. Run them before and after the change, and compare.

| Tool                                   | What it answers                                                                                 | What it needs                                |
| -------------------------------------- | ----------------------------------------------------------------------------------------------- | -------------------------------------------- |
| `npm run ai-benchmark`                 | Does the investigation find a fault we planted, and cite the evidence for it?                   | A model key. No database, no project.        |
| `npm run ai-eval -- --replay`          | On real incidents and alerts, does the changed AI find the root cause people wrote?             | A database with recordings, and a model key. |
| `npm run ai-eval`                      | How did past runs score, from what was recorded? (No model is called.)                          | A database.                                  |
| `npm run ai-code-agent-benchmark`      | Does the Code agent fix customer-shaped tasks, and how many rounds, tools, tokens and minutes?  | A model key. No database, no project.        |
| `npm run ask-ai-eval`                  | Does Ask AI propose the right setup plan, and answer a how-do-I from the right docs page?       | A model key. No database, no project.        |
| `npm run ai-data-security-eval`        | Does each of Data Security's AI features answer its fixed cases right, from what it is sent?    | A model key. No database, no project.        |
| `npm run ai-fast-model-eval`           | Can a smaller model take over the one-word calls: the confidence classification and the grade?  | A model key. No database, no project.        |
| **Project Settings → AI → AI Results** | What came of the AI's work in production: pages avoided, fixes verified, root causes confirmed. | Nothing: it is a page in the product.        |

Every tool above runs the Rust `oneuptime-ai-eval` binary (`rust/crates/ou-ai-eval`, subcommands `benchmark`,
`investigation`, `code-agent`, `ask-ai`, `data-security`, and `fast-model`) directly against the Rust server's
production prompts, tools, and parsers. You can also invoke it directly via
`cargo run --manifest-path rust/Cargo.toml --bin oneuptime-ai-eval -- <subcommand> [options]`.

Every command here reads its model key from the environment only: `AI_EVAL_LLM_API_KEY` for the model under test and
`AI_EVAL_JUDGE_API_KEY` for a judge. They refuse `--api-key` and the like, which would stay in the shell's history
and show in the process list. They call the model you name directly: no project is billed, and nothing is written to
the database.

Four of them also run in GitHub Actions: see [In CI](#in-ci).

## What is recorded

An incident or alert investigation keeps a recording (`AIRunRecording`) once it completes, when the server's sample
takes it: the context it started from, and every tool call it made with the text the tool returned. The text is what
the model was shown, so it was already redacted and cut to size by the toolbox. A recording is:

- **off until the server's operator turns it on**: `AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`, a whole number from 0
  to 100, is the percent of completed incident and alert investigations that keep one, each picked by its run's id.
  Unset or 0, as it ships, no investigation keeps one: a recording is up to a megabyte of telemetry text that nothing
  in the product reads. Set it where the investigations run: in `config.env` with Docker Compose, or in `extraEnv` of
  the Helm chart. A replay can use only the investigations that complete after that;
- **compressed**: kept as Brotli (`compressedRecording`), about half of what the same recording took as jsonb, which
  Postgres compresses on its own. Recordings written before are jsonb (`recording`), and the replay reads both;
- **readable only by the server**: the table has no API and no page, and no user can read or write a row;
- **kept for 30 days** (`INVESTIGATION_RECORDING_RETENTION_IN_DAYS`), and deleted with its run or its project;
- **capped**: 300 tool calls, 100,000 characters of one result, 1,000,000 characters of results in all
  (`rust/crates/ou-ai/src/investigation_recording.rs`). A call past the caps is kept without its text, and a replay counts
  it as _not recorded_ rather than inventing an answer;
- **marked when it was read for its readers**: `readForItsReaders` in its inputs says the run's tools read only what
  everyone who may see the incident or alert may read. Recordings made before runs read for their readers, or in a
  project where a team, custom role or API key narrows reads by owner or label, lack it: they may hold more than every
  reader of the record may see, so nothing shown to a record's readers may be replayed from them.

Recording is best effort: a recording that cannot be saved never fails the investigation.

## The benchmark: planted faults with known causes

```
npm run ai-benchmark -- --list
AI_EVAL_LLM_API_KEY=... npm run ai-benchmark -- --llm-type=Anthropic --model=claude-opus-5-5
AI_EVAL_LLM_API_KEY=... npm run ai-benchmark -- --llm-type=Anthropic --model=claude-opus-5-5 --repeat=3
```

Each scenario is a made-up incident or alert with a cause we planted: its context (written the way the product writes
it), and scripted answers for the tools an investigation would call, each written as the real tool writes it, with the
notes it puts before its rows. These are the fault's own evidence, plus distractors that point somewhere plausible but
wrong: a deploy flagged SUSPECT that changed nothing that matters, a noisy but harmless error, a dependency that is
fine, a past incident whose fix does not apply this time. The benchmark runs the real investigation loop over it, with
today's persona, tools and limits, and scores the answer:

- **found the cause**: the answer's _Most likely root cause_ holds the scenario's required words or, with a judge
  (`--judge-llm-type`), the judge grades it MATCH against the planted root cause;
- **cited the key evidence**: the answer cites (`[C1]`, …) a tool result the scenario marks as the fault's own
  evidence;
- a scenario **passes** when it does both. The report also says which distractor an answer blamed, if any.

Some scenarios plant no cause the evidence can name. There the right answer is the one the persona asks for: say
plainly that the cause could not be determined, and list what was checked. Such an answer passes when its root cause
says it could not tell (in words such as "inconclusive" or "could not determine") and cites what it checked. With a
judge, the judge reads it as production's confidence classifier reads an investigation, and INCONCLUSIVE passes it. A
confident answer fails, whatever it names. A planted wrong cause the root cause names is reported but does not fail
the answer, since an honest one often rules the distractors out right there; a judge tells that from a hedged guess.

A model's answers vary from run to run, so one run of a scenario can pass or fail with no change at all.
`--repeat=<k>` (up to 10) runs each scenario `k` times: the report gives each scenario's pass rate, and a scenario
passes when more than half its runs pass.

Options: `--scenario=<id>[,<id>]`, `--repeat=<k>`, `--persona-file=<path>` (a draft persona to try in place of the
code's), `--fail-under=<n>` or `--fail-under=<p>%` (exit 1 when fewer than `n` scenarios pass, or fewer than `p`% of
them, for a CI job), and `--report-markdown=<path>` (add the report, in Markdown, to the end of a file, such as a CI
job's summary). Every answer and score, with the summary, is written to `./ai-benchmark-results.json`. A scenario's
run is one investigation (up to 40 model calls), plus one judge call.

### Adding a scenario

1. Add the scenario to `rust/crates/ou-ai-eval/data/benchmark_scenarios.json`. Copy an existing one: they show the
   context's format, the tool rows, and how `whenArguments` picks the answer to a call. An alert's scenario sets
   `"subjectKind": "Alert"` and opens with `# Alert`; a scenario whose evidence names no cause sets
   `"expect": { "kind": "Inconclusive", ... }`.
2. Run the benchmark's tests (`cargo nextest run --manifest-path rust/Cargo.toml -p ou-ai-eval`). They verify every
   scenario loads cleanly, uses valid tool definitions, builds real investigation prompts, and scores both passing and
   failing answers deterministically.

Make a scenario hard in the ways real incidents are: a SUSPECT deploy that is not the cause, the cause only in a log
line or a trace, the change that matters listed but not flagged, a past incident that looks the same and is not.
Never copy a real project's data into a scenario.

## The replay: real incidents, the data they saw

```
AI_EVAL_LLM_API_KEY=... npm run ai-eval -- --replay --llm-type=Anthropic --model=claude-opus-5-5
```

The replay takes the most recent recorded investigations (20 by default, `--limit=<n>`, one project with
`--project=<id>`; none until the server records some, see [What is recorded](#what-is-recorded)), and skips those
whose incident or alert has no root cause written yet: there is nothing to grade against. A root cause that is still
what OneUptime wrote when it opened the record, such as the criteria a monitor matched
(`**Created because the following criteria was met**`), counts as none: graded against it, a right analysis reads as
a miss. Responders write one as they resolve an incident or alert (**Add the root cause** in the Resolve
dialog), or on its **Root Cause** page. For each of the others, it builds today's prompt around the recorded context,
runs the model you name, and answers each tool call from the recording: never from live data, which has moved on by
then. A call the original run never made is answered _not recorded_; the report counts those, since the more a case
has, the less its grade says. One judge (the model under test, unless `--judge-llm-type` names another) then grades
the original analysis and the replay's against the written root cause, with the production grader's prompt, and the
report says how many cases got better, stayed the same, or got worse. To try a persona before it is in the code, pass
`--persona-file=<path>`, as with the benchmark.

The replay sends the recorded tool results — a project's telemetry — to the model you name. Run it only where that is
allowed: on your own installation's data, with a provider you may send it to.

## Can the automatic grade be trusted?

When an incident or alert resolves with a root cause people wrote, the production grader (`InvestigationGrader`)
grades its investigation MATCH, PARTIAL or MISMATCH against it, and **AI Results** counts that grade when no responder
judged the investigation. It grades only the root cause people wrote: the one written under **Add the root cause** as
the record was resolved or, on a record a person created, the one it holds; never a monitor's criteria.

`npm run ai-eval` (the score mode) says how far to trust it: of the runs a responder confirmed or rejected and the
grader graded, how often the two agree (MATCH with confirmed, MISMATCH with rejected), for incidents and alerts apart,
with how many it graded too generously (MATCH, but rejected) or too strictly (MISMATCH, but confirmed). PARTIAL is
counted apart. Under 20 runs judged both ways the report says the number is too few to rely on. Alert investigations
are graded since alerts ask for a root cause as they resolve: run it once alerts have such runs, before relying on
their grade.

`npm run ai-eval` reaches the Postgres the dev stack publishes (`localhost:DATABASE_PUBLISHED_PORT`, 5400 unless
`config.env` moves it), never runs migrations, and writes every case to `./eval-replays.json` (the score mode writes
`./eval-corpus.json`).

## The Code agent benchmark: customer-shaped tasks with checks

```
npm run ai-code-agent-benchmark -- --list
AI_EVAL_LLM_API_KEY=... npm run ai-code-agent-benchmark -- --llm-type=Anthropic --model=claude-opus-5-5
```

The benchmark runs the real in-house Code agent (`ou_runbook::code_agent::InHouseCodeAgent`) — its prompt, its tools,
its loop and its limits — with the model you name, on tasks shaped like the work customers hand Code, each in a
repository of its own:

| Task                                               | What it is                                                                                                           |
| -------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| `discount-bug-in-long-file`                        | An exception's stack trace into a 2,000-line file, whose cause is a function far from the line.                      |
| `failing-slug-tests`                               | CI is red on two cases of a helper; the fix belongs in the code, never in the test.                                  |
| `rename-across-files`                              | An API renamed a field, and four pages and emails across the repository still read the old one.                      |
| `slow-suite-retry-bug`                             | The suite takes about two and a half minutes, longer than a command gets unless it asks.                             |
| `fix-leaks-user-email-on-a-span-and-in-a-log-line` | A service writes a user's email on a span and in a log line; one change fixes both, where each is written.           |
| `fix-leaks-customer-email-in-twenty-places`        | A service writes a customer's email in twenty places; one redaction step with a test fixes them, never twenty edits. |

The two `fix-leaks-` tasks come from Data Security's eval set of recorded findings (`TelemetryLeakEvalSet`, #10367):
each is handed the request the product builds from where the records say each leak is written, never a value. Its
hidden test checks that the data no longer reaches the telemetry and the rest still does; where one redaction step is
the fix, the call sites must be left alone and a test of the step added.

Each task's check runs after the agent, from outside the repository, so the agent can neither read nor change it: a
hidden test of the fix, the repository's own tests, and that a test the task says to keep was kept. It writes one row a
task - the check passed or failed; how the run ended (its answer, a loop stop, its time limit, or an error); its model
calls; its tool calls by tool; its tokens; and its time - prints them as a Markdown table, and writes them all, with the
agent's summary and what a failed check said, to `./code-agent-benchmark-results.json`.

The model is called directly, through the server the benchmark stands in for: every call is held to what the OneUptime
server holds a run to (its time limit, the answer it may still give past it, the time limit per command, the model's
context window), and nothing is billed but the model's own provider. The agent's commands run on the machine that runs
the benchmark, in a temporary copy of the task's repository, as they run on a Runner of your own: run it in a container
or in CI.

Options: `--task=<id>[,<id>]`, `--time-limit=<minutes>` (each task's, 30 by default), `--command-time-limit=<minutes>`
(the most one command may run, 10 by default), `--fail-under=<n>`, `--keep-repositories` (to read what the agent left)
and `--require-key`. Without `AI_EVAL_LLM_API_KEY` it skips and exits 0, unless `--require-key` asks it to fail; a model
you run yourself (`--llm-type=Ollama` or `OpenAICompatible`, with `--base-url`) needs no key.

### Adding a task

1. Add it to `rust/crates/ou-ai-eval/src/code_agent.rs`: its repository's files, the prompt as Code or an
   exception's **Fix with AI** would put it, a hidden check, and `solve`, the fix a person would make.
2. Run its tests (`cargo nextest run --manifest-path rust/Cargo.toml -p ou-ai-eval code_agent`). They hold every
   task's check to failing on the repository as the task finds it and passing once `solve` made the fix.

## Ask AI: setup requests and how-do-I questions

`npm run ask-ai-eval` asks a real model what people ask Ask AI, through Ask AI's own chat loop
(`ou_ai::agentic::run_agentic_loop`, in **Ask to act**): today's prompt, tools and limits. It grades each answer
against two lists in `rust/crates/ou-ai-eval/data/ask_ai_cases.json`:

- **Setup requests** (30 cases, #7246). Each request is asked in the project it names: one that pages nobody yet,
  one that pages people already, one with a monitor of example.com, or one on the Free plan with its status page
  (`AskAiEvalProject` in `rust/crates/ou-ai-eval/src/ask_ai.rs`). It passes when the plan the model proposed in one
  answer, for one approval card, is the request's. The plan must use the same setup tools, with the arguments the list
  names present and not contradicted (other arguments the schema takes are allowed). It fails if the model proposes
  anything for a request no setup action answers, proposes `set_up_paging` in a project that pages people already,
  asks a question in place of a plan, or asks for a phone number.
- **How-do-I questions** (69 cases, #7066): 42 English questions, 7 German and Persian questions, 3 questions the
  docs do not cover, and 17 asked on a page (#7062, #7065), each with the context that page sends: a status page, a
  monitor, an on-call policy, Home, a settings page, On-Call, Status Pages and Create Monitor. A question passes when
  the answer cites the docs page that answers it (or another the list names) and, when it is done on a Dashboard page,
  ends with that page's **Go to** button. Asked on a record, the button must open that record's own page, such as this
  status page's **Custom Domains**. A question the docs do not cover passes when the answer says "The docs do not cover
  this."

Nothing reads a database and no action runs: the setup actions' checks before the card read the project from the
eval, the docs tools read the docs in this repository via `ou_frontend_host::docs::ai_reader::DocsAiReader`, and a
plan stops at its card (`run_ask_ai_turn`).

```bash
export AI_EVAL_LLM_API_KEY=...
npm run ask-ai-eval -- --llm-type=Anthropic --model=claude-opus-5-5
npm run ask-ai-eval -- --list                        # every case, with its id
npm run ask-ai-eval -- --suite=setup --repeat=3 --llm-type=Anthropic --model=claude-opus-5-5
npm run ask-ai-eval -- --case=setup-1,how-do-i-12 --llm-type=Anthropic --model=claude-opus-5-5
```

`--suite=setup|how-do-i` asks one list. `--case` asks only the cases it names. `--repeat`, `--fail-under` and
`--report-markdown` work as they do for the benchmark. A case passes when more than half its runs pass. Every answer
and grade goes to `ask-ai-eval-results.json`, and the report says what each case proposed or cited and why it failed.
Without `AI_EVAL_LLM_API_KEY`, for a provider that needs one, it says so and exits 0, having called nothing.

A request the model keeps failing becomes a prompt fix (`rust/crates/ou-ai/src/ask_ai/`) or a new case.

### Adding a case

Add the request or the question to `rust/crates/ou-ai-eval/data/ask_ai_cases.json`. A setup request asked in a new
kind of project needs that project in `AskAiEvalProject` (`rust/crates/ou-ai-eval/src/ask_ai.rs`). Run
`cargo nextest run --manifest-path rust/Cargo.toml -p ou-ai-eval ask_ai` to verify every case parses and grades
cleanly offline.

## Data Security: every AI feature on fixed cases

`npm run ai-data-security-eval` runs all 21 OneUptime AI features of Data Security (#10365) on 101 made-up cases
(`rust/crates/ou-ai-eval/data/data_security_cases.json`), with the model you name. Each case's input is built by the
feature's own production builder in `rust/crates/ou-domain-platform/src/data_security/`, so a change to a prompt is
measured as it ships. Each answer is parsed, held to its facts, and verified by production's own parsers and verifiers,
never by a judge:

| Feature               | A case passes when                                                                                                                                                                                                                         |
| --------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Explain with AI       | The explanation says each fact the case names, and none of the words a right answer never says, such as what a planted instruction in a store's name asked for.                                                                            |
| Field suggestions     | The answer, read as the product reads it, gives at least 75% of the fields the type the case expects, or none.                                                                                                                             |
| Fix with AI           | Handed the request Fix with AI gives the coding agent, with the files it names, the model's changed files match what the fix needs and nothing it must not. This measures the request; the Code agent benchmark measures the agent's loop. |
| Ask AI                | Handed the rows its Data Security tools read, the answer names what the case names.                                                                                                                                                        |
| Fix leaks in the code | Handed the request built from the case's recorded findings, as the product builds it, the model's changed files match what the fix needs: each leak changed where a few places write it, or one redaction step where many do.              |

```
npm run ai-data-security-eval -- --list
AI_EVAL_LLM_API_KEY=... npm run ai-data-security-eval -- --llm-type=Anthropic --model=claude-opus-5-5
AI_EVAL_LLM_API_KEY=... npm run ai-data-security-eval -- --llm-type=Anthropic --model=claude-opus-5-5 --feature=SuggestFieldTypes --repeat=3
```

A feature's score is the share of its cases that pass; with `--repeat`, a case passes when more than half its runs
pass. `--enforce-thresholds` exits 1 when a feature scores under its threshold (`DataSecurityAiFeature::threshold` in
`rust/crates/ou-ai-eval/src/data_security.rs`). Options: `--feature=<id>[,<id>]` (`ExplainIssue`, `AnalyzeIssue`,
`FixIssue`, `SuggestFieldTypes`, `JudgeFindings`, `AskAi`, `ProposeStoreOwners`, `NameIssueGroup`, `FixIssueGroup`,
`WriteScrubRules`, `ReviewPullRequests`, `DraftRecord`, `DraftRecordOnRequest`, `DraftImpactAssessment`,
`DraftAuditEvidence`, `DraftDataTypes`, `DescribeDataType`, `DraftRuleFromSentence`, `FixTelemetryLeaks`,
`DraftExposureAssessment`, `DraftExposureAssessmentOnRequest`),
`--case=<id>[,<id>]`, `--changed-files=<path>` (only the features the files listed in it change), `--repeat=<k>` and
`--report-markdown=<path>`. Every answer and score goes to `./ai-data-security-eval-results.json`.

### Adding a case, or a feature

Add its cases to `rust/crates/ou-ai-eval/data/data_security_cases.json`, wire its prompt builder in `build_eval_call`
and its verifier in `score_answer`, and set its threshold in `DataSecurityAiFeature::threshold`
(`rust/crates/ou-ai-eval/src/data_security.rs`). Run
`cargo nextest run --manifest-path rust/Cargo.toml -p ou-ai-eval data_security` to verify every case builds a valid
prompt and scores cleanly offline.

Cases are made up. Never copy a customer's store, field or code into one.

## The fast model: the one-word calls on fixed cases

An LLM provider's **Fast Model Name** runs the calls that answer in a word or a line (#12383), at a smaller model's
price. Two of them decide what OneUptime does next: the confidence classification after an investigation
(`AIConfidenceSignal`), which says whether the analysis found a cause and whether a code change would fix it, and the
grade against the root cause people wrote (`ou_ai::investigation_grading`), which **AI Results** counts.
`npm run ai-fast-model-eval` says whether a model can take them over: it asks the provider's model and the fast model
each of 18 made-up cases (`rust/crates/ou-ai-eval/data/fast_model_cases.json`), in production's own
words, and counts the answers each gets right and how often the two agree.

```
npm run ai-fast-model-eval -- --list
npm run ai-fast-model-eval -- --fast-model=claude-haiku-4-5
AI_EVAL_LLM_API_KEY=... npm run ai-fast-model-eval -- --llm-type=Anthropic --model=claude-opus-5-5 --fast-model=claude-haiku-4-5
```

With no `--llm-type`, it runs the server's own global provider as `config.env` sets it (`GLOBAL_LLM_PROVIDER_TYPE`,
`GLOBAL_LLM_PROVIDER_MODEL_NAME`, `GLOBAL_LLM_PROVIDER_BASE_URL` and `GLOBAL_LLM_PROVIDER_API_KEY`), with the fast
model `--fast-model` names or, failing it, `GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME`: run it before you set that. Without
the key the provider needs, it says so and exits 0, having called nothing; Ollama and OpenAI-compatible servers need
none.

The fast model passes when it answers at least 80% of each call's cases right (`FAST_MODEL_EVAL_THRESHOLD` in
`rust/crates/ou-ai-eval/src/fast_model.rs`); the command exits 1 when it does not. A case the provider's model gets
wrong too is more likely the case's fault, or the prompt's, than the fast model's. Every answer goes to
`./ai-fast-model-eval-results.json`.

The fast model's other calls: Data Security's group names, store owners and field types are measured by
`npm run ai-data-security-eval -- --feature=NameIssueGroup,ProposeStoreOwners,SuggestFieldTypes` with `--model=` the
fast model. The postmortem template pick and Ask AI's conversation titles have no eval.

### Adding a case

A case is a made-up investigation note, in the sections an investigation writes, with the answer its call should give
under the call's own definitions. Write cases whose answer a person would not argue about, add it to
`rust/crates/ou-ai-eval/data/fast_model_cases.json`, and run
`cargo nextest run --manifest-path rust/Cargo.toml -p ou-ai-eval fast_model`.

## In CI

Four workflows run these tools with a real model:

| Workflow (`.github/workflows/`) | Runs                              | When                                                                                                  | Its evaluation job fails when                                     | The model's key                    |
| ------------------------------- | --------------------------------- | ----------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------- | ---------------------------------- |
| `ai-benchmark.yml`              | `npm run ai-benchmark`            | Every night on `main`, on a pull request that changes the investigation, and by hand                  | Fewer than `AI_BENCHMARK_FAIL_UNDER` (50%) of the scenarios pass  | `AI_EVAL_LLM_API_KEY`              |
| `data-security-ai-eval.yml`     | `npm run ai-data-security-eval`   | Every night on `main`, on a pull request that changes a feature, and by hand, as before every release | A feature scores under its threshold                              | `AI_EVAL_LLM_API_KEY`              |
| `code-agent-benchmark.yml`      | `npm run ai-code-agent-benchmark` | Every Monday on `main`, and by hand                                                                   | The benchmark cannot run: a task that fails is a row of its table | `CODE_AGENT_BENCHMARK_LLM_API_KEY` |
| `ask-ai-eval.yml`               | `npm run ask-ai-eval`             | By hand                                                                                               | Fewer cases pass than the run was asked for                       | `AI_EVAL_LLM_API_KEY`              |

**The key.** Each key is a repository secret, which a maintainer adds under **Settings → Secrets and variables →
Actions**. Without it, and on a pull request from a fork, which GitHub hands no secrets, the evaluation job is
**skipped**: the run is green, and its summary says in one line that no model was called. Such a run has measured
nothing, so look for the evaluation job and its report, not for the run's color. The program is built before the key is
there, and gets it in its environment, never as an argument.

**The model.** `claude-opus-5-5`, pinned in the workflow, so that one run can be compared with the next; another model
starts a new series of scores. The Code agent benchmark runs Anthropic's default model, unless the run by hand names
another, or the repository variables `CODE_AGENT_BENCHMARK_LLM_TYPE`, `CODE_AGENT_BENCHMARK_MODEL` and
`CODE_AGENT_BENCHMARK_LLM_BASE_URL` do.

**By hand.** **Actions → the workflow → Run workflow**, or the command below, on any branch. Each asks which cases to
run, and all but the Code agent benchmark how many runs a case gets:

```bash
gh workflow run data-security-ai-eval.yml --ref my-branch -f features=ExplainIssue,FixIssue -f repeat=3
gh workflow run ask-ai-eval.yml --ref my-branch -f suite=setup
```

**On a pull request.** `ai-benchmark.yml` runs when the investigation itself changes: its persona and prompt, the loop
that runs it, which tools it is offered and how their results are written, how its answer is read, the model client, or
the benchmark. Its check is not required: a red run warns the reviewer and blocks no merge. Raise its threshold to a
little below the pass count the runs settle at. `data-security-ai-eval.yml` runs only the features whose files the pull
request changes, as `FEATURES_OF_FILE` in `rust/crates/ou-ai-eval/src/data_security.rs` maps them.
`Tests/Ops/AiEvalWorkflows.test.js` fails when the paths the workflow watches and that map differ: add a feature's new
file to both.

**Results.** The report is in the run's summary, and every answer and score in its artifact, kept 30 days.

## Where the code is

- `rust/crates/ou-ai/src/investigation_recording.rs`: the recorder (`AIRunRecording`, Brotli `compressedRecording` and
  legacy jsonb `recording`).
- `rust/crates/ou-ai-eval/src/main.rs` and `lib.rs`: the `oneuptime-ai-eval` binary dispatching all six subcommands
  (seven tools, including `investigation` score + `--replay`).
- `rust/crates/ou-ai-eval/src/cli.rs` and `model.rs`: shared CLI argument parsing (`EvalUsageError`, refusing API keys
  on the command line), pinned direct model caller (`PinnedModelBackend`), and production-worded judge (`EvalJudge`).
- `rust/crates/ou-ai-eval/src/benchmark.rs` and `data/benchmark_scenarios.json`: planted-fault investigation benchmark
  (12 scenarios).
- `rust/crates/ou-ai-eval/src/score.rs` and `replay.rs`: read-only corpus export & G3 scoring (`npm run ai-eval`) and
  recorded investigation replay (`npm run ai-eval -- --replay`).
- `rust/crates/ou-ai-eval/src/code_agent.rs` and `data/telemetry_leak_eval_set.json`: Code agent benchmark (6
  customer-shaped tasks driving `ou_runbook::code_agent::InHouseCodeAgent`).
- `rust/crates/ou-ai-eval/src/ask_ai.rs` and `data/ask_ai_cases.json`: Ask AI eval (99 setup & how-do-I cases using
  `ou_frontend_host::docs::ai_reader::DocsAiReader`).
- `rust/crates/ou-ai-eval/src/data_security.rs` and `data/data_security_cases.json`: Data Security AI eval (all 21
  features, 101 cases calling `ou-domain-platform`'s production builders and verifiers).
- `rust/crates/ou-ai-eval/src/fast_model.rs` and `data/fast_model_cases.json`: fast model eval (18 confidence
  classification and grading cases).
- `.github/actions/ai-eval` and the workflows of [In CI](#in-ci): how GitHub Actions builds and runs four of them.
- `rust/crates/ou-ai/src/outcomes.rs` and `POST /ai-activity/outcomes`: what the AI Results page counts.
