import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import URL from "../../../../Types/API/URL";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import CodeHostWriters, {
  CodeHostWriter,
  CodeHostWriterGap,
  CodeHostWriterResult,
} from "../../CodeRepository/CodeHost/CodeHostWriter";
import {
  CodeHostBranch,
  CodeHostCommitMade,
  CodeHostFileContent,
  CodeHostFileExpected,
  CodeHostFileWrite,
  CodeHostOpenedPullRequest,
  CodeHostReviewerRequestResult,
} from "../../CodeRepository/CodeHost/CodeHostTypes";
import CodeOwnersResolver, {
  ResolvedCodeOwners,
} from "../../CodeRepository/CodeOwnersResolver";
import CodeHostFilesMovedError from "../../CodeRepository/CodeHost/CodeHostFilesMovedError";
import {
  truncateLongText,
  truncateShortText,
} from "../../Database/TruncateColumnValue";
import OpenPullRequestCap, {
  OpenPullRequestCapDecision,
} from "../CodeFix/OpenPullRequestCap";
import {
  ObservabilityTool,
  PreparedMutation,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";
import {
  AI_ACTION_PLURAL_TITLES,
  AI_ACTION_TERMS,
  AI_ACTION_TITLES,
  AIActionSentence,
  aiActionPluralSentence,
  aiActionSentence,
  aiActionTerm,
} from "../../../../Types/AI/AIActionWords";
import { readRepositoryFile, resolveTargetRepository } from "./CodeTools";
import ChatCarriedRecords from "../Chat/ChatCarriedRecords";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import PromptText from "../../../../Utils/AI/PromptText";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import {
  CodeHost,
  CodeHostFacts,
} from "../../../../Types/CodeRepository/CodeHost";
import { CODE_CHANGE_PROPOSED_ON_KEY } from "../../../../Types/CodeRepository/CodeChangeProposedOnKey";
import {
  CodeChangeProposedOn,
  CodeFileProposedOn,
  CodeFileUnseen,
  CodeFileUnseenFinding,
  findCodeFilesChangedSinceProposed,
  readCodeChangeProposedOn,
} from "../../../../Types/CodeRepository/CodeFileSeen";
import {
  CodeChangeKind,
  CodeFileNow,
  CodeFilesReadNow,
  CodeFileTextNow,
  UnseenCodeChange,
  describeChangedSinceProposed,
  describeValuesNotWrittenBack,
  findCodeFilesValuesHidden,
  findUnseenCodeChange,
  getCodeChangeProposedOn,
  getCodeChangesHoldingPlaceholders,
  getCodeFilesSeenFromWrite,
  getGitBlobSha,
  readCodeFileTextsNow,
  readCodeFileVersionsNow,
  readCodeFilesNow,
} from "./CodeFilesSeen";
import { describeCodeFilesUnseenForReviewer } from "./CodeChangeReviewerNote";
import {
  CodeFileValuesRestored,
  restoreCodeFileValuesHidden,
} from "./CodeFileValuesRestored";
import logger from "../../Logger";

import {
  AI_TOOL_CITATIONS,
  AI_TOOL_CITATION_PLURALS,
} from "../../../../Types/AI/AIReadTableWords";
import { citationSentence, countedValue } from "./ReadTableWords";
import {
  PolicyActionCategory,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../../../Types/Policy/PolicyGateway";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";
/*
 * Tools that let the chat agent WRITE code: commit to a branch, and open a
 * pull request.
 *
 * The trust boundary here is the sharpest in the toolbox. This agent reads
 * telemetry — log lines and exception messages authored by whatever the
 * monitored application threw, which an attacker can influence — and it can
 * now turn that input into code. The answer to exactly this threat (a
 * prompt-injected log line must never become a merged backdoor) is
 * structural, not behavioural: a human reviews before anything merges.
 *
 * So the invariant these tools enforce, and which nothing here may relax:
 *   THE DEFAULT BRANCH IS NEVER WRITTEN. Protected branches are never written.
 * Every chat-authored commit lands somewhere a human must still merge from.
 * The default branch is read from the host rather than from our stored
 * mainBranchName, because that column is a copy made at import time and drifts.
 *
 * Chat writes to a repository on GitHub, GitLab, Forgejo or Gitea - through
 * the GitHub App, or the repository's connection (CodeHostWriter) - and
 * opens a pull request there: a merge request on GitLab. A Git server has
 * no pull requests to open, so chat writes nothing to one.
 */

let cachedUpdatePermissions: Array<Permission> | null = null;
/*
 * Writing code is gated on CodeRepository UPDATE AND the unified G1 policy
 * gateway (PolicyGatewayService: risk tiers, protected branches, sensitive
 * paths, change-freeze and active-incident gates, approval escalation, and
 * tamper-evident audit logging).
 *
 * Resolved lazily rather than at module load, for the same circular-dependency
 * reason as the read tools.
 */
const resolveUpdatePermissions: () => Array<Permission> =
  (): Array<Permission> => {
    if (!cachedUpdatePermissions) {
      cachedUpdatePermissions = new CodeRepository().getUpdatePermissions();
    }
    return cachedUpdatePermissions;
  };

/*
 * One commit's worth of edits. Chat has 16 tool calls; a sprawling refactor is
 * not what this is for, and each blob costs a round trip inside one 45s call.
 */
const MAX_FILES_PER_COMMIT: number = 10;
const MAX_FILE_BYTES: number = 256 * 1024;
const AI_BRANCH_PREFIX: string = "oneuptime-ai";

const FileChangesSchema: JSONObject = {
  type: "array",
  description:
    "The files to write. Each entry replaces that file's ENTIRE contents, so send the complete new file, not a diff or a fragment. Read the file with read_code_file first so you do not destroy code you never saw.",
  items: {
    type: "object",
    properties: {
      filePath: {
        type: "string",
        description:
          "Repository-relative path, e.g. 'src/billing/charge.ts'. A path that does not exist yet creates a new file.",
      },
      content: {
        type: "string",
        description: "The complete new contents of the file.",
      },
    },
    required: ["filePath", "content"],
  },
};

/*
 * Parse and validate the model's file changes. Everything here is untrusted
 * LLM output, so each entry is type-checked and bounded rather than trusted.
 */
function parseFileChanges(args: JSONObject): Array<CodeHostFileWrite> {
  const raw: unknown = args["changes"];

  if (!Array.isArray(raw) || raw.length === 0) {
    throw new BadDataException(
      "changes is required: a non-empty array of { filePath, content } objects.",
    );
  }

  if (raw.length > MAX_FILES_PER_COMMIT) {
    throw new BadDataException(
      `A single commit may change at most ${MAX_FILES_PER_COMMIT} files (got ${raw.length}). Make a smaller, focused change.`,
    );
  }

  const changes: Array<CodeHostFileWrite> = [];
  const seen: Set<string> = new Set<string>();

  for (const entry of raw as JSONArray) {
    const item: JSONObject = entry as JSONObject;
    const filePath: string | undefined = ToolArgs.getString(item, "filePath");
    const content: unknown = item["content"];

    if (!filePath) {
      throw new BadDataException(
        "Every entry in changes needs a non-empty filePath.",
      );
    }

    /*
     * content is read directly rather than via ToolArgs.getString: an empty
     * string is a legitimate new-file body, and getString would reject it.
     */
    if (typeof content !== "string") {
      throw new BadDataException(
        `The change for "${filePath}" needs a content string holding the file's complete new contents.`,
      );
    }

    if (Buffer.byteLength(content, "utf8") > MAX_FILE_BYTES) {
      throw new BadDataException(
        `"${filePath}" is larger than the ${MAX_FILE_BYTES / 1024}KB per-file limit for chat-authored commits.`,
      );
    }

    /*
     * The model reads files with their embedded data left out - a data: URL
     * in a stylesheet reads as "[image omitted: PNG, 2 KB]" (PromptText). A
     * file written back whole with that note in it would lose the image in
     * the pull request, so it is refused, with why.
     */
    const omittedNote: string | null = PromptText.findNote(content);

    if (omittedNote) {
      throw new BadDataException(
        `The new contents of "${filePath}" contain "${omittedNote}". You were shown that note in place of an image or other data embedded in the file, which you cannot read, and writing it would replace the data. Leave this file to a person, or change only files without embedded data.`,
      );
    }

    // A leading slash or traversal is a path the model invented, not a repo path.
    const normalized: string = filePath.replace(/^\/+/, "");

    if (normalized.includes("..") || normalized.trim() === "") {
      throw new BadDataException(
        `"${filePath}" is not a valid repository-relative path.`,
      );
    }

    if (seen.has(normalized)) {
      throw new BadDataException(
        `"${normalized}" appears twice in changes; each file may be written once per commit.`,
      );
    }

    seen.add(normalized);
    changes.push({ filePath: normalized, content: content });
  }

  return changes;
}

/*
 * The repository a change is written to must be one the person asking may
 * change in OneUptime: the gate's CodeRepository update permission, held to
 * this repository - their labels and their team's blocks - as an update of
 * it is held (findOneUpdatableById). Reading a repository is not enough to
 * write to it. The branch, the commit and the pull request are then made by
 * OneUptime itself - its GitHub App, or the repository's connection to
 * GitLab, Forgejo or Gitea - as every code change OneUptime makes is.
 */
async function assertMayChangeRepository(data: {
  ctx: ToolContext;
  repository: CodeRepository;
}): Promise<void> {
  const changeable: CodeRepository | null =
    await CodeRepositoryService.findOneUpdatableById({
      id: data.repository.id!,
      select: { _id: true },
      props: data.ctx.props,
    });

  if (!changeable) {
    throw new NotAuthorizedException(
      `You do not have permission to change the repository ${data.repository.organizationName}/${data.repository.repositoryName} in OneUptime, so chat cannot write code to it for you.`,
    );
  }
}

/*
 * Chat writes code through the host's API - the GitHub App's, or a GitLab,
 * Forgejo or Gitea repository's connection - with commits made without a
 * clone, and the pull (or merge) request. A Git server has no pull
 * requests: a change there is asked for in Code, where AI works in the
 * repository on a Runner and pushes a branch - said so, plainly.
 */
export function assertChatWritesToRepository(repository: CodeRepository): void {
  const type: CodeRepositoryType = CodeHost.readType(
    repository.repositoryHostedAt,
  );

  if (type === CodeRepositoryType.Git) {
    throw new BadDataException(
      `${repository.organizationName}/${repository.repositoryName} is on a Git server, which has no pull requests for chat to open. Ask for the change in Code instead, where AI works in the repository and pushes a branch you open a pull request from.`,
    );
  }
}

/*
 * The writer of the repository: GitHub's through the installation
 * findReadableRepositories proved is the project's, any other host's
 * through its connection, read again as root - or why there is none.
 */
async function openWriter(data: {
  ctx: ToolContext;
  repository: CodeRepository;
}): Promise<CodeHostWriter> {
  const type: CodeRepositoryType = CodeHost.readType(
    data.repository.repositoryHostedAt,
  );

  if (type === CodeRepositoryType.GitHub) {
    return CodeHostWriters.gitHub({
      installationId: data.repository.gitHubAppInstallationId!,
      organizationName: data.repository.organizationName!,
      repositoryName: data.repository.repositoryName!,
    });
  }

  const opened: CodeHostWriterResult = await CodeHostWriters.openForRepository({
    projectId: data.ctx.projectId,
    repositoryId: data.repository.id!,
  });

  if (opened.writer) {
    return opened.writer;
  }

  const facts: CodeHostFacts = CodeHost.getFacts(type);
  const name: string = `${data.repository.organizationName}/${data.repository.repositoryName}`;

  throw new BadDataException(
    opened.gap === CodeHostWriterGap.NoApi
      ? `${name} is on a Git server, which has no pull requests for chat to open. Ask for the change in Code instead.`
      : `${name}'s connection to ${facts.name} does not work now, so chat cannot write to it. Replace its access token on the repository's Settings page in Code.`,
  );
}

// A pull (or merge) request as its host writes it: GitLab's "!12", "#12".
function getPullRequestLabel(
  type: CodeRepositoryType | string | null | undefined,
  number: number,
): string {
  return `${CodeHost.readType(type) === CodeRepositoryType.GitLab ? "!" : "#"}${number}`;
}

/*
 * THE safety gate. Resolves a branch and refuses it if it is the repository's
 * real default branch or is protected — so a chat-authored commit can only
 * ever land somewhere a human still has to merge from. The host's own
 * answer decides, never the stored copy of the default branch.
 */
async function assertBranchIsWritable(data: {
  repository: CodeRepository;
  writer: CodeHostWriter;
  branchName: string;
}): Promise<{ branch: CodeHostBranch; defaultBranchName: string }> {
  const name: string = `${data.repository.organizationName}/${data.repository.repositoryName}`;

  const defaultBranchName: string = await data.writer.getDefaultBranchName();

  if (
    defaultBranchName &&
    data.branchName.toLowerCase() === defaultBranchName.toLowerCase()
  ) {
    throw new BadDataException(
      `"${data.branchName}" is the default branch of ${name}, and chat may never commit to it. Use open_code_pull_request instead so a human reviews the change before it lands.`,
    );
  }

  const branch: CodeHostBranch | null = await data.writer.getBranch(
    data.branchName,
  );

  if (!branch) {
    throw new BadDataException(
      `Branch "${data.branchName}" does not exist in ${name}. Use open_code_pull_request to create a new branch, or name an existing one.`,
    );
  }

  if (branch.isProtected) {
    throw new BadDataException(
      `Branch "${data.branchName}" is protected in ${name}, so chat may not commit to it. Use open_code_pull_request instead.`,
    );
  }

  return { branch, defaultBranchName };
}

async function evaluateCodeWritePolicy(data: {
  ctx: ToolContext;
  repository: CodeRepository;
  action: "commit_code_to_branch" | "open_code_pull_request";
  branchName: string;
  defaultBranchName?: string | undefined;
  isBranchProtected: boolean;
  changes: Array<CodeHostFileWrite>;
  includeActorApproval: boolean;
  pullRequestTitle?: string | undefined;
}): Promise<PolicyGatewayEvaluationResult> {
  const actorUserId: string | undefined = data.ctx.props.userId?.toString();

  return await PolicyGatewayService.evaluate({
    projectId: data.ctx.projectId.toString(),
    plane: PolicyExecutionPlane.CodeWrite,
    action: data.action,
    riskTier: PolicyRiskTier.StandardWrite,
    category: PolicyActionCategory.FeatureChange,
    isAutomated: !data.includeActorApproval,
    ...(actorUserId ? { actorUserId } : {}),
    approvedByUserIds:
      data.includeActorApproval && actorUserId ? [actorUserId] : [],
    target: {
      repository: `${data.repository.organizationName}/${data.repository.repositoryName}`,
      ...(data.repository.id
        ? { repositoryId: data.repository.id.toString() }
        : {}),
      branchName: data.branchName,
      ...(data.defaultBranchName
        ? { defaultBranchName: data.defaultBranchName }
        : {}),
      isBranchProtected: data.isBranchProtected,
      filePaths: data.changes.map((change: CodeHostFileWrite): string => {
        return change.filePath;
      }),
    },
    ...(data.pullRequestTitle
      ? { metadata: { pullRequestTitle: data.pullRequestTitle } }
      : {}),
    ...(data.ctx.conversationId
      ? { correlationId: data.ctx.conversationId.toString() }
      : {}),
  });
}

// A branch name that is obviously machine-authored, and legal in git.
function buildAiBranchName(title: string): string {
  const slug: string =
    title
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 40) || "change";

  /*
   * A short random suffix rather than a timestamp: Date.now() would collide
   * for two changes proposed in the same millisecond, and the suffix only has
   * to disambiguate, not order.
   */
  const suffix: string = ObjectID.generate().toString().slice(-8);

  return `${AI_BRANCH_PREFIX}/${slug}-${suffix}`;
}

function describeChanges(changes: Array<CodeHostFileWrite>): string {
  return changes
    .map((change: CodeHostFileWrite) => {
      return `- ${change.filePath}`;
    })
    .join("\n");
}

/*
 * WHAT A CODE CHANGE WOULD WRITE OVER THAT ASK AI NEVER SAW (issue #6313).
 *
 * Each file is written whole, from what read_code_file showed the model,
 * and the commit is made on the branch as the branch is when it runs: a
 * change pushed to a file after the read, or the branch's own version of a
 * file read on another branch, is undone by it. So before the card is
 * shown, the prepare reads each file the change writes on the branch the
 * commit lands on - a pull request's base, the default branch - and holds
 * it to what the conversation showed the model (ToolContext.recordsSeen,
 * CodeFilesSeen), never to anything the model says:
 *   - the card names the files the change would write over unseen, before
 *     anyone approves it, and nothing more when there are none;
 *   - in Auto-run, where nobody approves, such a change is not made: the
 *     model is told to read the files again (notRunWithoutApproval);
 *   - what the card was shown on goes into the arguments that run, over
 *     whatever the model sent there: approved after a file changed again,
 *     the change is not made (holdToWhatTheCardShowed).
 *
 * And held to what it writes (issue #6364): the model was shown what looks
 * like a secret or personal data as a placeholder ("[redacted-ip]"), so a
 * file it writes with more of a placeholder than the branch's file has
 * writes the placeholder where the value was. Only such a file's text is
 * read, beside the versions; the card says so, and in Auto-run the change
 * is not made - reading again never shows the model the value.
 *
 * Reads only, and never throws for the model's mistakes or the host's:
 * running the change says why it cannot be made. A caller that keeps no
 * record of what the model saw gets the card as it always was.
 */
async function prepareCodeChange(data: {
  change: CodeChangeKind;
  args: JSONObject;
  ctx: ToolContext;
}): Promise<PreparedMutation> {
  const prepared: JSONObject = { ...data.args };

  // OneUptime's alone: whatever the model sent there is dropped.
  delete prepared[CODE_CHANGE_PROPOSED_ON_KEY];

  if (!data.ctx.recordsSeen) {
    return { arguments: prepared };
  }

  try {
    const changes: Array<CodeHostFileWrite> = parseFileChanges(data.args);
    const repository: CodeRepository = await resolveTargetRepository(
      data.ctx,
      data.args,
    );

    assertChatWritesToRepository(repository);
    await assertMayChangeRepository({ ctx: data.ctx, repository });

    const writer: CodeHostWriter = await openWriter({
      ctx: data.ctx,
      repository,
    });

    /*
     * The branch the commit lands on: the one named - once it is one chat
     * may write to - or the default branch a pull request starts from.
     */
    let branchName: string | undefined = undefined;

    if (data.change === CodeChangeKind.Commit) {
      branchName = ToolArgs.getString(data.args, "branchName");

      if (branchName) {
        await assertBranchIsWritable({ repository, writer, branchName });
      }
    } else {
      branchName = (await writer.getDefaultBranchName()) || undefined;
    }

    if (!branchName || !repository.id) {
      return { arguments: prepared };
    }

    const readOnBranchName: string = branchName;

    // The versions of every file, and the text of each written with a placeholder in it, read at once.
    const [files, texts]: [Array<CodeFileNow>, Map<string, CodeFileTextNow>] =
      await Promise.all([
        readCodeFilesNow({
          writer,
          branchName,
          filePaths: changes.map((change: CodeHostFileWrite): string => {
            return change.filePath;
          }),
        }),
        readCodeFileTextsNow({
          filePaths: getCodeChangesHoldingPlaceholders(changes),
          read: async (filePath: string): Promise<string | null> => {
            const file: CodeHostFileContent | null = await readRepositoryFile({
              ctx: data.ctx,
              repository,
              branchName: readOnBranchName,
              filePath,
            });

            return file ? file.content : null;
          },
        }),
      ]);

    const unseen: UnseenCodeChange | null = findUnseenCodeChange({
      change: data.change,
      recordsSeen: data.ctx.recordsSeen,
      repositoryId: repository.id.toString(),
      branchName,
      files,
      valuesHidden: findCodeFilesValuesHidden({ changes, texts }),
    });

    prepared[CODE_CHANGE_PROPOSED_ON_KEY] = getCodeChangeProposedOn({
      branchName,
      files,
      unseen: unseen ? unseen.findings : [],
    }) as unknown as JSONObject;

    const policyCheck: PolicyGatewayEvaluationResult =
      await evaluateCodeWritePolicy({
        ctx: data.ctx,
        repository,
        action:
          data.change === CodeChangeKind.Commit
            ? "commit_code_to_branch"
            : "open_code_pull_request",
        branchName:
          data.change === CodeChangeKind.PullRequest
            ? `${AI_BRANCH_PREFIX}/proposed`
            : branchName,
        ...(data.change === CodeChangeKind.PullRequest
          ? { defaultBranchName: branchName }
          : {}),
        isBranchProtected: false,
        changes,
        includeActorApproval: false,
      });

    const policyBlocked: boolean = !policyCheck.decision.allowed;
    const notRunWithoutApproval: PreparedMutation["notRunWithoutApproval"] =
      unseen?.notRunWithoutApproval ||
      (policyBlocked
        ? {
            toldModel: policyCheck.decision.summary,
            summary: policyCheck.decision.summary,
          }
        : undefined);

    return {
      arguments: prepared,
      ...(unseen ? { description: unseen.lines } : {}),
      ...(notRunWithoutApproval ? { notRunWithoutApproval } : {}),
    };
  } catch (error) {
    logger.debug(
      `Ask AI could not check a code change before showing it; running it says why: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );

    return { arguments: prepared };
  }
}

// What an approved change was held to: its card's files, and each as the approval read it again.
interface HeldChange {
  proposedOn: CodeChangeProposedOn;
  /*
   * Each file as the approval read it again (issue #6331): the version the
   * commit itself is then held to, so a push between that read and the
   * commit is refused by the host, never written over.
   */
  expected: Array<CodeHostFileExpected>;
}

/*
 * An approved change is made only on the files its card was shown on: one
 * that changed on the branch since - or can no longer be read there - is
 * no longer what the card said, so nothing is written. What the card was
 * shown on is OneUptime's (the prepare); a file it could not read is held
 * to nothing, as the card said.
 */
async function holdToWhatTheCardShowed(data: {
  change: CodeChangeKind;
  args: JSONObject;
  writer: CodeHostWriter;
  branchName: string;
  changes: Array<CodeHostFileWrite>;
}): Promise<HeldChange | null> {
  const proposedOn: CodeChangeProposedOn | null = readCodeChangeProposedOn(
    data.args[CODE_CHANGE_PROPOSED_ON_KEY],
  );

  if (!proposedOn) {
    return null;
  }

  const held: CodeChangeProposedOn = {
    ...proposedOn,
    files: proposedOn.files.filter((file: CodeFileProposedOn): boolean => {
      return data.changes.some((change: CodeHostFileWrite): boolean => {
        return change.filePath === file.filePath;
      });
    }),
  };

  if (held.files.length === 0) {
    return { proposedOn, expected: [] };
  }

  const now: CodeFilesReadNow = await readCodeFileVersionsNow({
    writer: data.writer,
    branchName: data.branchName,
    filePaths: held.files.map((file: CodeFileProposedOn): string => {
      return file.filePath;
    }),
  });

  const changed: Array<string> = findCodeFilesChangedSinceProposed({
    proposedOn: held,
    now: now.files,
  });

  if (changed.length > 0) {
    throw new BadDataException(
      describeChangedSinceProposed({
        change: data.change,
        branchName: data.branchName,
        filePaths: changed,
      }),
    );
  }

  return { proposedOn, expected: now.versions };
}

/*
 * The text of a file in the version a commit is held to (issue #6388), or
 * null when it cannot be read or is not that version: read again on the
 * branch, and taken only when its git blob is the one the approval read -
 * a version pushed in between is never the one values are written back
 * from. A file the commit is not held to (the prepare could not read it,
 * or there was no card) is read as the branch has it now.
 */
async function readFileTextHeldTo(data: {
  ctx: ToolContext;
  repository: CodeRepository;
  branchName: string;
  filePath: string;
  // The version the commit is held to, when it is held to one.
  version: CodeHostFileExpected | undefined;
}): Promise<string | null> {
  try {
    const file: CodeHostFileContent | null = await readRepositoryFile({
      ctx: data.ctx,
      repository: data.repository,
      branchName: data.branchName,
      filePath: data.filePath,
    });

    if (!file) {
      return null;
    }

    if (!data.version) {
      return file.content;
    }

    const blobSha: string = (data.version.blobSha || "").trim().toLowerCase();
    const read: string = getGitBlobSha(
      file.content,
      blobSha.length === 64 ? "sha256" : "sha1",
    );

    return read === blobSha ? file.content : null;
  } catch (error) {
    logger.debug(
      `Ask AI could not read ${data.filePath} again to write its hidden values back: ${
        error instanceof Error ? error.message : String(error)
      }`,
    );

    return null;
  }
}

/*
 * THE VALUES HIDDEN FROM ASK AI, WRITTEN BACK (issue #6388).
 *
 * The model was shown what looks like a secret or personal data as a
 * placeholder, so its version of a file holds one on every such line it
 * kept as it read it. Before the commit, each file holding a placeholder
 * is read in the version the commit is held to (readFileTextHeldTo), and
 * each line it kept exactly as shown is written as the file has it there
 * (CodeFileValuesRestored) - in memory, for this commit of that same file
 * only: the change's arguments, the action's record, the tool's result and
 * the logs never see the values.
 *
 * A file whose placeholders are not all written back - a line the model
 * changed, two lines that read the same - is committed as the card said,
 * when the card said so (CodeFileUnseen.ValuesHidden) and the person
 * approved it anyway. When the card said nothing - every placeholder was
 * written back on the version the card was shown on - and that is no
 * longer so, or the file cannot be read again in that version, nothing is
 * committed: a placeholder never lands where a value is without the card
 * saying so first.
 */
async function writeHiddenValuesBack(data: {
  change: CodeChangeKind;
  ctx: ToolContext;
  repository: CodeRepository;
  // The branch the files were read on: the one committed to, or a pull request's base.
  readOnBranchName: string;
  changes: Array<CodeHostFileWrite>;
  held: HeldChange | null;
}): Promise<Array<CodeHostFileWrite>> {
  const holding: Array<string> = getCodeChangesHoldingPlaceholders(
    data.changes,
  );

  if (holding.length === 0) {
    return data.changes;
  }

  const saidHidden: (filePath: string) => boolean = (
    filePath: string,
  ): boolean => {
    return (data.held?.proposedOn.unseen || []).some(
      (finding: CodeFileUnseenFinding): boolean => {
        return (
          finding.filePath === filePath &&
          finding.unseen === CodeFileUnseen.ValuesHidden
        );
      },
    );
  };

  const written: Map<string, string> = new Map<string, string>();
  const notWrittenBack: Array<string> = [];

  for (const change of data.changes) {
    if (!holding.includes(change.filePath)) {
      continue;
    }

    const version: CodeHostFileExpected | undefined = data.held?.expected.find(
      (expected: CodeHostFileExpected): boolean => {
        return expected.filePath === change.filePath;
      },
    );

    // A file the branch does not have yet: no value of its own to write back.
    const fileContent: string | null =
      version && version.blobSha === null
        ? null
        : await readFileTextHeldTo({
            ctx: data.ctx,
            repository: data.repository,
            branchName: data.readOnBranchName,
            filePath: change.filePath,
            version,
          });

    if (fileContent === null) {
      if (!saidHidden(change.filePath)) {
        notWrittenBack.push(change.filePath);
      }

      continue;
    }

    const restored: CodeFileValuesRestored = restoreCodeFileValuesHidden({
      content: change.content,
      fileContent,
    });

    if (
      restored.placeholdersWritten.length > 0 &&
      !saidHidden(change.filePath)
    ) {
      notWrittenBack.push(change.filePath);
      continue;
    }

    written.set(change.filePath, restored.content);
  }

  if (notWrittenBack.length > 0) {
    throw new BadDataException(
      describeValuesNotWrittenBack({
        change: data.change,
        branchName: data.readOnBranchName,
        filePaths: notWrittenBack,
      }),
    );
  }

  return data.changes.map((change: CodeHostFileWrite): CodeHostFileWrite => {
    const content: string | undefined = written.get(change.filePath);

    return content === undefined ? change : { ...change, content };
  });
}

/*
 * The commit of an approved change, held to the files as the approval read
 * them again (issue #6331): a push that landed between that read and the
 * commit - a teammate's, CI's, a merge queue's - makes the host refuse it,
 * and nothing is written. Said as the approval's own refusal says it:
 * read the files again, and propose the change again. A change held to
 * nothing - a caller that keeps no record, a card that could not check its
 * files - is written as the branch has it, as it always was.
 */
async function commitHeldToTheRead(data: {
  change: CodeChangeKind;
  writer: CodeHostWriter;
  // The branch the commit is made on: the one named, or a pull request's new one.
  branchName: string;
  // The branch the files were read on: the same, or the pull request's base.
  readOnBranchName: string;
  changes: Array<CodeHostFileWrite>;
  commitMessage: string;
  held: HeldChange | null;
}): Promise<CodeHostCommitMade> {
  try {
    return await data.writer.commitFiles({
      branchName: data.branchName,
      files: data.changes,
      commitMessage: data.commitMessage,
      ...(data.held && data.held.expected.length > 0
        ? { expected: data.held.expected }
        : {}),
    });
  } catch (error) {
    if (error instanceof CodeHostFilesMovedError) {
      throw new BadDataException(
        describeChangedSinceProposed({
          change: data.change,
          branchName: data.readOnBranchName,
          filePaths:
            error.filePaths.length > 0
              ? error.filePaths
              : data.changes.map((change: CodeHostFileWrite): string => {
                  return change.filePath;
                }),
        }),
      );
    }

    throw error;
  }
}

export const CommitCodeToBranchTool: ObservabilityTool = {
  name: "commit_code_to_branch",
  description:
    "Commit file changes to an EXISTING branch of a connected repository on GitHub, GitLab, Forgejo or Gitea. Never commits to the default or a protected branch — those are refused. Use this only when the user names a branch to commit onto; otherwise prefer open_code_pull_request. Read each file on that branch first, with read_code_file and branchName: content replaces the whole file.",
  isMutation: true,
  inputSchema: {
    type: "object",
    properties: {
      branchName: {
        type: "string",
        description:
          "The existing branch to commit onto. Must not be the default branch or a protected branch.",
      },
      commitMessage: {
        type: "string",
        description: "A concise, conventional commit message.",
      },
      changes: FileChangesSchema,
      repositoryId: {
        type: "string",
        description:
          "Which repository, from list_code_repositories. Optional when the project has exactly one connected repository.",
      },
    },
    required: ["branchName", "commitMessage", "changes"],
  },
  get requiredPermissions(): Array<Permission> {
    return resolveUpdatePermissions();
  },
  buildActionTitle: (args: JSONObject): AIActionSentence => {
    const count: number = Array.isArray(args["changes"])
      ? args["changes"].length
      : 0;

    return aiActionPluralSentence(AI_ACTION_PLURAL_TITLES.commitFiles, count, {
      branch:
        ToolArgs.getString(args, "branchName") ||
        aiActionTerm(AI_ACTION_TERMS.aBranch),
    });
  },
  // What the commit would write over that Ask AI never saw on the branch (issue #6313).
  prepareMutation: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<PreparedMutation> => {
    return await prepareCodeChange({
      change: CodeChangeKind.Commit,
      args,
      ctx,
    });
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const branchName: string | undefined = ToolArgs.getString(
      args,
      "branchName",
    );
    const commitMessage: string | undefined = ToolArgs.getString(
      args,
      "commitMessage",
    );

    if (!branchName) {
      throw new BadDataException("branchName is required.");
    }

    if (!commitMessage) {
      throw new BadDataException("commitMessage is required.");
    }

    const changes: Array<CodeHostFileWrite> = parseFileChanges(args);
    const repository: CodeRepository = await resolveTargetRepository(ctx, args);

    assertChatWritesToRepository(repository);
    await assertMayChangeRepository({ ctx, repository });

    const writer: CodeHostWriter = await openWriter({ ctx, repository });

    const writableBranch: {
      branch: CodeHostBranch;
      defaultBranchName: string;
    } = await assertBranchIsWritable({ repository, writer, branchName });

    const commitPolicy: PolicyGatewayEvaluationResult =
      await evaluateCodeWritePolicy({
        ctx,
        repository,
        action: "commit_code_to_branch",
        branchName,
        defaultBranchName: writableBranch.defaultBranchName,
        isBranchProtected: Boolean(writableBranch.branch.isProtected),
        changes,
        includeActorApproval: true,
      });

    if (!commitPolicy.decision.allowed) {
      throw new NotAuthorizedException(commitPolicy.decision.summary);
    }

    // Only on the files the card was shown on (issue #6313), as the approval read them (issue #6331).
    const held: HeldChange | null = await holdToWhatTheCardShowed({
      change: CodeChangeKind.Commit,
      args,
      writer,
      branchName,
      changes,
    });

    // Each value hidden from Ask AI written back, for this commit only (issue #6388).
    const files: Array<CodeHostFileWrite> = await writeHiddenValuesBack({
      change: CodeChangeKind.Commit,
      ctx,
      repository,
      readOnBranchName: branchName,
      changes,
      held,
    });

    const commit: CodeHostCommitMade = await commitHeldToTheRead({
      change: CodeChangeKind.Commit,
      writer,
      branchName,
      readOnBranchName: branchName,
      changes: files,
      commitMessage,
      held,
    });

    return {
      dataForLlm: [
        `Committed ${changes.length} file(s) to branch ${branchName} of ${repository.organizationName}/${repository.repositoryName}.`,
        `commitSha: ${commit.commitSha}`,
        `commitUrl: ${commit.htmlUrl}`,
        `files:\n${describeChanges(changes)}`,
        `This commit is NOT merged and NOT on the default branch. Tell the user it is on ${branchName} and still needs review.`,
      ].join("\n"),
      rowCount: changes.length,
      // In the reader's language (issue #8311).
      ...citationSentence(AI_TOOL_CITATIONS.commit, {
        sha: commit.commitSha.slice(0, 7),
        branch: branchName,
        files: countedValue(AI_TOOL_CITATION_PLURALS.files, changes.length),
      }),
      redactionCount: 0,
      isTruncated: false,
      /*
       * Ask AI now knows each file on the branch as it was written (issue
       * #6313): with its values written back, as the branch has it, kept
       * by a keyed fingerprint only.
       */
      ...(repository.id
        ? {
            recordSeen: getCodeFilesSeenFromWrite({
              repositoryId: repository.id.toString(),
              branchName,
              files,
              commitSha: commit.commitSha,
            }),
          }
        : {}),
    };
  },
};

export const OpenCodePullRequestTool: ObservabilityTool = {
  name: "open_code_pull_request",
  description:
    "Propose a code change: creates a new branch off the default branch, commits the changes, and opens a pull request (a merge request on GitLab), ready for review, for a human to review and merge. Works in repositories on GitHub, GitLab, Forgejo and Gitea. This is the safe, preferred way to change code from chat — it never writes to the default branch and never merges. Read each file on the default branch with read_code_file first: content replaces the whole file.",
  isMutation: true,
  inputSchema: {
    type: "object",
    properties: {
      title: {
        type: "string",
        description: "The pull request title — a short summary of the fix.",
      },
      description: {
        type: "string",
        description:
          "The pull request body. Explain what broke, the evidence (cite the exception/logs you used), and why this change fixes it.",
      },
      changes: FileChangesSchema,
      commitMessage: {
        type: "string",
        description: "Commit message. Defaults to the title when omitted.",
      },
      repositoryId: {
        type: "string",
        description:
          "Which repository, from list_code_repositories or find_code_for_exception. Optional when the project has exactly one connected repository.",
      },
    },
    required: ["title", "description", "changes"],
  },
  get requiredPermissions(): Array<Permission> {
    return resolveUpdatePermissions();
  },
  buildActionTitle: (args: JSONObject): AIActionSentence => {
    return aiActionSentence(AI_ACTION_TITLES.openPullRequest, {
      title:
        ToolArgs.getString(args, "title") ||
        aiActionTerm(AI_ACTION_TERMS.untitled),
    });
  },
  /*
   * What the pull request would write over that Ask AI never saw on the
   * default branch it starts from (issue #6313). A person reviews its diff
   * before it merges, but a diff that takes a teammate's change out again
   * reads like part of the fix, so it is treated as a commit is: the card
   * names the files, Auto-run does not open it, and approved anyway, the
   * pull request says so for its reviewer.
   */
  prepareMutation: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<PreparedMutation> => {
    return await prepareCodeChange({
      change: CodeChangeKind.PullRequest,
      args,
      ctx,
    });
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const title: string | undefined = ToolArgs.getString(args, "title");
    const description: string | undefined = ToolArgs.getString(
      args,
      "description",
    );

    if (!title) {
      throw new BadDataException("title is required.");
    }

    if (!description) {
      throw new BadDataException(
        "description is required — explain the change and cite the evidence for it.",
      );
    }

    const changes: Array<CodeHostFileWrite> = parseFileChanges(args);
    const repository: CodeRepository = await resolveTargetRepository(ctx, args);

    assertChatWritesToRepository(repository);
    await assertMayChangeRepository({ ctx, repository });

    /*
     * What the pull request's record carries: the chat's subject (#9186),
     * whose words its title and description are written from, the incidents
     * and alerts the chat opened one by one, and those of its lists the
     * pull request quotes (#9242). Read before anything is written to the
     * host, so a chat that cannot be read stops the pull request rather than
     * leave it open and unrecorded.
     */
    const carried: CarriedRecordIds = await ChatCarriedRecords.ofPullRequest({
      conversationId: ctx.conversationId,
      pageContext: ctx.pageContext,
      title,
      description,
    });

    /*
     * The same per-repository open-PR cap the autonomous fix agent obeys. Chat
     * PRs are recorded as AIAgentTaskPullRequest rows below, so they count
     * against it too — otherwise chat would be an uncapped way to flood a
     * review queue the cap exists to protect.
     */
    const capDecision: OpenPullRequestCapDecision =
      await OpenPullRequestCap.checkForRepository({
        codeRepositoryId: repository.id!,
        configuredLimit: repository.maxOpenFixPullRequests,
      });

    if (!capDecision.allowed) {
      throw new BadDataException(
        OpenPullRequestCap.describeRejection({
          decision: capDecision,
          repositoryName: `${repository.organizationName}/${repository.repositoryName}`,
        }),
      );
    }

    const organizationName: string = repository.organizationName!;
    const repositoryName: string = repository.repositoryName!;
    const writer: CodeHostWriter = await openWriter({ ctx, repository });

    const baseBranchName: string = await writer.getDefaultBranchName();

    if (!baseBranchName) {
      throw new BadDataException(
        `Could not determine the default branch of ${organizationName}/${repositoryName}.`,
      );
    }

    const headBranchName: string = buildAiBranchName(title);

    const prPolicy: PolicyGatewayEvaluationResult =
      await evaluateCodeWritePolicy({
        ctx,
        repository,
        action: "open_code_pull_request",
        branchName: headBranchName,
        defaultBranchName: baseBranchName,
        isBranchProtected: false,
        changes,
        includeActorApproval: true,
        pullRequestTitle: title,
      });

    if (!prPolicy.decision.allowed) {
      throw new NotAuthorizedException(prPolicy.decision.summary);
    }

    // Only on the files the card was shown on (issue #6313), as the approval read them (issue #6331).
    const held: HeldChange | null = await holdToWhatTheCardShowed({
      change: CodeChangeKind.PullRequest,
      args,
      writer,
      branchName: baseBranchName,
      changes,
    });
    const proposedOn: CodeChangeProposedOn | null = held
      ? held.proposedOn
      : null;

    // Each value hidden from Ask AI written back, for this commit only (issue #6388).
    const files: Array<CodeHostFileWrite> = await writeHiddenValuesBack({
      change: CodeChangeKind.PullRequest,
      ctx,
      repository,
      readOnBranchName: baseBranchName,
      changes,
      held,
    });

    const created: boolean = await writer.createBranch({
      branchName: headBranchName,
      fromBranchName: baseBranchName,
    });

    if (!created) {
      throw new BadDataException(
        `Branch ${headBranchName} already exists in ${organizationName}/${repositoryName}. Try again — a fresh branch name will be generated.`,
      );
    }

    /*
     * The new branch starts as the base is now: a push to the base after
     * the approval read it, to a file this writes, is on it too - and the
     * commit, held to that read, is refused rather than undo it in the diff.
     */
    const commit: CodeHostCommitMade = await commitHeldToTheRead({
      change: CodeChangeKind.PullRequest,
      writer,
      branchName: headBranchName,
      readOnBranchName: baseBranchName,
      changes: files,
      commitMessage: ToolArgs.getString(args, "commitMessage") || title,
      held,
    });

    /*
     * Approved although its card said it writes over what Ask AI never
     * read: whoever reviews it may never have seen the card, so the pull
     * request says it too.
     */
    const reviewerNote: string | null = proposedOn
      ? describeCodeFilesUnseenForReviewer({
          baseBranchName: baseBranchName,
          findings: proposedOn.unseen,
        })
      : null;

    const pullRequest: CodeHostOpenedPullRequest = await writer.openPullRequest(
      {
        baseBranchName: baseBranchName,
        headBranchName: headBranchName,
        title: title,
        body: `${description}\n\n---\n_Proposed by OneUptime AI from a chat conversation. Review carefully before merging: this change was written by an agent that reads production telemetry._${
          reviewerNote ? `\n\n${reviewerNote}` : ""
        }`,
      },
    );
    const label: string = getPullRequestLabel(
      writer.provider,
      pullRequest.number,
    );

    /*
     * Record the PR so the open-PR cap can see it and the
     * AIAgent:SyncPullRequestStates worker keeps its state current. An
     * unrecorded PR is an UNCAPPED PR, so this is load-bearing, not bookkeeping.
     *
     * aiRunId / aiAgentId stay unset — this PR came from a chat turn, not an
     * agent run. Both columns are nullable for exactly this case (aiAgentId was
     * made nullable by AllowNullAiAgentOnPullRequest1784135099754; it was
     * NOT NULL before, which made this create() throw *after* the PR was
     * already open on GitHub). The sync worker guards on aiRunId before
     * emitting run events, so a null agent is safe there.
     *
     * isRoot because AIAgentTaskPullRequest has no create ACL for a normal
     * user: it is OneUptime's own record of the pull request it opened. The
     * authorization already happened at the tool's permission gate and at
     * assertMayChangeRepository, both under ctx.props.
     */
    const record: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
    record.projectId = ctx.projectId;
    record.codeRepositoryId = repository.id!;

    /*
     * The row keeps a copy of the title and description, cut to fit their
     * columns as CodeFixPullRequestRecord cuts a worker's: the title is
     * ShortText (100 characters), the description LongText (500), and
     * DatabaseService refuses anything longer. The model writes both, and a
     * description that explains the change and cites its evidence often runs
     * past 500. Copied whole, it got the row refused after the pull request
     * was already open. The pull request itself keeps both whole.
     */
    record.title = truncateShortText(title);
    record.description = truncateLongText(description);
    record.pullRequestId = pullRequest.id;
    record.pullRequestNumber = pullRequest.number;
    record.pullRequestState = pullRequest.state;
    record.headRefName = headBranchName;
    record.baseRefName = baseBranchName;
    record.repoOrganizationName = organizationName;
    record.repoName = repositoryName;
    record.pullRequestUrl = URL.fromString(pullRequest.htmlUrl);

    if (ctx.props.userId) {
      record.createdByUserId = ctx.props.userId;
    }

    /*
     * A chat about a private incident or alert, or one that opened or
     * quotes one: its pull request is read only by those who may read the
     * record (AIRunOutputReadFilter, #9186, #9242).
     */
    CarriedRecords.writeTo(record, carried);

    await AIAgentTaskPullRequestService.create({
      data: record,
      props: { isRoot: true },
    });

    /*
     * Best-effort CODEOWNERS reviewer request after the PR is opened and
     * recorded. Never throws so the PR URL and record are never lost.
     */
    const requestedReviewersDisplay: Array<string> = [];

    if (writer.requestPullRequestReviewers && files.length > 0) {
      try {
        const resolvedOwners: ResolvedCodeOwners =
          await CodeOwnersResolver.resolveForPaths({
            projectId: ctx.projectId,
            repository,
            branchName: baseBranchName,
            filePaths: files.map((file: CodeHostFileWrite): string => {
              return file.filePath;
            }),
            excludeHandles: writer.accountLogin ? [writer.accountLogin] : [],
            readFile: async (filePath: string): Promise<string | null> => {
              const content: CodeHostFileContent | null =
                await readRepositoryFile({
                  ctx,
                  repository,
                  branchName: baseBranchName,
                  filePath,
                });

              return content ? content.content : null;
            },
          });

        if (
          resolvedOwners.reviewers.length > 0 ||
          resolvedOwners.teamReviewers.length > 0
        ) {
          const reviewerResult: CodeHostReviewerRequestResult =
            await writer.requestPullRequestReviewers({
              pullRequestNumber: pullRequest.number,
              reviewers: resolvedOwners.reviewers,
              teamReviewers: resolvedOwners.teamReviewers,
            });

          for (const reviewer of reviewerResult.requestedReviewers) {
            requestedReviewersDisplay.push(`@${reviewer}`);
          }

          for (const team of reviewerResult.requestedTeamReviewers) {
            requestedReviewersDisplay.push(`@${organizationName}/${team}`);
          }
        }
      } catch (error) {
        logger.debug(
          `CodeWriteTools: best-effort CODEOWNERS reviewer request failed for ${label}: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    const pullRequestUrl: string = record.pullRequestUrl.toString();

    return {
      dataForLlm: [
        `Opened ${writer.pullRequestTerm} ${label} on ${organizationName}/${repositoryName}, ready for review.`,
        `url: ${pullRequestUrl}`,
        `branch: ${headBranchName} → ${baseBranchName}`,
        `files:\n${describeChanges(changes)}`,
        ...(requestedReviewersDisplay.length > 0
          ? [`requestedReviewers: ${requestedReviewersDisplay.join(", ")}`]
          : []),
        `It is NOT merged. Give the user the link and say it needs their review.`,
      ].join("\n"),
      rowCount: changes.length,
      ...citationSentence(
        writer.provider === CodeRepositoryType.GitLab
          ? AI_TOOL_CITATIONS.mergeRequest
          : AI_TOOL_CITATIONS.pullRequest,
        { number: label, title },
      ),
      redactionCount: 0,
      isTruncated: false,
      // Ask AI now knows each file on the new branch as it was written (issue #6313, #6388).
      ...(repository.id
        ? {
            recordSeen: getCodeFilesSeenFromWrite({
              repositoryId: repository.id.toString(),
              branchName: headBranchName,
              files,
              commitSha: commit.commitSha,
            }),
          }
        : {}),
    };
  },
};

export { MAX_FILES_PER_COMMIT, AI_BRANCH_PREFIX };
