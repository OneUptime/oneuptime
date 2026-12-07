import logger from "../../Logger";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import {
  FixPullRequestCiCheckRunCounts,
  FixPullRequestCiStatusHelper,
} from "../../../../Types/AI/FixPullRequestCiStatus";
import {
  CODE_HOST_API_PATHS,
  CodeHostUrl,
} from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import CodeHostApiClient, { CodeHostApiAnswer } from "./CodeHostApiClient";
import {
  CodeHostHttpError,
  CodeHostHttpErrorKind,
  CodeHostTransport,
} from "./CodeHostHttp";
import {
  CODE_HOST_MAX_COMMITS,
  CODE_HOST_MAX_FILES,
  CodeHostAccount,
  CodeHostBranch,
  CodeHostBranchNames,
  CodeHostChangedFile,
  CodeHostChangedFiles,
  CodeHostCiSummary,
  CodeHostComment,
  CodeHostCommitFile,
  CodeHostCommitMade,
  CodeHostCommitRange,
  CodeHostCommitSummary,
  CodeHostDiffRefs,
  CodeHostFileContent,
  CodeHostFileExpected,
  CodeHostFileVersion,
  CodeHostFileWrite,
  CodeHostLineComment,
  CodeHostOpenedPullRequest,
  CodeHostPullRequestDetails,
  CodeHostPullRequestState,
  CodeHostPullRequestSummary,
  CodeHostRepository,
  CodeHostRepositoryPage,
  CodeHostReviewerRequestResult,
} from "./CodeHostTypes";
import CodeHostText from "./CodeHostText";
import CodeHostFilesMovedError from "./CodeHostFilesMovedError";
import CiFailureLogSanitizer, {
  CiFailureSection,
  DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
  DEFAULT_CI_LOG_TAIL_MAX_CHARS,
  DEFAULT_CI_LOG_TAIL_MAX_LINES,
} from "../../AI/CodeFix/CiFailureLogSanitizer";

/*
 * What GitLab says when it refuses a commit held to the files as they
 * were read (issue #6331): an update whose file changed since its last
 * commit, a create of a file made meanwhile, an update of one deleted.
 */
const FILE_MOVED_REFUSALS: ReadonlyArray<string> = [
  "has changed since you started editing it",
  "already exists",
  "doesn't exist",
  "does not exist",
];

/*
 * A GITLAB SERVER - GitLab.com or a self-managed one - THROUGH ITS API (v4).
 *
 * Who the token is, the projects it can push to (Developer or more), a
 * project's branches and files, a merge request's state and the pipeline
 * on its head - and, for a production review, a merge request, its diff,
 * the project's visibility, its members' roles, its recently changed merge
 * requests and the note the review keeps on one. A run's merge request is
 * opened by the Runner, which holds the token for the run
 * (Runner/Utils/PullRequestOpener); chat's code writes make a branch, a
 * commit and a merge request here (CodeHostWriter), and a deploy's list of
 * commits is read here too (CodeHostCommits).
 *
 * A project is read by its id, which stays the same when it is renamed or
 * moved to another group; its path ("group/subgroup/project") is the
 * fallback. The token goes in the PRIVATE-TOKEN header, never in an
 * address. What it needs: the api and write_repository scopes - a personal,
 * group or project access token, with at least the Developer role.
 */

export const GITLAB_TOKEN_SCOPE_HINT: string =
  "The token needs the api and write_repository scopes, and at least the Developer role in the project.";

// A project access token GitLab made (createProjectAccessToken).
export interface GitLabProjectAccessToken {
  // GitLab's id for it, which revokes it.
  id: string;
  // The token itself: GitLab shows it once, on the answer that made it.
  token: string;
  // The date it ends at the start of, as GitLab says it (YYYY-MM-DD).
  expiresAt: string;
}

// GitLab's largest page.
export const GITLAB_PAGE_SIZE: number = 100;

// The least role a token's account needs to push a branch: Developer.
const DEVELOPER_ACCESS_LEVEL: number = 30;

// At most this many pages of a tree: 10,000 paths.
const MAX_TREE_PAGES: number = 100;

// A pipeline in one of these has not finished.
const PENDING_PIPELINE_STATUSES: Array<string> = [
  "created",
  "waiting_for_resource",
  "preparing",
  "pending",
  "running",
  "scheduled",
  "manual",
];

// A pipeline that ended in one of these did not pass.
const FAILED_PIPELINE_STATUSES: Array<string> = ["failed", "canceled"];

// A commit's full SHA: SHA-1's 40 hex characters, or SHA-256's 64.
const COMMIT_SHA: RegExp = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i;

// What a positioned diff discussion's first note is when GitLab placed it on its line.
const DIFF_NOTE_TYPE: string = "DiffNote";

/*
 * A diff discussion GitLab started: its id, and whether its note sits on
 * the line it was asked for - an older GitLab that cannot place a position
 * starts the thread on the merge request itself.
 */
export interface GitLabDiscussion {
  discussionId: string;
  isOnItsLine: boolean;
}

// One failed job in a GitLab merge request's head pipeline (allow_failure excluded).
export interface GitLabFailingJob {
  jobId: number;
  name: string;
  stage: string;
  status: string;
  failureReason?: string | undefined;
  webUrl?: string | undefined;
  logTail?: string | undefined;
}

// Bounded, redacted failing-pipeline report for a GitLab merge request.
export interface GitLabFailingPipelineReport {
  pipelineId: number | null;
  headSha?: string | undefined;
  failingJobNames: Array<string>;
  failingJobs: Array<GitLabFailingJob>;
  summaryText: string;
}

const MAX_GITLAB_FAILING_JOBS: number = 3;

export default class GitLabApi {
  private client: CodeHostApiClient;
  private hostUrl: string;

  public constructor(data: {
    hostUrl: string;
    token: string;
    transport: CodeHostTransport;
    backOff?: ((retry: number) => Promise<void>) | undefined;
  }) {
    this.hostUrl = data.hostUrl;
    this.client = new CodeHostApiClient({
      providerName: "GitLab",
      apiBaseUrl: `${data.hostUrl}${CODE_HOST_API_PATHS[CodeRepositoryType.GitLab]}`,
      headers: { "PRIVATE-TOKEN": data.token },
      secrets: [data.token],
      transport: data.transport,
      scopeHint: GITLAB_TOKEN_SCOPE_HINT,
      backOff: data.backOff,
    });
  }

  public getClient(): CodeHostApiClient {
    return this.client;
  }

  // Who the token acts as - and that GitLab takes it at all.
  public async getAccount(): Promise<CodeHostAccount & { id: string }> {
    const answer: CodeHostApiAnswer = await this.client.getJson("/user");
    const user: JSONObject = GitLabApi.asObject(answer.json, "/user");
    const login: string = CodeHostText.readString(user["username"]);

    if (!login) {
      throw GitLabApi.badAnswer("who the access token is");
    }

    return {
      id: CodeHostText.readId(user["id"]),
      login,
      name: CodeHostText.readString(user["name"]) || login,
    };
  }

  /*
   * The projects the token's account can push to (Developer or more), most
   * recently active first - or those whose names or groups hold `search`.
   */
  public async listRepositories(data: {
    search?: string | undefined;
    page: number;
  }): Promise<CodeHostRepositoryPage> {
    const page: number = Math.max(1, Math.floor(data.page));
    const answer: CodeHostApiAnswer = await this.client.getJson("/projects", {
      membership: true,
      min_access_level: DEVELOPER_ACCESS_LEVEL,
      archived: false,
      order_by: "last_activity_at",
      sort: "desc",
      per_page: GITLAB_PAGE_SIZE,
      page,
      ...(data.search ? { search: data.search, search_namespaces: true } : {}),
    });

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];

    const repositories: Array<CodeHostRepository> = [];

    for (const entry of entries) {
      const repository: CodeHostRepository | null = this.readRepository(entry);

      if (repository) {
        repositories.push(repository);
      }
    }

    const nextPage: string = (answer.headers["x-next-page"] || "").trim();

    return {
      repositories,
      hasMore: nextPage
        ? Number(nextPage) > page
        : entries.length === GITLAB_PAGE_SIZE &&
          !("x-next-page" in answer.headers),
    };
  }

  // A project, by its id or its path ("group/subgroup/project").
  public async getRepository(project: string): Promise<CodeHostRepository> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      GitLabApi.projectPath(project),
    );

    const repository: CodeHostRepository | null = this.readRepository(
      answer.json,
    );

    if (!repository) {
      throw GitLabApi.badAnswer("the project");
    }

    return repository;
  }

  public async getDefaultBranchName(project: string): Promise<string> {
    return (await this.getRepository(project)).defaultBranch;
  }

  /*
   * A project's branch names: the first page GitLab lists, or the branches
   * whose names start with what a person typed (GitLab's "^term" search).
   */
  public async listBranchNames(data: {
    project: string;
    search?: string | undefined;
    limit: number;
  }): Promise<CodeHostBranchNames> {
    const search: string = (data.search || "").trim();
    const limit: number = Math.max(1, Math.min(100, Math.floor(data.limit)));

    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/repository/branches`,
      {
        per_page: limit,
        page: 1,
        ...(search ? { search: `^${search}` } : {}),
      },
    );

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];
    const names: Array<string> = [];

    for (const entry of entries) {
      const name: string = CodeHostText.readString(
        (entry as JSONObject | null)?.["name"],
      );

      // GitLab's search matches inside names too, on older versions.
      if (
        name &&
        (!search || name.startsWith(search)) &&
        !names.includes(name)
      ) {
        names.push(name);
      }
    }

    const nextPage: string = (answer.headers["x-next-page"] || "").trim();

    return {
      names,
      isComplete: !nextPage && entries.length < limit,
    };
  }

  // One branch's head and protection, or null when it is not there.
  public async getBranch(
    project: string,
    branchName: string,
  ): Promise<CodeHostBranch | null> {
    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.getJson(
        `${GitLabApi.projectPath(project)}/repository/branches/${encodeURIComponent(branchName)}`,
      );
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return null;
      }

      throw error;
    }

    const branch: JSONObject = GitLabApi.asObject(answer.json, "the branch");
    const commit: JSONObject = (branch["commit"] as JSONObject) || {};

    return {
      name: CodeHostText.readString(branch["name"]) || branchName,
      headSha: CodeHostText.readString(commit["id"]),
      isProtected: branch["protected"] === true,
    };
  }

  /*
   * Every file path in a project's tree at a branch, read a page at a time
   * (keyset pagination: each page names the next). Cut at MAX_TREE_PAGES.
   */
  public async getTreePaths(data: {
    project: string;
    ref: string;
  }): Promise<Array<string>> {
    const paths: Array<string> = [];
    let pageToken: string | null = null;

    for (let page: number = 1; page <= MAX_TREE_PAGES; page++) {
      const answer: CodeHostApiAnswer = await this.client.getJson(
        `${GitLabApi.projectPath(data.project)}/repository/tree`,
        {
          ref: data.ref,
          recursive: true,
          per_page: GITLAB_PAGE_SIZE,
          pagination: "keyset",
          ...(pageToken ? { page_token: pageToken } : {}),
        },
      );

      const entries: JSONArray = Array.isArray(answer.json)
        ? (answer.json as JSONArray)
        : [];

      for (const entry of entries) {
        const item: JSONObject | null = entry as JSONObject | null;

        if (
          item &&
          item["type"] === "blob" &&
          typeof item["path"] === "string"
        ) {
          paths.push(item["path"] as string);
        }
      }

      pageToken = GitLabApi.readNextPageToken(answer.headers["link"] || "");

      if (!pageToken || entries.length === 0) {
        break;
      }
    }

    return paths;
  }

  /*
   * One file's text at a branch, or null when there is no such file or it
   * is binary.
   */
  public async getFileContent(data: {
    project: string;
    webUrl: string;
    ref: string;
    filePath: string;
  }): Promise<CodeHostFileContent | null> {
    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.getJson(
        `${GitLabApi.projectPath(data.project)}/repository/files/${encodeURIComponent(data.filePath)}`,
        { ref: data.ref },
      );
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return null;
      }

      throw error;
    }

    const file: JSONObject = GitLabApi.asObject(answer.json, "the file");
    const encoded: string = CodeHostText.readString(file["content"]);
    const encoding: string = CodeHostText.readString(file["encoding"]);

    if (encoding && encoding !== "base64") {
      throw new CodeHostHttpError({
        kind: CodeHostHttpErrorKind.BadResponse,
        message: `${data.filePath} came back in an encoding OneUptime does not read ("${encoding}").`,
      });
    }

    const content: string | null = CodeHostText.decodeBase64Text(encoded);

    if (content === null) {
      return null;
    }

    const blobSha: string = CodeHostText.readString(file["blob_id"]);

    return {
      content,
      filePath: data.filePath,
      sizeInBytes: Number(file["size"]) || 0,
      totalLines: CodeHostText.countLines(content),
      htmlUrl: `${CodeHostUrl.trimTrailingSlashes(data.webUrl)}/-/blob/${CodeHostUrl.encodePath(data.ref)}/${CodeHostUrl.encodePath(data.filePath)}`,
      ...(blobSha ? { blobSha } : {}),
    };
  }

  /*
   * The git blob SHA of the file at a path on a branch, as a commit made
   * there now would find it (issue #6313), or null where there is no file.
   * GitLab names it with the file, at any size and binary or not.
   */
  public async getFileBlobId(data: {
    project: string;
    ref: string;
    filePath: string;
  }): Promise<string | null> {
    const version: CodeHostFileVersion | null = await this.getFileVersion(data);

    return version ? version.blobSha : null;
  }

  /*
   * The file at a path on a branch, as a commit made there now would find
   * it, or null where there is none: its git blob SHA (issue #6313), and
   * the last commit that changed it, which a commit of it is held to
   * (issue #6331) - both from the one answer GitLab gives for the file.
   */
  public async getFileVersion(data: {
    project: string;
    ref: string;
    filePath: string;
  }): Promise<CodeHostFileVersion | null> {
    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.getJson(
        `${GitLabApi.projectPath(data.project)}/repository/files/${encodeURIComponent(data.filePath)}`,
        { ref: data.ref },
      );
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return null;
      }

      throw error;
    }

    const file: JSONObject = GitLabApi.asObject(answer.json, "the file");
    const blobId: string = CodeHostText.readString(file["blob_id"]);

    if (!blobId) {
      throw GitLabApi.badAnswer("the file");
    }

    const lastCommitId: string = CodeHostText.readString(
      file["last_commit_id"],
    );

    return {
      blobSha: blobId,
      ...(CodeHostText.isCommitSha(lastCommitId) ? { lastCommitId } : {}),
    };
  }

  /*
   * A merge request's state, with the commit it landed as once merged: its
   * merge commit, its squash commit, or - for a fast-forward merge, which
   * makes neither - its head.
   */
  public async getMergeRequestState(data: {
    project: string;
    iid: number;
  }): Promise<CodeHostPullRequestState & { ci: CodeHostCiSummary }> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}`,
    );

    const mergeRequest: JSONObject = GitLabApi.asObject(
      answer.json,
      "the merge request",
    );

    const ci: CodeHostCiSummary = GitLabApi.summarizePipeline(
      mergeRequest["head_pipeline"],
    );
    const state: string = CodeHostText.readString(mergeRequest["state"]);

    if (state === "merged") {
      const mergedAt: string = CodeHostText.readString(
        mergeRequest["merged_at"],
      );
      const candidates: Array<string> = [
        CodeHostText.readString(mergeRequest["merge_commit_sha"]),
        CodeHostText.readString(mergeRequest["squash_commit_sha"]),
        CodeHostText.readString(mergeRequest["sha"]),
      ];
      const mergeCommitSha: string | undefined = candidates.find(
        (sha: string): boolean => {
          return CodeHostText.isCommitSha(sha);
        },
      );

      return {
        state: PullRequestState.Merged,
        ...(mergeCommitSha ? { mergeCommitSha } : {}),
        ...(mergedAt && !isNaN(Date.parse(mergedAt))
          ? { mergedAt: new Date(mergedAt) }
          : {}),
        ci,
      };
    }

    return {
      state:
        state === "opened" || state === "locked"
          ? PullRequestState.Open
          : PullRequestState.Closed,
      ci,
    };
  }

  /*
   * Lists failed (non-allow_failure) jobs on a merge request's head pipeline.
   * Returns an empty list when the merge request has no failed head pipeline
   * (e.g. canceled, running, or passing).
   */
  public async getMergeRequestFailingPipelineJobs(data: {
    project: string;
    iid: number;
    maxJobs?: number | undefined;
  }): Promise<{
    pipelineId: number | null;
    headSha?: string | undefined;
    jobs: Array<GitLabFailingJob>;
  }> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}`,
    );

    const mergeRequest: JSONObject = GitLabApi.asObject(
      answer.json,
      "the merge request",
    );
    const headPipeline: JSONObject | null =
      mergeRequest["head_pipeline"] &&
      typeof mergeRequest["head_pipeline"] === "object" &&
      !Array.isArray(mergeRequest["head_pipeline"])
        ? (mergeRequest["head_pipeline"] as JSONObject)
        : null;

    const pipelineId: number = Number(headPipeline?.["id"]);
    const pipelineStatus: string = CodeHostText.readString(
      headPipeline?.["status"],
    ).toLowerCase();
    const headSha: string =
      CodeHostText.readString(headPipeline?.["sha"]) ||
      CodeHostText.readString(mergeRequest["sha"]);

    if (
      !headPipeline ||
      !Number.isSafeInteger(pipelineId) ||
      pipelineId <= 0 ||
      pipelineStatus !== "failed"
    ) {
      return {
        pipelineId:
          Number.isSafeInteger(pipelineId) && pipelineId > 0
            ? pipelineId
            : null,
        ...(headSha ? { headSha } : {}),
        jobs: [],
      };
    }

    const jobsAnswer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/pipelines/${pipelineId}/jobs`,
      {
        per_page: GITLAB_PAGE_SIZE,
      },
    );

    const rawJobs: JSONArray = Array.isArray(jobsAnswer.json)
      ? (jobsAnswer.json as JSONArray)
      : [];
    const maxJobs: number = Math.max(
      1,
      Math.min(10, data.maxJobs ?? MAX_GITLAB_FAILING_JOBS),
    );
    const jobs: Array<GitLabFailingJob> = [];

    for (const entry of rawJobs) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const job: JSONObject = entry as JSONObject;
      const status: string = CodeHostText.readString(
        job["status"],
      ).toLowerCase();

      if (status !== "failed" || job["allow_failure"] === true) {
        continue;
      }

      const jobId: number = Number(job["id"]);

      if (!Number.isSafeInteger(jobId) || jobId <= 0) {
        continue;
      }

      const name: string =
        CiFailureLogSanitizer.redactText(
          CodeHostText.readString(job["name"]),
        ).trim() || `Job #${jobId}`;
      const stage: string =
        CiFailureLogSanitizer.redactText(
          CodeHostText.readString(job["stage"]),
        ).trim() || "test";
      const failureReason: string = CiFailureLogSanitizer.redactText(
        CodeHostText.readString(job["failure_reason"]),
      ).trim();
      const webUrl: string = CodeHostText.readString(job["web_url"]);

      jobs.push({
        jobId,
        name,
        stage,
        status,
        ...(failureReason ? { failureReason } : {}),
        ...(webUrl ? { webUrl } : {}),
      });

      if (jobs.length >= maxJobs) {
        break;
      }
    }

    return {
      pipelineId,
      ...(headSha ? { headSha } : {}),
      jobs,
    };
  }

  /*
   * Reads one GitLab CI job's trace log and returns a bounded, redacted tail
   * with ANSI codes, section markers, and secrets removed.
   */
  public async getJobLogTail(data: {
    project: string;
    jobId: number;
    maxChars?: number | undefined;
    maxLines?: number | undefined;
  }): Promise<string> {
    const answer: CodeHostApiAnswer = await this.client.getText(
      `${GitLabApi.projectPath(data.project)}/jobs/${Math.floor(data.jobId)}/trace`,
    );

    const cleaned: string = this.client.clean(answer.text || "");

    return CiFailureLogSanitizer.extractRedactedLogTail(cleaned, {
      maxChars: data.maxChars ?? DEFAULT_CI_LOG_TAIL_MAX_CHARS,
      maxLines: data.maxLines ?? DEFAULT_CI_LOG_TAIL_MAX_LINES,
    }).text;
  }

  /*
   * Builds a bounded, redacted failure report for a merge request's failing
   * head pipeline: lists failed jobs and reads each job's trace tail
   * (degrading gracefully if an individual trace cannot be read).
   */
  public async getFailingPipelineReport(data: {
    project: string;
    iid: number;
    maxJobs?: number | undefined;
    maxChars?: number | undefined;
    maxLines?: number | undefined;
  }): Promise<GitLabFailingPipelineReport> {
    const discovered: {
      pipelineId: number | null;
      headSha?: string | undefined;
      jobs: Array<GitLabFailingJob>;
    } = await this.getMergeRequestFailingPipelineJobs({
      project: data.project,
      iid: data.iid,
      maxJobs: data.maxJobs,
    });

    const sections: Array<CiFailureSection> = [];

    for (const job of discovered.jobs) {
      try {
        const logTail: string = await this.getJobLogTail({
          project: data.project,
          jobId: job.jobId,
          maxChars: data.maxChars,
          maxLines: data.maxLines,
        });

        if (logTail) {
          job.logTail = logTail;
        }
      } catch {
        // Erased logs or missing trace scope still leave job name/stage/reason.
      }

      const lines: Array<string> = [
        `Stage: ${job.stage}`,
        `Status: ${job.status}`,
      ];

      if (job.failureReason) {
        lines.push(`Failure reason: ${job.failureReason}`);
      }

      if (job.logTail) {
        lines.push("Log tail:", "```text", job.logTail, "```");
      }

      sections.push({
        title: `GitLab Job: ${job.name}`,
        body: lines.join("\n"),
      });
    }

    return {
      pipelineId: discovered.pipelineId,
      ...(discovered.headSha ? { headSha: discovered.headSha } : {}),
      failingJobNames: discovered.jobs.map((job: GitLabFailingJob): string => {
        return job.name;
      }),
      failingJobs: discovered.jobs,
      summaryText: CiFailureLogSanitizer.formatFailureSummary(
        sections,
        data.maxChars ?? DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
      ),
    };
  }

  /*
   * Whether `containing` already holds `commit` - the deploy a fix shipped
   * in: GitLab's compare from `containing` to `commit` lists the commits
   * `commit` has since their merge base, and none means `containing`
   * descends from it (or is it). A commit the project does not have is a
   * NotFound error.
   */
  public async containsCommit(data: {
    project: string;
    commit: string;
    containing: string;
  }): Promise<boolean> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/repository/compare`,
      { from: data.containing, to: data.commit },
    );

    const compare: JSONObject = GitLabApi.asObject(
      answer.json,
      "how the two commits compare",
    );

    if (!Array.isArray(compare["commits"])) {
      throw GitLabApi.badAnswer("how the two commits compare");
    }

    return (compare["commits"] as JSONArray).length === 0;
  }

  /*
   * A merge request, as a production review reads it: its title, state,
   * whether it is a draft or from a fork, its head, where it goes, who
   * opened it and how many files it changes.
   */
  public async getMergeRequest(data: {
    project: string;
    iid: number;
  }): Promise<CodeHostPullRequestDetails> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}`,
    );

    const details: CodeHostPullRequestDetails | null =
      GitLabApi.readMergeRequest(answer.json);

    if (!details) {
      throw GitLabApi.badAnswer("the merge request");
    }

    return details;
  }

  /*
   * The files a merge request changes, each with its diff: GitLab's
   * /diffs, a page at a time, as far as `maxFiles` - or, on a GitLab older
   * than 15.7 that has no /diffs, its /changes. A file whose diff GitLab
   * left out (too large, collapsed) has no patch.
   */
  public async listMergeRequestFiles(data: {
    project: string;
    iid: number;
    maxFiles: number;
  }): Promise<CodeHostChangedFiles> {
    const path: string = `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}`;
    const maxFiles: number = Math.max(0, Math.floor(data.maxFiles));
    const files: Array<CodeHostChangedFile> = [];

    for (let page: number = 1; files.length < maxFiles; page++) {
      let answer: CodeHostApiAnswer;

      try {
        answer = await this.client.getJson(`${path}/diffs`, {
          page,
          per_page: GITLAB_PAGE_SIZE,
        });
      } catch (error) {
        if (
          page === 1 &&
          error instanceof CodeHostHttpError &&
          error.kind === CodeHostHttpErrorKind.NotFound
        ) {
          return await this.listMergeRequestChanges({ path, maxFiles });
        }

        throw error;
      }

      const entries: JSONArray = Array.isArray(answer.json)
        ? (answer.json as JSONArray)
        : [];

      for (const entry of entries) {
        const file: CodeHostChangedFile | null = GitLabApi.readDiff(entry);

        if (file) {
          files.push(file);
        }
      }

      const nextPage: string = (answer.headers["x-next-page"] || "").trim();

      if (!nextPage || entries.length === 0) {
        return {
          files: files.slice(0, maxFiles),
          hasMore: files.length > maxFiles,
        };
      }
    }

    return { files: files.slice(0, maxFiles), hasMore: true };
  }

  // GitLab before 15.7: every file at once, under `changes`.
  private async listMergeRequestChanges(data: {
    path: string;
    maxFiles: number;
  }): Promise<CodeHostChangedFiles> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${data.path}/changes`,
    );

    const body: JSONObject = GitLabApi.asObject(
      answer.json,
      "the merge request's changes",
    );
    const entries: JSONArray = Array.isArray(body["changes"])
      ? (body["changes"] as JSONArray)
      : [];
    const files: Array<CodeHostChangedFile> = [];

    for (const entry of entries) {
      const file: CodeHostChangedFile | null = GitLabApi.readDiff(entry);

      if (file) {
        files.push(file);
      }
    }

    return {
      files: files.slice(0, data.maxFiles),
      hasMore: files.length > data.maxFiles || body["overflow"] === true,
    };
  }

  /*
   * Whether anyone on the internet can read the project: true for a public
   * one, false for a private or an internal one (internal: the signed-in
   * users of this GitLab only), null when GitLab could not say - which a
   * caller deciding what to post reads as public. Asked every time it
   * matters, never kept.
   */
  public async isProjectPublic(project: string): Promise<boolean | null> {
    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.getJson(GitLabApi.projectPath(project));
    } catch {
      return null;
    }

    const visibility: string = CodeHostText.readString(
      (answer.json as JSONObject | null)?.["visibility"],
    ).toLowerCase();

    if (visibility === "public") {
      return true;
    }

    if (visibility === "private" || visibility === "internal") {
      return false;
    }

    return null;
  }

  /*
   * The project's open merge requests that changed after a time, the
   * least recently changed first, as many as `limit` (a page): what the
   * production review poll reads every minute.
   */
  public async listUpdatedMergeRequests(data: {
    project: string;
    updatedAfter: Date;
    limit: number;
  }): Promise<Array<CodeHostPullRequestDetails>> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests`,
      {
        state: "opened",
        updated_after: data.updatedAfter.toISOString(),
        order_by: "updated_at",
        sort: "asc",
        per_page: Math.max(
          1,
          Math.min(GITLAB_PAGE_SIZE, Math.floor(data.limit)),
        ),
        page: 1,
      },
    );

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];
    const mergeRequests: Array<CodeHostPullRequestDetails> = [];

    for (const entry of entries) {
      const details: CodeHostPullRequestDetails | null =
        GitLabApi.readMergeRequest(entry);

      if (details) {
        mergeRequests.push(details);
      }
    }

    return mergeRequests;
  }

  /*
   * A user's role in the project - their own or one a group gives them
   * (members/all) - as GitLab's access level: 30 is Developer, who pushes.
   * -1 when they are not a member.
   */
  public async getMemberAccessLevel(data: {
    project: string;
    userId: string;
  }): Promise<number> {
    const userId: number = Number(data.userId);

    if (!Number.isSafeInteger(userId) || userId <= 0) {
      return -1;
    }

    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.getJson(
        `${GitLabApi.projectPath(data.project)}/members/all/${userId}`,
      );
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return -1;
      }

      throw error;
    }

    const member: JSONObject | null =
      answer.json && typeof answer.json === "object"
        ? (answer.json as JSONObject)
        : null;
    const level: number = Number(member?.["access_level"]);

    // A blocked or not yet accepted membership gives no role.
    if (
      CodeHostText.readString(member?.["state"]) &&
      CodeHostText.readString(member?.["state"]) !== "active"
    ) {
      return -1;
    }

    return Number.isFinite(level) ? level : -1;
  }

  /*
   * Fallback role lookup by username when a webhook payload does not carry
   * a numeric user id: queries inherited memberships and matches the exact
   * username case-insensitively, ignoring inactive or blocked memberships.
   */
  public async getMemberAccessLevelByUsername(data: {
    project: string;
    username: string;
  }): Promise<number> {
    const wanted: string = data.username.trim().toLowerCase();

    if (!wanted) {
      return -1;
    }

    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.getJson(
        `${GitLabApi.projectPath(data.project)}/members/all`,
        {
          query: wanted,
          per_page: GITLAB_PAGE_SIZE,
          page: 1,
        },
      );
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return -1;
      }

      throw error;
    }

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];

    let highestLevel: number = -1;

    for (const entry of entries) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const member: JSONObject = entry as JSONObject;
      const username: string = CodeHostText.readString(
        member["username"],
      ).toLowerCase();

      if (username !== wanted) {
        continue;
      }

      const state: string = CodeHostText.readString(member["state"]);

      if (state && state !== "active") {
        continue;
      }

      const level: number = Number(member["access_level"]);

      if (Number.isFinite(level) && level > highestLevel) {
        highestLevel = level;
      }
    }

    return highestLevel;
  }

  // Whether a role may push to the project: Developer or more.
  public static canPush(accessLevel: number): boolean {
    return accessLevel >= DEVELOPER_ACCESS_LEVEL;
  }

  // A note (comment) on a merge request, written as the token's account.
  public async createMergeRequestNote(data: {
    project: string;
    iid: number;
    body: string;
    mergeRequestUrl: string;
  }): Promise<CodeHostComment> {
    const answer: CodeHostApiAnswer = await this.client.postJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}/notes`,
      { body: data.body },
    );

    return GitLabApi.readNote(answer.json, data.mergeRequestUrl);
  }

  // A note (comment) on an issue, written as the token's account.
  public async createIssueNote(data: {
    project: string;
    iid: number;
    body: string;
    issueUrl: string;
  }): Promise<CodeHostComment> {
    const answer: CodeHostApiAnswer = await this.client.postJson(
      `${GitLabApi.projectPath(data.project)}/issues/${Math.floor(data.iid)}/notes`,
      { body: data.body },
    );

    return GitLabApi.readNote(answer.json, data.issueUrl);
  }

  /*
   * A commit's status, as an external check of its pipeline: a production
   * review's, on a merge request's head, when its repository asks the
   * review to fail on a leak of sensitive data (#10376). Written again for
   * the same name replaces it. Needs the token's api scope and the
   * Developer role.
   */
  public async setCommitStatus(data: {
    project: string;
    sha: string;
    state: "success" | "failed";
    name: string;
    description: string;
    targetUrl: string;
  }): Promise<void> {
    await this.client.postJson(
      `${GitLabApi.projectPath(data.project)}/statuses/${encodeURIComponent(data.sha)}`,
      {
        state: data.state,
        name: data.name.slice(0, 255),
        description: data.description.slice(0, 255),
        target_url: data.targetUrl,
      },
    );
  }

  // A note OneUptime wrote, edited in place.
  public async updateMergeRequestNote(data: {
    project: string;
    iid: number;
    noteId: number;
    body: string;
    mergeRequestUrl: string;
  }): Promise<CodeHostComment> {
    const answer: CodeHostApiAnswer = await this.client.request({
      method: "PUT",
      path: `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}/notes/${Math.floor(data.noteId)}`,
      body: { body: data.body },
    });

    return GitLabApi.readNote(answer.json, data.mergeRequestUrl);
  }

  /*
   * A thread on one line a merge request adds (#10777): a production
   * review's suggested change, which GitLab draws on that line - and,
   * with a `suggestion:-0+0` block, offers its author to apply. The
   * position names the version of the diff the line is of (`diffRefs`)
   * and the line in the file as it is after the change; GitLab refuses a
   * position on no line of that diff (400). Needs the token's api scope.
   */
  public async createMergeRequestDiffDiscussion(data: {
    project: string;
    iid: number;
    body: string;
    diffRefs: CodeHostDiffRefs;
    comment: Pick<CodeHostLineComment, "path" | "oldPath" | "line">;
  }): Promise<GitLabDiscussion> {
    const answer: CodeHostApiAnswer = await this.client.postJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}/discussions`,
      {
        body: data.body,
        position: {
          position_type: "text",
          base_sha: data.diffRefs.baseSha,
          start_sha: data.diffRefs.startSha,
          head_sha: data.diffRefs.headSha,
          old_path: data.comment.oldPath || data.comment.path,
          new_path: data.comment.path,
          new_line: Math.floor(data.comment.line),
        },
      },
    );

    return GitLabApi.readDiscussion(answer.json);
  }

  /*
   * A discussion as GitLab answers it: its id, and whether its first note
   * is a diff note - one placed on its line.
   */
  public static readDiscussion(raw: unknown): GitLabDiscussion {
    const discussion: JSONObject | null =
      raw && typeof raw === "object" && !Array.isArray(raw)
        ? (raw as JSONObject)
        : null;
    const discussionId: string = CodeHostText.readId(discussion?.["id"]);

    if (!discussionId) {
      throw GitLabApi.badAnswer("the discussion it started");
    }

    const notes: JSONArray = Array.isArray(discussion?.["notes"])
      ? (discussion!["notes"] as JSONArray)
      : [];
    const first: JSONObject | null =
      notes[0] && typeof notes[0] === "object"
        ? (notes[0] as JSONObject)
        : null;

    return {
      discussionId,
      isOnItsLine:
        CodeHostText.readString(first?.["type"]) === DIFF_NOTE_TYPE &&
        Boolean(first?.["position"]),
    };
  }

  /*
   * A branch made from another, as chat's code writes start one: true when
   * it was made, false when a branch of that name is there already.
   */
  public async createBranch(data: {
    project: string;
    branchName: string;
    fromBranchName: string;
  }): Promise<boolean> {
    if (await this.getBranch(data.project, data.branchName)) {
      return false;
    }

    try {
      await this.client.postJson(
        `${GitLabApi.projectPath(data.project)}/repository/branches`,
        { branch: data.branchName, ref: data.fromBranchName },
      );
    } catch (error) {
      // GitLab answers 400 for a branch made since it was looked for.
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.Rejected &&
        (await this.getBranch(data.project, data.branchName))
      ) {
        return false;
      }

      throw error;
    }

    return true;
  }

  /*
   * One commit on a branch that writes each file whole: GitLab's commits
   * API, which takes several files at once. Each file is created, or
   * updated where it is there already - which GitLab needs said - and sent
   * in base64, so no text is changed on its way.
   *
   * A file held to how it was read (expected, issue #6331) is not looked
   * for again: it is created only if it was not there, and updated only if
   * the last commit that changed it is still the one read (last_commit_id).
   * GitLab refuses the whole commit otherwise - a push that landed since -
   * and nothing is written (CodeHostFilesMovedError). A file it is not held
   * to is looked for here and written as GitLab has it now, as it always
   * was; so is one whose read named no last commit, which a GitLab that
   * says none cannot hold.
   */
  public async commitFiles(data: {
    project: string;
    branchName: string;
    commitMessage: string;
    files: Array<CodeHostFileWrite>;
    expected?: ReadonlyArray<CodeHostFileExpected> | undefined;
  }): Promise<CodeHostCommitMade> {
    const actions: Array<JSONObject> = [];
    const held: Array<string> = [];

    for (const file of data.files) {
      const expected: CodeHostFileExpected | undefined = data.expected?.find(
        (candidate: CodeHostFileExpected): boolean => {
          return candidate.filePath === file.filePath;
        },
      );

      const isThere: boolean = expected
        ? expected.blobSha !== null
        : await this.isFileThere({
            project: data.project,
            ref: data.branchName,
            filePath: file.filePath,
          });

      if (expected) {
        held.push(file.filePath);
      }

      actions.push({
        action: isThere ? "update" : "create",
        file_path: file.filePath,
        content: Buffer.from(file.content, "utf8").toString("base64"),
        encoding: "base64",
        ...(isThere && expected?.lastCommitId
          ? { last_commit_id: expected.lastCommitId }
          : {}),
      });
    }

    let answer: CodeHostApiAnswer;

    try {
      answer = await this.client.postJson(
        `${GitLabApi.projectPath(data.project)}/repository/commits`,
        {
          branch: data.branchName,
          commit_message: data.commitMessage,
          actions,
        },
      );
    } catch (error) {
      if (
        held.length > 0 &&
        error instanceof CodeHostHttpError &&
        error.statusCode === 400 &&
        FILE_MOVED_REFUSALS.some((refusal: string): boolean => {
          return error.message.includes(refusal);
        })
      ) {
        throw new CodeHostFilesMovedError({
          filePaths: held,
          reason:
            "GitLab refused the commit: a file it writes changed on the branch after it was read.",
        });
      }

      throw error;
    }

    const commit: JSONObject = GitLabApi.asObject(
      answer.json,
      "the commit it made",
    );
    const commitSha: string = CodeHostText.readString(commit["id"]);

    if (!CodeHostText.isCommitSha(commitSha)) {
      throw GitLabApi.badAnswer("the commit it made");
    }

    return {
      commitSha,
      htmlUrl: CodeHostText.readString(commit["web_url"]),
    };
  }

  /*
   * A merge request from one branch into another, ready for review. Its
   * branch is kept when it merges, as the Runner's merge requests keep
   * theirs.
   */
  public async createMergeRequest(data: {
    project: string;
    sourceBranch: string;
    targetBranch: string;
    title: string;
    description: string;
  }): Promise<CodeHostOpenedPullRequest> {
    const answer: CodeHostApiAnswer = await this.client.postJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests`,
      {
        source_branch: data.sourceBranch,
        target_branch: data.targetBranch,
        title: data.title,
        description: data.description,
        remove_source_branch: false,
      },
    );

    const mergeRequest: JSONObject = GitLabApi.asObject(
      answer.json,
      "the merge request it opened",
    );
    const number: number = Number(mergeRequest["iid"]);
    const id: number = Number(mergeRequest["id"]);

    if (!Number.isSafeInteger(number) || number <= 0) {
      throw GitLabApi.badAnswer("the merge request it opened");
    }

    return {
      id: Number.isSafeInteger(id) && id > 0 ? id : number,
      number,
      htmlUrl: CodeHostText.readString(mergeRequest["web_url"]),
      state:
        CodeHostText.readString(mergeRequest["state"]) === "merged"
          ? PullRequestState.Merged
          : CodeHostText.readString(mergeRequest["state"]) === "closed"
            ? PullRequestState.Closed
            : PullRequestState.Open,
    };
  }

  /*
   * Look up GitLab numeric user IDs for usernames (best-effort, exact
   * case-insensitive match, active accounts only). Used before assigning
   * `reviewer_ids` on a merge request.
   */
  public async resolveUserIdsByUsernames(
    usernames: ReadonlyArray<string>,
  ): Promise<Array<{ username: string; id: number }>> {
    const cleaned: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const raw of usernames) {
      const handle: string = (raw || "").trim().replace(/^@+/, "");

      if (!handle) {
        continue;
      }

      const key: string = handle.toLowerCase();

      if (!seen.has(key)) {
        seen.add(key);
        cleaned.push(handle);
      }

      if (cleaned.length >= 15) {
        break;
      }
    }

    const resolved: Array<{ username: string; id: number }> = [];

    for (const username of cleaned) {
      try {
        const answer: CodeHostApiAnswer = await this.client.getJson("/users", {
          username,
        });

        const entries: JSONArray = Array.isArray(answer.json)
          ? (answer.json as JSONArray)
          : [];
        const wanted: string = username.toLowerCase();

        for (const entry of entries) {
          if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
            continue;
          }

          const user: JSONObject = entry as JSONObject;
          const matchedUsername: string = CodeHostText.readString(
            user["username"],
          );

          if (matchedUsername.toLowerCase() !== wanted) {
            continue;
          }

          const state: string = CodeHostText.readString(user["state"]);

          if (state && state !== "active") {
            continue;
          }

          const id: number = Number(user["id"]);

          if (Number.isSafeInteger(id) && id > 0) {
            resolved.push({ username: matchedUsername, id });
            break;
          }
        }
      } catch (error) {
        logger.debug(
          `GitLabApi: could not resolve username "${username}": ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    return resolved;
  }

  /*
   * Best-effort request for GitLab merge request reviewers via
   * `PUT /projects/{id}/merge_requests/{iid}` with `reviewer_ids` looked up
   * from usernames. Non-blocking: never throws on lookup or update errors.
   */
  public async requestPullRequestReviewers(data: {
    project: string;
    iid: number;
    reviewers: ReadonlyArray<string>;
  }): Promise<CodeHostReviewerRequestResult> {
    const iid: number = Math.floor(data.iid);

    if (
      !Number.isSafeInteger(iid) ||
      iid <= 0 ||
      !data.reviewers ||
      data.reviewers.length === 0
    ) {
      return {
        requestedReviewers: [],
        requestedTeamReviewers: [],
      };
    }

    try {
      const users: Array<{ username: string; id: number }> =
        await this.resolveUserIdsByUsernames(data.reviewers);

      if (users.length === 0) {
        return {
          requestedReviewers: [],
          requestedTeamReviewers: [],
        };
      }

      await this.client.request({
        method: "PUT",
        path: `${GitLabApi.projectPath(data.project)}/merge_requests/${iid}`,
        body: {
          reviewer_ids: users.map((user: { username: string; id: number }) => {
            return user.id;
          }),
        },
      });

      return {
        requestedReviewers: users.map(
          (user: { username: string; id: number }) => {
            return user.username;
          },
        ),
        requestedTeamReviewers: [],
      };
    } catch (error) {
      const message: string =
        error instanceof Error ? error.message : String(error);

      logger.warn(
        `GitLab did not assign reviewers for merge request !${iid} in ${data.project}: ${message}`,
      );

      return {
        requestedReviewers: [],
        requestedTeamReviewers: [],
        error: message,
      };
    }
  }

  /*
   * The open merge request from one branch into another, or null when there
   * is none: what OneUptime finds when GitLab says one is open already
   * (409), so asking again for a fix's merge request answers with the one
   * it opened rather than failing.
   */
  public async findOpenMergeRequest(data: {
    project: string;
    sourceBranch: string;
    targetBranch: string;
  }): Promise<CodeHostOpenedPullRequest | null> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests`,
      {
        state: "opened",
        source_branch: data.sourceBranch,
        target_branch: data.targetBranch,
        per_page: 20,
      },
    );

    const mergeRequests: Array<unknown> = Array.isArray(answer.json)
      ? (answer.json as Array<unknown>)
      : [];

    for (const raw of mergeRequests) {
      const mergeRequest: CodeHostPullRequestDetails | null =
        GitLabApi.readMergeRequest(raw);

      if (
        !mergeRequest ||
        !mergeRequest.isOpen ||
        mergeRequest.isFromFork ||
        mergeRequest.headRefName !== data.sourceBranch ||
        mergeRequest.baseRefName !== data.targetBranch
      ) {
        continue;
      }

      const id: number = Number((raw as JSONObject)["id"]);

      return {
        id: Number.isSafeInteger(id) && id > 0 ? id : mergeRequest.number,
        number: mergeRequest.number,
        htmlUrl: mergeRequest.htmlUrl,
        state: PullRequestState.Open,
      };
    }

    return null;
  }

  /*
   * A project access token for one code-fix run (issue #8912): made with
   * the connection's token, on the one project, for the scopes and role
   * asked - the least a Runner needs to push the run's branch - and until
   * the date given, at the start of which (midnight UTC) GitLab ends it.
   *
   * GitLab makes one only for the token of someone with the Maintainer or
   * Owner role in the project, and on GitLab.com only on Premium and
   * Ultimate; a group may forbid them. It refuses otherwise (403, or 404
   * where the plan has none), and this throws GitLab's answer, which the
   * caller reads as "GitLab makes none for this repository". Each token
   * gets a bot user of its own, named after the token, which GitLab removes
   * 30 days after its last token is revoked or ends.
   */
  public async createProjectAccessToken(data: {
    project: string;
    name: string;
    description: string;
    scopes: Array<string>;
    accessLevel: number;
    // The date it ends at the start of, as YYYY-MM-DD.
    expiresAt: string;
  }): Promise<GitLabProjectAccessToken> {
    const answer: CodeHostApiAnswer = await this.client.postJson(
      `${GitLabApi.projectPath(data.project)}/access_tokens`,
      {
        name: data.name,
        description: data.description.substring(0, 255),
        scopes: data.scopes,
        access_level: data.accessLevel,
        expires_at: data.expiresAt,
      },
    );

    const made: JSONObject = GitLabApi.asObject(
      answer.json,
      "the access token it made",
    );
    const id: string = CodeHostText.readId(made["id"]);
    const token: string = CodeHostText.readString(made["token"]);

    if (!id || !token) {
      throw GitLabApi.badAnswer("the access token it made");
    }

    return {
      id,
      token,
      expiresAt: CodeHostText.readString(made["expires_at"]) || data.expiresAt,
    };
  }

  /*
   * Revoke a project access token OneUptime made: true once GitLab revoked
   * it (204), false when GitLab has no such token any more (404) - revoked
   * already, or the project is gone. Any other answer throws.
   */
  public async revokeProjectAccessToken(data: {
    project: string;
    tokenId: string;
  }): Promise<boolean> {
    const tokenId: number = Number(data.tokenId);

    if (!Number.isSafeInteger(tokenId) || tokenId <= 0) {
      return false;
    }

    try {
      await this.client.request({
        method: "DELETE",
        path: `${GitLabApi.projectPath(data.project)}/access_tokens/${tokenId}`,
      });
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return false;
      }

      throw error;
    }

    return true;
  }

  /*
   * What a deploy shipped since the one before it: the commits from `base`
   * to `head` and the files they changed (GitLab's compare, from their
   * merge base). None from base to head is either the same commit or an
   * older one - a rollback - which the compare the other way tells apart.
   */
  public async compareCommits(data: {
    project: string;
    base: string;
    head: string;
  }): Promise<CodeHostCommitRange> {
    const forward: JSONObject = await this.readCompare({
      project: data.project,
      from: data.base,
      to: data.head,
    });
    const commits: Array<CodeHostCommitSummary> = GitLabApi.readCommits(
      forward["commits"],
    );

    if (commits.length === 0) {
      const backward: JSONObject = await this.readCompare({
        project: data.project,
        from: data.head,
        to: data.base,
      });
      const isBehind: boolean =
        GitLabApi.readCommits(backward["commits"]).length > 0;

      return {
        status: isBehind ? "behind" : "identical",
        totalCommits: 0,
        commits: [],
        files: [],
        isTruncated: false,
      };
    }

    const files: Array<CodeHostCommitFile> = GitLabApi.readDiffFiles(
      forward["diffs"],
    );

    return {
      status: "ahead",
      totalCommits: commits.length,
      commits: commits.slice(0, CODE_HOST_MAX_COMMITS),
      files: files.slice(0, CODE_HOST_MAX_FILES),
      isTruncated:
        commits.length > CODE_HOST_MAX_COMMITS ||
        files.length > CODE_HOST_MAX_FILES ||
        forward["compare_timeout"] === true,
    };
  }

  // One commit, and the files it changed with their lines counted.
  public async getCommit(data: { project: string; sha: string }): Promise<{
    commit: CodeHostCommitSummary;
    files: Array<CodeHostCommitFile>;
  }> {
    const path: string = `${GitLabApi.projectPath(data.project)}/repository/commits/${encodeURIComponent(data.sha)}`;
    const answer: CodeHostApiAnswer = await this.client.getJson(path);
    const commit: CodeHostCommitSummary | null = GitLabApi.readCommit(
      answer.json,
    );

    if (!commit) {
      throw GitLabApi.badAnswer("the commit");
    }

    const diff: CodeHostApiAnswer = await this.client.getJson(`${path}/diff`, {
      per_page: GITLAB_PAGE_SIZE,
      page: 1,
    });

    return {
      commit,
      files: GitLabApi.readDiffFiles(diff.json).slice(0, CODE_HOST_MAX_FILES),
    };
  }

  // One commit, and the files it changed with unified diff patches when available.
  public async getCommitWithPatches(data: {
    project: string;
    sha: string;
  }): Promise<{
    commit: CodeHostCommitSummary;
    files: Array<CodeHostChangedFile>;
  }> {
    const path: string = `${GitLabApi.projectPath(data.project)}/repository/commits/${encodeURIComponent(data.sha)}`;
    const answer: CodeHostApiAnswer = await this.client.getJson(path);
    const commit: CodeHostCommitSummary | null = GitLabApi.readCommit(
      answer.json,
    );

    if (!commit) {
      throw GitLabApi.badAnswer("the commit");
    }

    const diff: CodeHostApiAnswer = await this.client.getJson(`${path}/diff`, {
      per_page: GITLAB_PAGE_SIZE,
      page: 1,
    });

    const entries: JSONArray = Array.isArray(diff.json)
      ? (diff.json as JSONArray)
      : [];
    const files: Array<CodeHostChangedFile> = [];

    for (const entry of entries) {
      const parsed: CodeHostChangedFile | null = GitLabApi.readDiff(entry);

      if (parsed) {
        files.push(parsed);
      }

      if (files.length >= CODE_HOST_MAX_FILES) {
        break;
      }
    }

    return { commit, files };
  }

  // Recent commits touching a specific repository file path, newest first.
  public async listCommitsForFile(data: {
    project: string;
    filePath: string;
    ref?: string | undefined;
    limit?: number | undefined;
  }): Promise<Array<CodeHostCommitSummary>> {
    const perPage: number = Math.max(
      1,
      Math.min(CODE_HOST_MAX_COMMITS, Math.floor(data.limit ?? 10)),
    );
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/repository/commits`,
      {
        path: data.filePath,
        per_page: perPage,
        page: 1,
        ...(data.ref && data.ref.trim() ? { ref_name: data.ref.trim() } : {}),
      },
    );

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];
    const commits: Array<CodeHostCommitSummary> = [];

    for (const entry of entries) {
      const commit: CodeHostCommitSummary | null = GitLabApi.readCommit(entry);

      if (commit) {
        commits.push(commit);
      }

      if (commits.length >= perPage) {
        break;
      }
    }

    return commits;
  }

  // The merge requests a commit is in, as GitLab lists them.
  public async listMergeRequestsOfCommit(data: {
    project: string;
    sha: string;
  }): Promise<Array<CodeHostPullRequestSummary>> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/repository/commits/${encodeURIComponent(data.sha)}/merge_requests`,
    );

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];
    const mergeRequests: Array<CodeHostPullRequestSummary> = [];

    for (const entry of entries) {
      const mergeRequest: JSONObject | null =
        entry && typeof entry === "object" && !Array.isArray(entry)
          ? (entry as JSONObject)
          : null;
      const number: number = Number(mergeRequest?.["iid"]);

      if (!mergeRequest || !Number.isSafeInteger(number) || number <= 0) {
        continue;
      }

      const login: string = CodeHostText.readString(
        ((mergeRequest["author"] as JSONObject | null) || {})["username"],
      );
      const mergedAt: string = CodeHostText.readString(
        mergeRequest["merged_at"],
      );

      mergeRequests.push({
        number,
        title: CodeHostText.readString(mergeRequest["title"]),
        ...(login ? { authorLogin: login } : {}),
        ...(mergedAt ? { mergedAt } : {}),
        url: CodeHostText.readString(mergeRequest["web_url"]),
      });
    }

    return mergeRequests;
  }

  /*
   * Chronological commits on a merge request (oldest first), with author email
   * for distinguishing OneUptime AI commits from human follow-up commits.
   */
  public async listMergeRequestCommits(data: {
    project: string;
    iid: number;
  }): Promise<
    Array<{
      sha: string;
      message: string;
      authorName: string;
      authorEmail?: string | undefined;
    }>
  > {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}/commits`,
      { per_page: GITLAB_PAGE_SIZE, page: 1 },
    );

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];
    const commits: Array<{
      sha: string;
      message: string;
      authorName: string;
      authorEmail?: string | undefined;
    }> = [];

    for (const entry of entries) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const obj: JSONObject = entry as JSONObject;
      const sha: string = CodeHostText.readString(obj["id"]);

      if (!CodeHostText.isCommitSha(sha)) {
        continue;
      }

      const message: string =
        CodeHostText.readString(obj["message"]) ||
        CodeHostText.readString(obj["title"]);
      const authorEmail: string = CodeHostText.readString(obj["author_email"]);

      commits.push({
        sha,
        message: (message.split("\n")[0] || "").trim(),
        authorName: CodeHostText.readString(obj["author_name"]) || "unknown",
        ...(authorEmail ? { authorEmail } : {}),
      });
    }

    // GitLab returns merge request commits newest first; reverse to chronological.
    return commits.reverse();
  }

  // Compares two commits on GitLab and preserves unified diff patches.
  public async compareCommitsWithPatches(data: {
    project: string;
    base: string;
    head: string;
  }): Promise<Array<CodeHostChangedFile>> {
    const forward: JSONObject = await this.readCompare({
      project: data.project,
      from: data.base,
      to: data.head,
    });
    const rawDiffs: unknown = forward["diffs"];

    if (!Array.isArray(rawDiffs)) {
      return [];
    }

    const files: Array<CodeHostChangedFile> = [];

    for (const entry of rawDiffs as JSONArray) {
      const file: CodeHostChangedFile | null = GitLabApi.readDiff(entry);

      if (file) {
        files.push(file);
      }

      if (files.length >= CODE_HOST_MAX_FILES) {
        break;
      }
    }

    return files;
  }

  // One commit's changed files with unified diff patches.
  public async getCommitFilesWithPatches(data: {
    project: string;
    sha: string;
  }): Promise<Array<CodeHostChangedFile>> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/repository/commits/${encodeURIComponent(data.sha)}/diff`,
      { per_page: GITLAB_PAGE_SIZE, page: 1 },
    );

    if (!Array.isArray(answer.json)) {
      return [];
    }

    const files: Array<CodeHostChangedFile> = [];

    for (const entry of answer.json as JSONArray) {
      const file: CodeHostChangedFile | null = GitLabApi.readDiff(entry);

      if (file) {
        files.push(file);
      }

      if (files.length >= CODE_HOST_MAX_FILES) {
        break;
      }
    }

    return files;
  }

  // Non-system notes (review & discussion comments) on a merge request.
  public async listMergeRequestNotes(data: {
    project: string;
    iid: number;
    maxNotes?: number | undefined;
  }): Promise<
    Array<{
      id: number;
      body: string;
      authorLogin: string;
      isBot: boolean;
      filePath?: string | undefined;
      createdAt: string;
    }>
  > {
    const limit: number = Math.min(Math.max(data.maxNotes ?? 50, 1), 100);
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/merge_requests/${Math.floor(data.iid)}/notes`,
      { sort: "desc", order_by: "created_at", per_page: limit },
    );

    const entries: JSONArray = Array.isArray(answer.json)
      ? (answer.json as JSONArray)
      : [];
    const notes: Array<{
      id: number;
      body: string;
      authorLogin: string;
      isBot: boolean;
      filePath?: string | undefined;
      createdAt: string;
    }> = [];

    for (const entry of entries) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const obj: JSONObject = entry as JSONObject;

      if (obj["system"] === true) {
        continue;
      }

      const body: string = CodeHostText.readString(obj["body"]).trim();

      if (!body) {
        continue;
      }

      const author: JSONObject = (obj["author"] as JSONObject) || {};
      const position: JSONObject | undefined =
        obj["position"] && typeof obj["position"] === "object"
          ? (obj["position"] as JSONObject)
          : undefined;
      const filePath: string = CodeHostText.readString(
        position?.["new_path"] || position?.["old_path"],
      );

      notes.push({
        id: Number(obj["id"]) || 0,
        body,
        authorLogin: CodeHostText.readString(author["username"]),
        isBot: author["bot"] === true,
        ...(filePath ? { filePath } : {}),
        createdAt: CodeHostText.readString(obj["created_at"]),
      });
    }

    return notes.reverse().slice(0, limit);
  }

  // GitLab's compare of two commits, as it answers it.
  private async readCompare(data: {
    project: string;
    from: string;
    to: string;
  }): Promise<JSONObject> {
    const answer: CodeHostApiAnswer = await this.client.getJson(
      `${GitLabApi.projectPath(data.project)}/repository/compare`,
      { from: data.from, to: data.to },
    );

    return GitLabApi.asObject(answer.json, "how the two commits compare");
  }

  // Whether a file is at a path on a branch: a folder or nothing is not.
  private async isFileThere(data: {
    project: string;
    ref: string;
    filePath: string;
  }): Promise<boolean> {
    try {
      await this.client.getJson(
        `${GitLabApi.projectPath(data.project)}/repository/files/${encodeURIComponent(data.filePath)}`,
        { ref: data.ref },
      );

      return true;
    } catch (error) {
      if (
        error instanceof CodeHostHttpError &&
        error.kind === CodeHostHttpErrorKind.NotFound
      ) {
        return false;
      }

      throw error;
    }
  }

  /*
   * Commits as GitLab's compare lists them - oldest first - newest first,
   * as a deploy's list says them.
   */
  public static readCommits(raw: unknown): Array<CodeHostCommitSummary> {
    if (!Array.isArray(raw)) {
      return [];
    }

    const commits: Array<CodeHostCommitSummary> = [];

    for (const entry of raw as JSONArray) {
      const commit: CodeHostCommitSummary | null = GitLabApi.readCommit(entry);

      if (commit) {
        commits.push(commit);
      }
    }

    return commits.reverse();
  }

  // One commit as GitLab answers it, or null for one that is not.
  public static readCommit(raw: unknown): CodeHostCommitSummary | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const commit: JSONObject = raw as JSONObject;
    const sha: string = CodeHostText.readString(commit["id"]);

    if (!CodeHostText.isCommitSha(sha)) {
      return null;
    }

    const message: string =
      CodeHostText.readString(commit["message"]) ||
      CodeHostText.readString(commit["title"]);
    const date: string =
      CodeHostText.readString(commit["authored_date"]) ||
      CodeHostText.readString(commit["committed_date"]);

    return {
      sha,
      message: (message.split("\n")[0] || "").trim(),
      authorName: CodeHostText.readString(commit["author_name"]) || "unknown",
      ...(date ? { date } : {}),
      pullRequestNumbers: GitLabApi.readMergeRequestNumbers(message),
    };
  }

  // The files of a diff GitLab lists (a compare's, a commit's), counted.
  public static readDiffFiles(raw: unknown): Array<CodeHostCommitFile> {
    if (!Array.isArray(raw)) {
      return [];
    }

    const files: Array<CodeHostCommitFile> = [];

    for (const entry of raw as JSONArray) {
      const file: CodeHostChangedFile | null = GitLabApi.readDiff(entry);

      if (file) {
        files.push({
          path: file.filename,
          status: file.status,
          additions: file.additions,
          deletions: file.deletions,
        });
      }
    }

    return files;
  }

  /*
   * The merge requests a commit's message names, as GitLab writes a merge
   * commit's: "See merge request acme/checkout!482". Read line by line with
   * indexOf: the message is whoever committed's text.
   */
  public static readMergeRequestNumbers(message: string): Array<number> {
    const numbers: Array<number> = [];
    const marker: string = "merge request ";

    for (const line of (message || "").split("\n")) {
      const at: number = line.toLowerCase().indexOf(marker);

      if (at < 0) {
        continue;
      }

      // The reference: the text after the marker, up to the next space.
      const rest: string = line.substring(at + marker.length).trim();
      const space: number = rest.indexOf(" ");
      const reference: string = space >= 0 ? rest.substring(0, space) : rest;
      const bang: number = reference.lastIndexOf("!");

      if (bang < 0) {
        continue;
      }

      const digits: string = reference.substring(bang + 1);

      if (
        digits.length === 0 ||
        digits.length > 9 ||
        !Array.from(digits).every((character: string): boolean => {
          return character >= "0" && character <= "9";
        })
      ) {
        continue;
      }

      const number: number = Number(digits);

      if (number > 0 && !numbers.includes(number)) {
        numbers.push(number);
      }
    }

    return numbers;
  }

  // A merge request as the API answers it, or null for one that is not.
  public static readMergeRequest(
    raw: unknown,
  ): CodeHostPullRequestDetails | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const mergeRequest: JSONObject = raw as JSONObject;
    const iid: number = Number(mergeRequest["iid"]);

    if (!Number.isSafeInteger(iid) || iid <= 0) {
      return null;
    }

    const author: JSONObject = (mergeRequest["author"] as JSONObject) || {};
    const state: string = CodeHostText.readString(mergeRequest["state"]);
    const sourceProjectId: string = CodeHostText.readId(
      mergeRequest["source_project_id"],
    );
    const targetProjectId: string = CodeHostText.readId(
      mergeRequest["target_project_id"],
    );
    const diffRefs: CodeHostDiffRefs | null = GitLabApi.readDiffRefs(
      mergeRequest["diff_refs"],
    );

    return {
      ...(diffRefs ? { diffRefs } : {}),
      number: iid,
      title: CodeHostText.readString(mergeRequest["title"]),
      isOpen: state === "opened" || state === "locked",
      isMerged: state === "merged",
      isDraft:
        mergeRequest["draft"] === true ||
        mergeRequest["work_in_progress"] === true,
      htmlUrl: CodeHostText.readString(mergeRequest["web_url"]),
      authorLogin: CodeHostText.readString(author["username"]),
      authorId: CodeHostText.readId(author["id"]),
      headSha: CodeHostText.readString(mergeRequest["sha"]),
      headRefName: CodeHostText.readString(mergeRequest["source_branch"]),
      baseRefName: CodeHostText.readString(mergeRequest["target_branch"]),
      isFromFork:
        !sourceProjectId ||
        !targetProjectId ||
        sourceProjectId !== targetProjectId,
      changedFilesCount: GitLabApi.readChangesCount(
        mergeRequest["changes_count"],
      ),
      changedLineCount: 0,
      updatedAt: CodeHostText.readString(mergeRequest["updated_at"]),
    };
  }

  /*
   * A merge request diff's three commits, as GitLab answers them - each a
   * full commit SHA - or null for an answer that does not have all three:
   * nothing can be placed on a line of a diff not known.
   */
  public static readDiffRefs(raw: unknown): CodeHostDiffRefs | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const refs: JSONObject = raw as JSONObject;
    const baseSha: string = CodeHostText.readString(refs["base_sha"]);
    const startSha: string = CodeHostText.readString(refs["start_sha"]);
    const headSha: string = CodeHostText.readString(refs["head_sha"]);

    if (
      ![baseSha, startSha, headSha].every((sha: string): boolean => {
        return COMMIT_SHA.test(sha);
      })
    ) {
      return null;
    }

    return { baseSha, startSha, headSha };
  }

  /*
   * GitLab's count of a merge request's files: a text ("12"), or "1000+"
   * past what it counts - read as that many. 0 when it says nothing.
   */
  public static readChangesCount(raw: unknown): number {
    const text: string =
      typeof raw === "number" ? raw.toString() : CodeHostText.readString(raw);
    const digits: string = text.endsWith("+")
      ? text.substring(0, text.length - 1)
      : text;
    const count: number = Number(digits);

    return Number.isSafeInteger(count) && count > 0 ? count : 0;
  }

  // One file of a merge request's diff, as /diffs and /changes list it.
  public static readDiff(raw: unknown): CodeHostChangedFile | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const entry: JSONObject = raw as JSONObject;
    const oldPath: string = CodeHostText.readString(entry["old_path"]);
    const newPath: string = CodeHostText.readString(entry["new_path"]);
    const isDeleted: boolean = entry["deleted_file"] === true;
    const isNew: boolean = entry["new_file"] === true;
    const isRenamed: boolean =
      entry["renamed_file"] === true && !isNew && !isDeleted;
    const filename: string = isDeleted
      ? oldPath || newPath
      : newPath || oldPath;

    if (!filename) {
      return null;
    }

    const diff: string = CodeHostText.readString(entry["diff"]);
    let additions: number = 0;
    let deletions: number = 0;

    for (const line of diff.split("\n")) {
      if (line.startsWith("+")) {
        additions++;
      } else if (line.startsWith("-")) {
        deletions++;
      }
    }

    const trimmed: string = diff.endsWith("\n")
      ? diff.substring(0, diff.length - 1)
      : diff;

    return {
      filename,
      previousFilename: isRenamed && oldPath !== newPath ? oldPath : null,
      status: isNew
        ? "added"
        : isDeleted
          ? "removed"
          : isRenamed
            ? "renamed"
            : "modified",
      additions,
      deletions,
      patch: trimmed && entry["too_large"] !== true ? trimmed : null,
    };
  }

  /*
   * A note as GitLab answers it, with its address: GitLab gives none, and
   * its page is the merge request's, at #note_<id>.
   */
  public static readNote(
    raw: unknown,
    mergeRequestUrl: string,
  ): CodeHostComment {
    const id: number = Number(
      raw && typeof raw === "object" ? (raw as JSONObject)["id"] : undefined,
    );

    if (!Number.isSafeInteger(id) || id <= 0) {
      throw GitLabApi.badAnswer("the note it wrote");
    }

    return {
      commentId: id,
      htmlUrl: mergeRequestUrl
        ? `${CodeHostUrl.trimTrailingSlashes(mergeRequestUrl)}#note_${id}`
        : "",
    };
  }

  /*
   * A merge request's head pipeline, rolled up the way GitHub's check runs
   * are: none (or one that was skipped) -> NoCiConfigured, still going ->
   * Pending, failed or canceled -> Red, passed -> Green.
   */
  public static summarizePipeline(raw: unknown): CodeHostCiSummary {
    const status: string =
      raw && typeof raw === "object" && !Array.isArray(raw)
        ? CodeHostText.readString((raw as JSONObject)["status"]).toLowerCase()
        : "";

    const counts: FixPullRequestCiCheckRunCounts =
      !status || status === "skipped"
        ? { total: 0, completed: 0, failed: 0, pending: 0 }
        : PENDING_PIPELINE_STATUSES.includes(status)
          ? { total: 1, completed: 0, failed: 0, pending: 1 }
          : {
              total: 1,
              completed: 1,
              failed: FAILED_PIPELINE_STATUSES.includes(status) ? 1 : 0,
              pending: 0,
            };

    return {
      ...counts,
      conclusion: FixPullRequestCiStatusHelper.rollUpConclusion(counts),
    };
  }

  // A project as the API lists it, or null for an entry that is not one.
  public readRepository(raw: unknown): CodeHostRepository | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const project: JSONObject = raw as JSONObject;
    const namespace: JSONObject = (project["namespace"] as JSONObject) || {};
    const pathWithNamespace: string = CodeHostText.readString(
      project["path_with_namespace"],
    );
    const lastSlash: number = pathWithNamespace.lastIndexOf("/");
    const name: string =
      CodeHostText.readString(project["path"]) ||
      (lastSlash >= 0
        ? pathWithNamespace.substring(lastSlash + 1)
        : pathWithNamespace);
    const ownerPath: string =
      CodeHostText.readString(namespace["full_path"]) ||
      (lastSlash > 0 ? pathWithNamespace.substring(0, lastSlash) : "");

    if (!name || !ownerPath) {
      return null;
    }

    const webUrl: string =
      CodeHostText.readString(project["web_url"]) ||
      `${this.hostUrl}/${CodeHostUrl.encodePath(`${ownerPath}/${name}`)}`;

    return {
      id: CodeHostText.readId(project["id"]),
      name,
      ownerPath,
      fullName: pathWithNamespace || `${ownerPath}/${name}`,
      description: CodeHostText.readString(project["description"]) || null,
      defaultBranch:
        CodeHostText.readString(project["default_branch"]) || "main",
      webUrl,
      cloneUrl:
        CodeHostText.readString(project["http_url_to_repo"]) || `${webUrl}.git`,
      isPrivate: CodeHostText.readString(project["visibility"]) !== "public",
      /*
       * A Developer or more pushes to an unprotected branch. The project's
       * own permissions say which role the token has; a project they say
       * nothing of (the role comes from elsewhere) is taken as one it may
       * push to, and a push it may not make fails on the Runner, saying so.
       */
      canPush:
        project["archived"] !== true &&
        (GitLabApi.readAccessLevel(project["permissions"]) < 0 ||
          GitLabApi.readAccessLevel(project["permissions"]) >=
            DEVELOPER_ACCESS_LEVEL),
    };
  }

  /*
   * The token's role in a project, from its permissions: the higher of its
   * own and its group's - or -1 when they name neither.
   */
  public static readAccessLevel(raw: unknown): number {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return -1;
    }

    const permissions: JSONObject = raw as JSONObject;
    let level: number = -1;

    for (const key of ["project_access", "group_access"]) {
      const access: unknown = permissions[key];

      if (access && typeof access === "object" && !Array.isArray(access)) {
        const value: number = Number((access as JSONObject)["access_level"]);

        if (Number.isFinite(value) && value > level) {
          level = value;
        }
      }
    }

    return level;
  }

  // A project's API path, by id or by its URL-encoded path.
  public static projectPath(project: string): string {
    return `/projects/${encodeURIComponent(project)}`;
  }

  /*
   * The page_token of the Link header's next page, or null on the last
   * page. Read with indexOf: the header is the server's text.
   */
  public static readNextPageToken(linkHeader: string): string | null {
    for (const part of linkHeader.split(",")) {
      if (!part.includes('rel="next"')) {
        continue;
      }

      const start: number = part.indexOf("<");
      const end: number = part.indexOf(">", start + 1);

      if (start < 0 || end < 0) {
        return null;
      }

      try {
        return (
          new URL(part.substring(start + 1, end)).searchParams.get(
            "page_token",
          ) || null
        );
      } catch {
        return null;
      }
    }

    return null;
  }

  private static asObject(raw: unknown, what: string): JSONObject {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw GitLabApi.badAnswer(what);
    }

    return raw as JSONObject;
  }

  private static badAnswer(what: string): CodeHostHttpError {
    return new CodeHostHttpError({
      kind: CodeHostHttpErrorKind.BadResponse,
      message: `The server did not say ${what} as GitLab's API does. Check the server's address.`,
    });
  }
}
