import UserMiddleware from "../Middleware/UserAuthorization";
import AutoRemediationRoundRateLimit, {
  AutoRemediationRoundRateLimitBucket,
} from "../Middleware/AutoRemediationRoundRateLimit";
import CommonAPI from "./CommonAPI";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import AIRunService from "../Services/AIRunService";
import QueryHelper from "../Types/Database/QueryHelper";
import AIRunOutputReadFilter from "../Utils/AI/AIRunOutputReadFilter";
import CallerPermission from "../Utils/Permission/CallerPermission";
import CodeTaskAccess, {
  CODE_TASK_ASK_REFUSED_MESSAGE,
  CODE_TASK_NOT_FOUND_MESSAGE,
  CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE,
} from "../Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskContextBuilder from "../Utils/AI/CodeTask/CodeTaskContextBuilder";
import CodeTaskGate, {
  CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE,
  getRepositoryNotReachableMessage,
} from "../Utils/AI/CodeTask/CodeTaskGate";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostConnectionState,
  CodeHostConnectionSummary,
  CodeHostReader,
} from "../Utils/CodeRepository/CodeHost/CodeHostAccess";
import { CodeHostBranch } from "../Utils/CodeRepository/CodeHost/CodeHostTypes";
import CodeTaskPresenter from "../Utils/AI/CodeTask/CodeTaskPresenter";
import CodeTaskRepositoryList, {
  CodeRepositoryListPage,
  CodeRepositoryListRequest,
  CodeRepositoryListScope,
} from "../Utils/AI/CodeTask/CodeTaskRepositoryList";
import CodeTaskRuns from "../Utils/AI/CodeTask/CodeTaskRuns";
import CodeTaskStats from "../Utils/AI/CodeTask/CodeTaskStats";
import CodeTaskListQuery, {
  CodeTaskListScopeFacts,
} from "../Utils/AI/CodeTask/CodeTaskListQuery";
import SourceLocator, {
  MAX_FRAMES_LOCATED,
  SourceFrame,
  SourceLink,
} from "../Utils/CodeRepository/SourceLocator";
import CodeTaskThread, {
  CODE_TASK_TURN_SELECT,
} from "../Utils/AI/CodeTask/CodeTaskThread";
import CodeTaskFixRetry from "../Utils/AI/CodeTask/CodeTaskFixRetry";
import CodeTaskTryAgain from "../Utils/AI/CodeTask/CodeTaskTryAgain";
import logger from "../Utils/Logger";
import AIRun from "../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../Models/DatabaseModels/CodeRepository";
import AIRunType from "../../Types/AI/AIRunType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../Types/AI/CodeFixTaskType";
import {
  getGitHubTaskContext,
  getProductionReviewTaskContext,
  getReviewedPullRequest,
  GitHubTaskContext,
  ProductionReviewTaskContext,
  ReviewedPullRequest,
} from "../../Types/AI/CodeFixTaskContext";
import CodeRepositoryType from "../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewTrigger,
  ProductionReviewUtil,
} from "../../Types/CodeRepository/ProductionReview";
import ProductionReviewQueue from "../Utils/CodeRepository/ProductionReview/ProductionReviewQueue";
import ProductionReviewAsk, {
  getPullRequestNumberRefusedMessage,
} from "../Utils/CodeRepository/ProductionReview/ProductionReviewAsk";
import CodeRepositoryService from "../Services/CodeRepositoryService";
import {
  CODE_TASK_LIMITS,
  CodeRepositoryBranchesJSON,
  CodeRepositoryListGroup,
  CodeRepositoryListOrder,
  CodeRepositoryTaskStatsJSON,
  CodeTaskBlocker,
  CodeTaskBranchName,
  CodeTaskContextInput,
  CodeTaskContextInputUtil,
  CodeTaskContextItem,
  CodeTaskConversationJSON,
  CodeTaskEarlierTurnsJSON,
  CodeTaskListCountsJSON,
  CodeTaskListFilter,
  CodeTaskListKind,
  CodeTaskRepositoryConnectionJSON,
  CodeTaskRowRepositoryJSON,
  MAX_CODE_REPOSITORIES_PER_PAGE,
  MAX_CODE_TASKS_PER_REQUEST,
  MAX_EARLIER_TURNS_PER_READ,
  CodeTaskRepositoryJSON,
  CodeTaskState,
  CodeTaskSummaryJSON,
  CodeTaskTurnJSON,
  CodeTaskTurnProgressJSON,
} from "../../Types/AI/CodeTask";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import PositiveNumber from "../../Types/PositiveNumber";
import { CodeHost } from "../../Types/CodeRepository/CodeHost";
import { readCodeRepositorySearch } from "../../Types/CodeRepository/CodeRepositorySearch";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";

/*
 * CODE: the project's repositories, their tasks, and asking OneUptime AI to
 * work in them - the API behind the Dashboard's Code pages.
 *
 *   POST /code-task/repositories          a page of the repositories, at a
 *                                         glance: searched, in one of the
 *                                         two lists or both, by name or by
 *                                         activity - over every repository
 *                                         the caller may read (#10764), or
 *                                         only those a Fix with AI picker
 *                                         offers (#10921)
 *   POST /code-task/repositories-by-id    some repositories, at a glance,
 *                                         read by their ids
 *   POST /code-task/repository/:id        one repository, and whether AI can
 *                                         work in it for the caller
 *   POST /code-task/list                  a repository's tasks, newest first
 *                                         (or the tasks with no repository,
 *                                         or every task the caller may read)
 *   POST /code-task/branches/:id          a repository's branches, for the
 *                                         branch a task starts from
 *   POST /code-task/get/:taskId           a task's conversation: its first
 *                                         turn and its newest, and how many
 *                                         between them are not shown - and
 *                                         a turn not shown a link names
 *   POST /code-task/turns/:taskId         the turns not shown, a page at a
 *                                         time: those just before a turn
 *                                         the page shows (Show earlier
 *                                         turns)
 *   POST /code-task/progress/:taskId      how a turn AI is working on stands,
 *                                         and the steps it took since the
 *                                         page last read it
 *   POST /code-task/create                ask AI something in a repository
 *   POST /code-task/reply/:taskId         reply in a task: its next turn
 *   POST /code-task/retry/:taskId         ask a failed turn again - a
 *                                         request, or a fix OneUptime
 *                                         started - or start a turn waiting
 *                                         to be tried again by itself now
 *   POST /code-task/retry-many            ask the failed turns of several
 *                                         tasks again, each as its own page
 *                                         would (both limited per person,
 *                                         with every Try again)
 *   POST /code-task/summaries             several tasks at a glance, by id
 *                                         (an insight's fix task)
 *   POST /code-task/stop/:taskId          stop the turn in progress
 *   POST /code-task/review-again/:taskId  review a pull request against
 *                                         production again, now
 *   POST /code-task/review-pull-request/:id
 *                                         review one of a repository's pull
 *                                         requests against production, now,
 *                                         by its number (any host's)
 *   POST /code-task/source-links          where running code's files live in
 *                                         the repositories, with links
 *
 * Every route acts as a signed-in person (a project API key is refused) in
 * the project of the request. Who may read and who may ask is the
 * repository's to decide (CodeTaskAccess); whether AI may work at all -
 * the plan, the project's AI switch, credits, limits, a Runner - is
 * CodeTaskGate's, asked again by every route that starts work. A task about
 * a private incident or alert - the fix pull request of its investigation,
 * a Code task asked from one of its fixes - is besides read only by those
 * who see that record, in every list, count, search and page here
 * (AIRunOutputReadFilter, #9165).
 */

export const CODE_TASK_STOP_REFUSED_MESSAGE: string =
  "Stopping AI takes permission to edit this task's repository - ask a Project Admin for it.";

export const CODE_TASK_REVIEW_AGAIN_REFUSED_MESSAGE: string =
  "Reviewing a pull request again takes permission to edit its repository - ask a Project Admin for it.";

export const CODE_TASK_REVIEW_PULL_REQUEST_REFUSED_MESSAGE: string =
  "Asking for a production review takes permission to edit the repository - ask a Project Admin for it.";

export const CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE: string =
  "Only a pull request's production review can be reviewed again.";

// Which of a repository's tasks a list reads (Types/AI/CodeTask).
export { CodeTaskListKind };

export const CODE_TASK_BRANCHES_UNREADABLE_MESSAGE: string =
  "OneUptime could not read this repository's branches from its Git server. Try again in a moment.";

export const CODE_TASK_BRANCH_NOT_FOUND_MESSAGE: string =
  "That branch is not in the repository any more. Pick another branch.";

/*
 * A repository whose branches OneUptime does not read: its Git server is on
 * a network OneUptime's server does not reach. A task starts from its main
 * branch, or from a branch typed in by name, which the Runner checks.
 */
export const CODE_TASK_BRANCHES_NOT_READ_MESSAGE: string =
  "OneUptime does not read this repository's branches: its Git server is on a network only your Runner reaches. A task starts from its main branch.";

const DEFAULT_PAGE_SIZE: number = 20;
const MAX_PAGE_SIZE: number = 50;

// What a route of Code's pages answers, for the caller in the project.
type CodeTaskRouteHandler = (
  req: ExpressRequest,
  props: DatabaseCommonInteractionProps,
  projectId: ObjectID,
) => Promise<JSONObject>;

export default class CodeTaskAPI {
  public router!: ExpressRouter;

  public constructor() {
    this.router = Express.getRouter();
    this.initRoutes();
  }

  public getRouter(): ExpressRouter {
    return this.router;
  }

  /*
   * A route that reads (read), or one that sets OneUptime AI to work in a
   * repository or stops it (change): a change is refused while the server
   * has Code switched off (#9489), and a read is not.
   */
  private initRoutes(): void {
    this.read("/code-task/repositories", this.listRepositories);
    this.read("/code-task/repositories-by-id", this.getRepositoriesById);
    this.read("/code-task/repository/:repositoryId", this.getRepository);
    this.read("/code-task/list", this.listTasks);
    this.read("/code-task/branches/:repositoryId", this.listBranches);
    this.read("/code-task/get/:taskId", this.getTask);
    this.read("/code-task/turns/:taskId", this.getEarlierTurns);
    this.read("/code-task/progress/:taskId", this.getTurnProgress);
    this.change("/code-task/create", this.createTask);
    this.change("/code-task/reply/:taskId", this.replyToTask);
    this.change("/code-task/retry/:taskId", this.retryTask, {
      isTryAgain: true,
    });
    this.change("/code-task/retry-many", this.retryTasks, {
      isTryAgain: true,
    });
    this.read("/code-task/summaries", this.summarizeTasks);
    this.change("/code-task/stop/:taskId", this.stopTask);
    this.change("/code-task/review-again/:taskId", this.reviewAgain);
    this.change(
      "/code-task/review-pull-request/:repositoryId",
      this.reviewPullRequest,
    );
    this.read("/code-task/source-links", this.getSourceLinks);
  }

  /*
   * Where the files of running code live in the project's repositories:
   * for each frame (a file and a line, as a profile or a stack trace names
   * it), the repository and path that hold it, and a link to the line -
   * only in repositories the caller may read and the GitHub App can reach
   * (SourceLocator). Frames no repository holds for certain get no link.
   * Body: { frames: [{ fileName, lineNumber }] }.
   */
  private async getSourceLinks(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const rawFrames: unknown = body["frames"];

    if (!Array.isArray(rawFrames)) {
      throw new BadDataException(
        "Send the frames to find as a list, each with its file name and line number.",
      );
    }

    const frames: Array<SourceFrame> = [];

    for (const raw of rawFrames.slice(0, MAX_FRAMES_LOCATED)) {
      if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
        continue;
      }

      const frame: JSONObject = raw as JSONObject;
      const fileName: unknown = frame["fileName"];

      if (
        typeof fileName !== "string" ||
        fileName.length === 0 ||
        fileName.length > 1000
      ) {
        continue;
      }

      const lineNumber: number = Number(frame["lineNumber"]);

      frames.push({
        fileName,
        lineNumber:
          Number.isFinite(lineNumber) && lineNumber > 0
            ? Math.floor(lineNumber)
            : 0,
      });
    }

    const rawCommitSha: unknown = body["commitSha"];
    const commitSha: string | undefined =
      typeof rawCommitSha === "string" &&
      rawCommitSha.trim().length > 0 &&
      rawCommitSha.trim().length <= 64
        ? rawCommitSha.trim()
        : undefined;

    const links: Array<SourceLink> =
      frames.length > 0
        ? await SourceLocator.locate({
            projectId,
            props,
            frames,
            ...(commitSha ? { commitSha } : {}),
          })
        : [];

    return {
      links: links as unknown as Array<JSONObject>,
    };
  }

  private read(path: string, handler: CodeTaskRouteHandler): void {
    this.router.post(
      path,
      UserMiddleware.getUserMiddleware,
      this.answerWith(handler),
    );
  }

  /*
   * `isTryAgain`: Try again and Retry selected, which set OneUptime AI to
   * work again on what failed, count against the person's presses of every
   * Try again, an AI fix's included (AutoRemediationRoundRateLimit: 30 in
   * 15 minutes, #6525) - one press of Retry selected is one, however many
   * tasks it picked. Right behind the signed-in user, so a flood is refused
   * before anything is read.
   */
  private change(
    path: string,
    handler: CodeTaskRouteHandler,
    options: { isTryAgain?: boolean | undefined } = {},
  ): void {
    this.router.post(
      path,
      UserMiddleware.getUserMiddleware,
      ...(options.isTryAgain
        ? [
            AutoRemediationRoundRateLimit.getMiddleware(
              AutoRemediationRoundRateLimitBucket.TryAgain,
            ),
          ]
        : []),
      ServerProductRoutes.refuseWhileOff(ProductKey.Code),
      this.answerWith(handler),
    );
  }

  // A route's handler, for a signed-in member of the project of the request.
  private answerWith(
    handler: CodeTaskRouteHandler,
  ): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    return async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const props: DatabaseCommonInteractionProps =
          await CommonAPI.getDatabaseCommonInteractionProps(req);

        const projectId: ObjectID =
          CommonAPI.assertAuthenticatedProjectMember(props);

        const result: JSONObject = await handler.call(
          this,
          req,
          props,
          projectId,
        );

        Response.sendJsonObjectResponse(req, res, result);
      } catch (err) {
        next(err);
      }
    };
  }

  /*
   * A page of the repositories the caller may read, at a glance - however
   * many the project has (#10764): searched, in one of Code's two lists or
   * both, by name or by activity, over every repository of the caller's
   * (CodeTaskRepositoryList). Body (all optional): { search, group
   * (CodeRepositoryListGroup), order (CodeRepositoryListOrder, by name
   * unless said), skip, limit (at most MAX_CODE_REPOSITORIES_PER_PAGE, and
   * that many unless said), askableOnly, codeReadableOnly }. Answers the
   * page, how many the search finds in the list asked for (count), what is
   * true of all the caller's repositories (facts), how many of each list the
   * search finds (matches) and how many tasks have no repository.
   *
   * askableOnly (true) holds the read to the repositories the caller may ask
   * OneUptime AI to work in, and codeReadableOnly (true) to those whose code
   * OneUptime reads: what a Fix with AI picker offers (#10921). The page,
   * the count, the facts and the matches then describe only those.
   */
  private async listRepositories(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const request: CodeRepositoryListRequest = {
      ...CodeTaskAPI.readRepositoryListScope(body),
      search: readCodeRepositorySearch(body["search"]),
      group: CodeTaskAPI.readRepositoryListGroup(body["group"]),
      order:
        body["order"] === CodeRepositoryListOrder.Activity
          ? CodeRepositoryListOrder.Activity
          : CodeRepositoryListOrder.Name,
      skip: CodeTaskAPI.readNumber(body["skip"], {
        defaultValue: 0,
        min: 0,
        max: Number.MAX_SAFE_INTEGER,
      }),
      limit: CodeTaskAPI.readNumber(body["limit"], {
        defaultValue: MAX_CODE_REPOSITORIES_PER_PAGE,
        min: 1,
        max: MAX_CODE_REPOSITORIES_PER_PAGE,
      }),
    };

    const mayReadTasksWithoutRepository: boolean =
      CodeTaskAccess.mayReadTasksWithoutRepository(props);

    const [list, tasksWithoutRepository]: [CodeRepositoryListPage, number] =
      await Promise.all([
        CodeTaskRepositoryList.read({ props, projectId, request }),
        mayReadTasksWithoutRepository
          ? CodeTaskStats.countTasksWithoutRepository({
              projectId,
              reader: props,
            })
          : Promise.resolve(0),
      ]);

    return {
      repositories: (await CodeTaskAPI.toRepositoryListItems({
        projectId,
        props,
        repositories: list.repositories,
        connections: list.connections,
      })) as unknown as Array<JSONObject>,
      count: list.count,
      facts: list.facts as unknown as JSONObject,
      matches: list.matches as unknown as JSONObject,
      tasksWithoutRepositoryCount: tasksWithoutRepository,
    };
  }

  /*
   * The repositories among some ids the caller may read, at a glance, read
   * by their ids - what a page holds (the repository the request box picked
   * last, a picker's value) named however far past any first page it is
   * (#10764). An id of another project, of no repository, or of one the
   * caller may not read is left out, as a repository that is not there -
   * and so is one the read is not held to (askableOnly, codeReadableOnly:
   * as POST /code-task/repositories reads them). Body: { repositoryIds:
   * Array<string> (at most MAX_CODE_TASKS_PER_REQUEST), askableOnly?,
   * codeReadableOnly? }.
   */
  private async getRepositoriesById(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};

    if (!Array.isArray(body["repositoryIds"])) {
      throw new BadDataException(
        "Send the repositories to read as a list of their ids.",
      );
    }

    const ids: Array<ObjectID> = CodeTaskAPI.readIds(body["repositoryIds"]);

    if (ids.length === 0) {
      return { repositories: [] };
    }

    const readable: Array<CodeRepository> =
      await CodeTaskAccess.listReadableRepositoriesByIds({
        props,
        projectId,
        repositoryIds: ids,
      });

    const connections: Map<string, CodeHostConnectionSummary> =
      await CodeHostAccess.getConnectionSummaries({
        projectId,
        repositoryIds: readable.map((repository: CodeRepository): ObjectID => {
          return repository.id!;
        }),
      });

    const repositories: Array<CodeRepository> =
      await CodeTaskRepositoryList.keepHeldTo({
        props,
        projectId,
        repositories: readable,
        summaries: connections,
        scope: CodeTaskAPI.readRepositoryListScope(body),
      });

    return {
      repositories: (await CodeTaskAPI.toRepositoryListItems({
        projectId,
        props,
        repositories,
        connections,
      })) as unknown as Array<JSONObject>,
    };
  }

  /*
   * What a body holds a read of repositories to (CodeRepositoryListScope):
   * each only when it says true, so a body that names neither reads every
   * repository the caller may read, as before.
   */
  private static readRepositoryListScope(
    body: JSONObject,
  ): CodeRepositoryListScope {
    return {
      ...(body["askableOnly"] === true ? { askableOnly: true } : {}),
      ...(body["codeReadableOnly"] === true ? { codeReadableOnly: true } : {}),
    };
  }

  // One of Code's two lists, as a body names it: null for both.
  private static readRepositoryListGroup(
    raw: unknown,
  ): CodeRepositoryListGroup | null {
    return (Object.values(CodeRepositoryListGroup) as Array<unknown>).includes(
      raw,
    )
      ? (raw as CodeRepositoryListGroup)
      : null;
  }

  /*
   * Repositories as a list draws them - what each is, how it connects and
   * its tasks at a glance - in the order given.
   */
  private static async toRepositoryListItems(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    repositories: Array<CodeRepository>;
    connections: Map<string, CodeHostConnectionSummary>;
  }): Promise<Array<JSONObject>> {
    if (data.repositories.length === 0) {
      return [];
    }

    const [stats, connectionUse]: [
      Map<string, CodeRepositoryTaskStatsJSON>,
      Map<string, number>,
    ] = await Promise.all([
      CodeTaskStats.getRepositoryStats({
        projectId: data.projectId,
        repositoryIds: data.repositories.map(
          (repository: CodeRepository): ObjectID => {
            return repository.id!;
          },
        ),
        reader: data.props,
      }),
      CodeTaskAPI.countConnectionUse({
        projectId: data.projectId,
        connections: data.connections,
      }),
    ]);

    return data.repositories.map((repository: CodeRepository): JSONObject => {
      return {
        ...CodeTaskAPI.toRepositoryJSON(
          repository,
          data.connections.get(repository.id!.toString()),
          connectionUse,
        ),
        stats: (stats.get(repository.id!.toString()) ||
          CodeTaskStats.empty()) as unknown as JSONObject,
      } as unknown as JSONObject;
    });
  }

  /*
   * One repository: what it is, its tasks at a glance, and whether the
   * caller can ask AI to work in it now - or the one thing to fix first.
   */
  private async getRepository(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const repositoryId: ObjectID = CodeTaskAPI.readId(
      req.params["repositoryId"],
      "repository",
    );

    const repository: CodeRepository =
      await CodeTaskAccess.getReadableRepository({
        props,
        projectId,
        repositoryId,
      });

    const canAsk: boolean = await CodeTaskAccess.canAskInRepository({
      props,
      projectId,
      repositoryId,
    });

    const [blocker, stats, connections]: [
      CodeTaskBlocker | null,
      Map<string, CodeRepositoryTaskStatsJSON>,
      Map<string, CodeHostConnectionSummary>,
    ] = await Promise.all([
      CodeTaskGate.getBlocker({ props, projectId, repository, canAsk }),
      CodeTaskStats.getRepositoryStats({
        projectId,
        repositoryIds: [repositoryId],
        reader: props,
      }),
      CodeHostAccess.getConnectionSummaries({
        projectId,
        repositoryIds: [repositoryId],
      }),
    ]);

    const connectionUse: Map<string, number> =
      await CodeTaskAPI.countConnectionUse({ projectId, connections });

    return {
      repository: CodeTaskAPI.toRepositoryJSON(
        repository,
        connections.get(repositoryId.toString()),
        connectionUse,
      ) as unknown as JSONObject,
      stats: (stats.get(repositoryId.toString()) ||
        CodeTaskStats.empty()) as unknown as JSONObject,
      canAsk: canAsk,
      blocker: blocker as unknown as JSONObject,
    };
  }

  /*
   * A repository's tasks, newest first; or, with `withoutRepository`, the
   * tasks that have none.
   */
  private async listTasks(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const withoutRepository: boolean = body["withoutRepository"] === true;
    const allRepositories: boolean = body["allRepositories"] === true;

    const limit: number = CodeTaskAPI.readNumber(body["limit"], {
      defaultValue: DEFAULT_PAGE_SIZE,
      min: 1,
      max: MAX_PAGE_SIZE,
    });
    const skip: number = CodeTaskAPI.readNumber(body["skip"], {
      defaultValue: 0,
      min: 0,
      max: 100000,
    });

    let codeRepositoryQuery: unknown = QueryHelper.isNull();
    // The same scope, for the filters' and search's SQL (CodeTaskListQuery).
    let scopeRepositoryIds: Array<ObjectID> = [];
    let scopeIncludesNoRepository: boolean = true;

    if (allRepositories) {
      /*
       * Code's first page: every task in a repository the caller may read -
       * labels and all, as each repository's own list - and, for those who
       * may read AI runs, the tasks that have no repository. Every
       * repository the caller may read, however many (#10764): this read
       * the first 500 by name, so a task in a repository past them was left
       * out of the list, its counts and its search. The ids go to the
       * database as one array, whatever their number.
       */
      const repositoryIds: Array<ObjectID> =
        await CodeTaskAccess.readReadableRepositoryIds({ props, projectId });

      scopeRepositoryIds = repositoryIds;

      if (CodeTaskAccess.mayReadTasksWithoutRepository(props)) {
        codeRepositoryQuery = QueryHelper.anyOfIds(repositoryIds, {
          orNull: true,
        });
      } else if (repositoryIds.length > 0) {
        codeRepositoryQuery = QueryHelper.anyOfIds(repositoryIds);
        scopeIncludesNoRepository = false;
      } else {
        return { tasks: [], totalCount: 0, skip, limit };
      }
    } else if (withoutRepository) {
      if (!CodeTaskAccess.mayReadTasksWithoutRepository(props)) {
        throw new NotFoundException(CODE_TASK_NOT_FOUND_MESSAGE);
      }
    } else {
      const repositoryId: ObjectID = CodeTaskAPI.readId(
        body["repositoryId"],
        "repository",
      );

      await CodeTaskAccess.getReadableRepository({
        props,
        projectId,
        repositoryId,
      });

      codeRepositoryQuery = repositoryId;
      scopeRepositoryIds = [repositoryId];
      scopeIncludesNoRepository = false;
    }

    const isProductionReviews: boolean =
      body["kind"] === CodeTaskListKind.ProductionReviews;

    /*
     * Read as OneUptime, kept to the caller's tasks: their repositories,
     * and no task about a private incident or alert they do not see
     * (AIRunOutputReadFilter, #9165).
     */
    const query: JSONObject = AIRunOutputReadFilter.applyToRunRow(
      {
        projectId: projectId,
        runType: AIRunType.CodeFix,
        codeTaskId: QueryHelper.isNull(),
        codeRepositoryId: codeRepositoryQuery,
        /*
         * A repository's pull requests' production reviews have a page of
         * their own: one task per pull request, which would otherwise bury
         * the work people asked for.
         */
        codeFixTaskType: isProductionReviews
          ? CodeFixTaskType.GitHubPullRequestProductionReview
          : QueryHelper.notInOrNull(
              CodeFixTaskTypeHelper.getServerRunTaskTypes(),
            ),
      } as unknown as JSONObject,
      props,
    );

    /*
     * A filter (in progress, failed, ...) or a search reads the page through
     * CodeTaskListQuery, which reads each task's latest turn and pull
     * requests; with `withCounts`, the list's tabs are told how many tasks
     * each filter shows (of the search, when there is one).
     */
    const filter: CodeTaskListFilter = CodeTaskListQuery.readFilter(
      body["filter"],
    );
    const search: string = CodeTaskListQuery.readSearch(body["search"]);
    const scope: CodeTaskListScopeFacts = {
      projectId,
      reader: props,
      repositoryIds: scopeRepositoryIds,
      includeWithoutRepository: scopeIncludesNoRepository,
      isProductionReviews,
      search,
    };
    const isFiltered: boolean =
      filter !== CodeTaskListFilter.All || Boolean(search);

    const counts: CodeTaskListCountsJSON | null =
      body["withCounts"] === true || isFiltered
        ? await CodeTaskListQuery.readCounts(scope)
        : null;

    let tasks: Array<AIRun> = [];
    let totalCount: number = 0;

    if (isFiltered) {
      const ids: Array<string> = await CodeTaskListQuery.readPage({
        ...scope,
        filter,
        limit,
        skip,
      });

      tasks = await CodeTaskAPI.readTasksInOrder(projectId, ids);
      totalCount = counts ? counts[filter] : tasks.length;
    } else {
      const [page, count]: [Array<AIRun>, PositiveNumber] = await Promise.all([
        AIRunService.findBy({
          query: query as never,
          select: CODE_TASK_TURN_SELECT,
          sort: { createdAt: SortOrder.Descending },
          limit,
          skip,
          props: { isRoot: true },
        }),
        AIRunService.countBy({
          query: query as never,
          props: { isRoot: true },
        }),
      ]);

      tasks = page;
      totalCount = count.toNumber();
    }

    const summaries: Array<CodeTaskSummaryJSON> =
      await CodeTaskPresenter.summarize({ projectId, tasks, props });

    /*
     * Try again, and a box for Retry selected, on the failed and stopped
     * tasks the reader may ask again now - per repository, on a list
     * across them too (#6508).
     */
    await CodeTaskTryAgain.markWhoMayTryAgain({
      projectId,
      props,
      summaries,
    });

    // A list across repositories says which repository each row is in.
    if (allRepositories) {
      await CodeTaskAPI.nameRowRepositories({ projectId, props, summaries });
    }

    /*
     * "totalCount": the name this answer has always had (CodeApi.listTasks
     * reads it). It was chosen while HTTPResponse took any body holding
     * count, skip and limit for a list envelope and looked for rows under
     * "data"; it takes only a real envelope for one now (issue #7794).
     */
    return {
      tasks: summaries as unknown as Array<JSONObject>,
      totalCount,
      skip,
      limit,
      ...(counts ? { counts: counts as unknown as JSONObject } : {}),
    };
  }

  /*
   * Each row's repository - its name and host - read by the ids of the
   * repositories the page's tasks are in (#10764): Code's first page named
   * them from its list of the first 500, so a task in a repository past
   * them had no name on its row. Every task listed is in a repository the
   * reader may read (or none), so the reader's own read finds each.
   */
  private static async nameRowRepositories(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    summaries: Array<CodeTaskSummaryJSON>;
  }): Promise<void> {
    const repositoryIds: Array<string> = data.summaries
      .map((summary: CodeTaskSummaryJSON): string => {
        return summary.codeRepositoryId || "";
      })
      .filter((id: string): boolean => {
        return Boolean(id);
      });

    if (repositoryIds.length === 0) {
      return;
    }

    const repositories: Array<CodeRepository> =
      await CodeTaskAccess.listReadableRepositoriesByIds({
        props: data.props,
        projectId: data.projectId,
        repositoryIds,
        select: { _id: true, name: true, repositoryHostedAt: true },
      });

    const connections: Map<string, CodeHostConnectionSummary> =
      await CodeHostAccess.getConnectionSummaries({
        projectId: data.projectId,
        repositoryIds: repositories.map(
          (repository: CodeRepository): ObjectID => {
            return repository.id!;
          },
        ),
      });

    const byId: Map<string, CodeTaskRowRepositoryJSON> = new Map();

    for (const repository of repositories) {
      const id: string = repository.id!.toString();
      const row: CodeTaskRowRepositoryJSON = {
        name: repository.name || "",
        provider: CodeHost.readType(repository.repositoryHostedAt),
      };
      const hostProduct: string | null | undefined =
        connections.get(id)?.hostProduct;

      if (hostProduct) {
        row.hostProduct = hostProduct;
      }

      byId.set(id.toLowerCase(), row);
    }

    for (const summary of data.summaries) {
      const row: CodeTaskRowRepositoryJSON | undefined =
        summary.codeRepositoryId
          ? byId.get(summary.codeRepositoryId.toLowerCase())
          : undefined;

      if (row) {
        summary.repository = row;
      }
    }
  }

  // The tasks by id, in the order given: a filtered page's rows.
  private static async readTasksInOrder(
    projectId: ObjectID,
    ids: Array<string>,
  ): Promise<Array<AIRun>> {
    if (ids.length === 0) {
      return [];
    }

    const rows: Array<AIRun> = await AIRunService.findBy({
      query: {
        _id: QueryHelper.any(
          ids.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        ),
        projectId: projectId,
        runType: AIRunType.CodeFix,
      } as never,
      select: CODE_TASK_TURN_SELECT,
      limit: ids.length,
      skip: 0,
      props: { isRoot: true },
    });

    const byId: Map<string, AIRun> = new Map<string, AIRun>();

    for (const row of rows) {
      byId.set(row.id!.toString().toLowerCase(), row);
    }

    return ids
      .map((id: string): AIRun | undefined => {
        return byId.get(id.toLowerCase());
      })
      .filter((row: AIRun | undefined): row is AIRun => {
        return Boolean(row);
      });
  }

  /*
   * Several tasks at a glance, by id - what a page that shows a task beside
   * something else reads (an insight's Fix Task card, its status). Only the
   * tasks the caller may read are answered; any other id, of another
   * project or of no task, is left out, as a task that is not there.
   * Body: { taskIds: Array<string> } (at most MAX_CODE_TASKS_PER_REQUEST).
   */
  private async summarizeTasks(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const ids: Array<ObjectID> = CodeTaskAPI.readIds(body["taskIds"]);

    if (ids.length === 0) {
      return { tasks: [] };
    }

    // None about a private incident or alert the caller does not see.
    const rows: Array<AIRun> = await AIRunService.findBy({
      query: AIRunOutputReadFilter.applyToRunRow(
        {
          _id: QueryHelper.any(ids),
          projectId: projectId,
          runType: AIRunType.CodeFix,
          codeTaskId: QueryHelper.isNull(),
        },
        props,
      ) as never,
      select: CODE_TASK_TURN_SELECT,
      limit: ids.length,
      skip: 0,
      props: { isRoot: true },
    });

    /*
     * The repositories these tasks are in, read by their ids as the caller:
     * a task is theirs to read when its repository is (#10764) - not when
     * its repository is among the project's first 500 by name, which left
     * an insight's fix task in a repository past them unread.
     */
    const readableRepositoryIds: Set<string> = new Set<string>(
      (
        await CodeTaskAccess.listReadableRepositoriesByIds({
          props,
          projectId,
          repositoryIds: rows
            .map((task: AIRun): string => {
              return task.codeRepositoryId?.toString() || "";
            })
            .filter((id: string): boolean => {
              return Boolean(id);
            }),
          select: { _id: true },
        })
      ).map((repository: CodeRepository): string => {
        return repository.id!.toString().toLowerCase();
      }),
    );
    const mayReadWithoutRepository: boolean =
      CodeTaskAccess.mayReadTasksWithoutRepository(props);

    const readable: Array<AIRun> = rows.filter((task: AIRun): boolean => {
      return task.codeRepositoryId
        ? readableRepositoryIds.has(
            task.codeRepositoryId.toString().toLowerCase(),
          )
        : mayReadWithoutRepository;
    });

    const summaries: Array<CodeTaskSummaryJSON> =
      await CodeTaskPresenter.summarize({ projectId, tasks: readable, props });

    // An insight's fix task offers Try again as a list's row does.
    await CodeTaskTryAgain.markWhoMayTryAgain({
      projectId,
      props,
      summaries,
    });

    return { tasks: summaries as unknown as Array<JSONObject> };
  }

  /*
   * Ask the failed or stopped turns of several tasks again at once - a
   * list's "Retry selected". Each task is asked as its own Try again is,
   * with the same checks; one that cannot be (another repository's gate,
   * a recipe only its page can ask again) is said, and the rest go on.
   * Body: { taskIds: Array<string> } (at most MAX_CODE_TASKS_PER_REQUEST).
   */
  private async retryTasks(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const ids: Array<ObjectID> = CodeTaskAPI.readIds(body["taskIds"]);

    if (ids.length === 0) {
      throw new BadDataException("Pick the tasks to try again.");
    }

    let retried: number = 0;
    const failed: Array<JSONObject> = [];

    for (const taskId of ids) {
      try {
        // Read as its own /retry/:taskId reads it: only its id.
        const task: AIRun = await this.getTaskTheCallerMayContinue(
          {
            params: { taskId: taskId.toString() },
          } as unknown as ExpressRequest,
          props,
          projectId,
        );

        await CodeTaskRuns.retry({
          projectId,
          userId: props.userId!,
          task,
        });

        retried++;
      } catch (error) {
        failed.push({
          taskId: taskId.toString(),
          message:
            error instanceof Error && error.message
              ? error.message
              : "This task could not be tried again.",
        });
      }
    }

    return { retried, failed };
  }

  /*
   * Task ids from a body: distinct, valid, at most MAX_CODE_TASKS_PER_REQUEST
   * - read from a bounded start of the list, so a long one costs nothing.
   */
  private static readIds(raw: unknown): Array<ObjectID> {
    if (!Array.isArray(raw)) {
      throw new BadDataException(
        "Send the tasks to read as a list of their ids.",
      );
    }

    const seen: Set<string> = new Set<string>();
    const ids: Array<ObjectID> = [];

    for (const value of raw.slice(0, MAX_CODE_TASKS_PER_REQUEST * 4)) {
      if (ids.length >= MAX_CODE_TASKS_PER_REQUEST) {
        break;
      }

      if (typeof value !== "string" || !ObjectID.isValidUUID(value)) {
        continue;
      }

      const key: string = value.toLowerCase();

      if (!seen.has(key)) {
        seen.add(key);
        ids.push(new ObjectID(value));
      }
    }

    return ids;
  }

  /*
   * A repository's branches, for the person picking the branch a task
   * starts from: its main branch first, then the branches its Git server
   * lists - or, with `search`, those whose names start with it. Only for
   * those who may ask AI in the repository, and only where OneUptime
   * reaches it (CodeHostAccess): through the GitHub App, or its connection.
   * Body: { search?: string }.
   */
  private async listBranches(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const repositoryId: ObjectID = CodeTaskAPI.readId(
      req.params["repositoryId"],
      "repository",
    );

    const repository: CodeRepository =
      await CodeTaskAccess.getReadableRepository({
        props,
        projectId,
        repositoryId,
      });

    if (
      !(await CodeTaskAccess.canAskInRepository({
        props,
        projectId,
        repositoryId,
      }))
    ) {
      throw new NotAuthorizedException(CODE_TASK_ASK_REFUSED_MESSAGE);
    }

    const search: string = CodeTaskAPI.readBranchSearch(
      ((req.body as JSONObject) || {})["search"],
    );

    const reader: CodeHostReader = await CodeTaskAPI.getReachableReader({
      projectId,
      repositoryId,
    });

    if (!reader.canListBranches) {
      throw new BadDataException(CODE_TASK_BRANCHES_NOT_READ_MESSAGE);
    }

    let listed: { names: Array<string>; isComplete: boolean };

    try {
      listed = await reader.listBranchNames({
        search,
        limit: CODE_TASK_LIMITS.maxListedBranches,
      });
    } catch (error) {
      logger.error(error);
      throw new BadDataException(CODE_TASK_BRANCHES_UNREADABLE_MESSAGE);
    }

    const defaultBranch: string = repository.mainBranchName || "";

    /*
     * The main branch first - where a task starts unless the person picks
     * another - when it is one of the branches asked for. A search that the
     * main branch's name starts with lists it too.
     */
    const branches: Array<string> = listed.names.filter(
      (name: string): boolean => {
        return name !== defaultBranch && CodeTaskBranchName.isValid(name);
      },
    );

    if (defaultBranch && (!search || defaultBranch.startsWith(search))) {
      branches.unshift(defaultBranch);
    }

    const answer: CodeRepositoryBranchesJSON = {
      branches,
      defaultBranch,
      isComplete: listed.isComplete,
    };

    return answer as unknown as JSONObject;
  }

  /*
   * A task's conversation, and what the caller may do in it. Body: { turn }
   * - optional, the turn a link names (the Log page's ?turn=): sent back
   * as linkedTurn, with its place in the task, when it is one of the
   * task's turns the conversation does not show.
   */
  private async getTask(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const { task, repository } = await this.getReadableTask(
      req,
      props,
      projectId,
    );

    const body: JSONObject = (req.body as JSONObject) || {};
    const linkedTurnId: ObjectID | undefined = CodeTaskAPI.readOptionalId(
      body["turn"],
      "turn",
    );

    const canAsk: boolean = repository
      ? await CodeTaskAccess.canAskInRepository({
          props,
          projectId,
          repositoryId: repository.id!,
        })
      : false;

    const [conversation, blocker, connections]: [
      CodeTaskConversationJSON,
      CodeTaskBlocker | null,
      Map<string, CodeHostConnectionSummary>,
    ] = await Promise.all([
      /*
       * The diff is the repository's code: shown to the people who may ask
       * AI to change it, and read-only members see which files changed.
       */
      CodeTaskPresenter.getConversation({
        projectId,
        task,
        canSeeChanges: canAsk,
        props,
        linkedTurnId,
      }),
      repository
        ? CodeTaskGate.getBlocker({ props, projectId, repository, canAsk })
        : Promise.resolve(null),
      repository
        ? CodeHostAccess.getConnectionSummaries({
            projectId,
            repositoryIds: [repository.id!],
          })
        : Promise.resolve(new Map<string, CodeHostConnectionSummary>()),
    ]);

    /*
     * A fix OneUptime started whose latest turn failed or was stopped, for
     * a reader who could ask it again: why it is not, when it may already
     * have written - said where Try again would be (#6509).
     */
    const tryAgainRefusal: string | null =
      canAsk && !blocker
        ? await CodeTaskAPI.getTryAgainRefusal({
            task,
            turns: conversation.turns,
          })
        : null;

    return {
      task: conversation.task as unknown as JSONObject,
      turns: conversation.turns as unknown as Array<JSONObject>,
      ...(tryAgainRefusal ? { tryAgainRefusal } : {}),
      /*
       * A task with more turns than its conversation shows: how many are not
       * shown, between its first turn and the newest.
       */
      ...(conversation.turnsNotShown
        ? {
            turnsNotShown: conversation.turnsNotShown as unknown as JSONObject,
          }
        : {}),
      // The turn not shown a link names, when it is one of the task's.
      ...(conversation.linkedTurn
        ? {
            linkedTurn: conversation.linkedTurn as unknown as JSONObject,
          }
        : {}),
      repository: repository
        ? (CodeTaskAPI.toRepositoryJSON(
            repository,
            connections.get(repository.id!.toString()),
          ) as unknown as JSONObject)
        : null,
      canAsk: canAsk,
      canSeeChanges: canAsk,
      // The verbatim log holds source code: project owners and admins.
      canReadLogContent: CallerPermission.holdsAnyOf(props, [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
      ]),
      blocker: blocker as unknown as JSONObject,
    };
  }

  /*
   * Turns a long task's page does not show, a page at a time (Show earlier
   * turns, #7128): the turns just before `before` - one of the task's
   * replies, the oldest the page has - oldest first, at most
   * MAX_EARLIER_TURNS_PER_READ, with the place of the first in the task.
   * Read as the conversation is: by those who may read the task, the diff
   * only for those who may ask AI to change the code. Body: { before,
   * limit? }.
   */
  private async getEarlierTurns(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const { task, repository } = await this.getReadableTask(
      req,
      props,
      projectId,
    );

    const body: JSONObject = (req.body as JSONObject) || {};
    const beforeRunId: ObjectID = CodeTaskAPI.readId(body["before"], "turn");
    const limit: number = CodeTaskAPI.readNumber(body["limit"], {
      defaultValue: MAX_EARLIER_TURNS_PER_READ,
      min: 1,
      max: MAX_EARLIER_TURNS_PER_READ,
    });

    const canSeeChanges: boolean = repository
      ? await CodeTaskAccess.canAskInRepository({
          props,
          projectId,
          repositoryId: repository.id!,
        })
      : false;

    const earlier: CodeTaskEarlierTurnsJSON | null =
      await CodeTaskPresenter.getEarlierTurns({
        projectId,
        task,
        beforeRunId,
        limit,
        canSeeChanges,
        props,
      });

    // A run that is not one of the task's replies reads as no turn at all.
    if (!earlier) {
      throw new NotFoundException(CODE_TASK_NOT_FOUND_MESSAGE);
    }

    return earlier as unknown as JSONObject;
  }

  /*
   * Why the task's failed or stopped latest turn - a fix OneUptime
   * started - is not asked again: it may already have written
   * (CodeTaskFixRetry). Null for any other latest turn.
   */
  private static async getTryAgainRefusal(data: {
    task: AIRun;
    turns: Array<CodeTaskTurnJSON>;
  }): Promise<string | null> {
    const latest: CodeTaskTurnJSON | undefined =
      data.turns[data.turns.length - 1];

    if (
      !latest ||
      (latest.state !== CodeTaskState.Failed &&
        latest.state !== CodeTaskState.Stopped) ||
      !CodeFixTaskTypeHelper.isFixAskedAgain(latest.recipe) ||
      !ObjectID.isValidUUID(latest.runId)
    ) {
      return null;
    }

    const turn: AIRun = new AIRun();
    turn._id = latest.runId;
    turn.codeFixTaskType = latest.recipe as CodeFixTaskType;

    // A reply of the task names it; the task's own turn names none.
    if (latest.runId.toLowerCase() !== data.task.id!.toString().toLowerCase()) {
      turn.codeTaskId = data.task.id!;
    }

    return await CodeTaskFixRetry.getRefusal(turn);
  }

  // Ask AI something in a repository: a new task.
  private async createTask(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const repositoryId: ObjectID = CodeTaskAPI.readId(
      body["repositoryId"],
      "repository",
    );

    const repository: CodeRepository =
      await CodeTaskAccess.getReadableRepository({
        props,
        projectId,
        repositoryId,
      });

    await CodeTaskGate.assertCanStart({
      props,
      projectId,
      repository,
      canAsk: await CodeTaskAccess.canAskInRepository({
        props,
        projectId,
        repositoryId,
      }),
    });

    const message: string = CodeTaskRuns.readMessage(body["message"]);
    const pickedBranch: string | null = CodeTaskBranchName.read(body["branch"]);
    const context: Array<CodeTaskContextItem> = await CodeTaskAPI.readContext(
      body["context"],
      props,
      projectId,
    );

    /*
     * The branch the task starts from, when the person picked one other
     * than the repository's main branch (where a task starts anyway): it
     * must be on the repository's Git server now, or the Runner would start
     * from another. A repository whose server OneUptime does not reach is
     * checked by its Runner, which stops when the branch is not there.
     */
    const baseBranch: string | null =
      pickedBranch && pickedBranch !== repository.mainBranchName
        ? pickedBranch
        : null;

    if (baseBranch) {
      await CodeTaskAPI.assertBranchExists({
        projectId,
        repository,
        branchName: baseBranch,
      });
    }

    const run: AIRun = await CodeTaskRuns.start({
      projectId,
      userId: props.userId!,
      repository,
      message,
      context,
      baseBranch,
    });

    return { taskId: run.id!.toString() };
  }

  // Reply in a task: the AI continues it, on the same branch.
  private async replyToTask(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const body: JSONObject = (req.body as JSONObject) || {};
    const task: AIRun = await this.getTaskTheCallerMayContinue(
      req,
      props,
      projectId,
    );

    const message: string = CodeTaskRuns.readMessage(body["message"]);
    const context: Array<CodeTaskContextItem> = await CodeTaskAPI.readContext(
      body["context"],
      props,
      projectId,
    );

    const run: AIRun = await CodeTaskRuns.reply({
      projectId,
      userId: props.userId!,
      task,
      message,
      context,
    });

    return { taskId: task.id!.toString(), runId: run.id!.toString() };
  }

  private async retryTask(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const task: AIRun = await this.getTaskTheCallerMayContinue(
      req,
      props,
      projectId,
    );

    const run: AIRun = await CodeTaskRuns.retry({
      projectId,
      userId: props.userId!,
      task,
    });

    return { taskId: task.id!.toString(), runId: run.id!.toString() };
  }

  /*
   * Stop the turn in progress. Whoever may ask AI in the repository may stop
   * it; nothing else of AI is needed to stop work.
   */
  private async stopTask(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const { task, repository } = await this.getReadableTask(
      req,
      props,
      projectId,
    );

    if (
      !repository ||
      !(await CodeTaskAccess.canAskInRepository({
        props,
        projectId,
        repositoryId: repository.id!,
      }))
    ) {
      throw new NotAuthorizedException(CODE_TASK_STOP_REFUSED_MESSAGE);
    }

    const people: Map<string, { name: string }> =
      await CodeTaskThread.getPeople([props.userId!]);

    const stopped: number = await CodeTaskRuns.stop({
      projectId,
      task,
      stoppedByName: people.get(props.userId!.toString())?.name || "",
    });

    return { stopped };
  }

  /*
   * Review a pull request against production again, now: its production
   * review task is asked again (ProductionReviewQueue), as a push or a
   * command asks. For those who may ask AI in the repository; the
   * repository must still be reached - through the GitHub App, or its
   * GitLab, Forgejo or Gitea connection.
   */
  private async reviewAgain(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const { task, repository } = await this.getReadableTask(
      req,
      props,
      projectId,
    );

    if (!CodeFixTaskTypeHelper.isProductionReview(task.codeFixTaskType)) {
      throw new BadDataException(CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE);
    }

    if (
      !repository ||
      !(await CodeTaskAccess.canAskInRepository({
        props,
        projectId,
        repositoryId: repository.id!,
      }))
    ) {
      throw new NotAuthorizedException(CODE_TASK_REVIEW_AGAIN_REFUSED_MESSAGE);
    }

    const stored: AIRun | null = await AIRunService.findOneById({
      id: task.id!,
      select: { _id: true, title: true, taskContext: true },
      props: { isRoot: true },
    });

    const reviewed: ReviewedPullRequest | null = getReviewedPullRequest(
      stored?.taskContext,
    );
    const review: ProductionReviewTaskContext | null =
      getProductionReviewTaskContext(stored?.taskContext);

    if (!reviewed || !review) {
      throw new BadDataException(CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE);
    }

    /*
     * A repository on GitLab, Forgejo or Gitea: reached through its
     * connection, which must still work (the token not refused, the
     * connection there), and on the host the review was asked on.
     */
    if (reviewed.provider !== CodeRepositoryType.GitHub) {
      const summary: CodeHostConnectionSummary | undefined = (
        await CodeHostAccess.getConnectionSummaries({
          projectId,
          repositoryIds: [repository.id!],
        })
      ).get(repository.id!.toString());

      if (
        !summary ||
        summary.provider !== reviewed.provider ||
        summary.state !== CodeHostConnectionState.Connected ||
        !summary.isReachableFromServer
      ) {
        throw new BadDataException(getRepositoryNotReachableMessage(summary));
      }

      await ProductionReviewQueue.request({
        projectId,
        codeRepositoryId: repository.id!,
        provider: reviewed.provider as
          | CodeRepositoryType.GitLab
          | CodeRepositoryType.Forgejo,
        pullRequestNumber: reviewed.number,
        pullRequestTitle: stored?.title || "",
        headSha: review.headSha,
        isFromFork: reviewed.isFromFork,
        trigger: ProductionReviewTrigger.OneUptime,
        isAuthorTrusted: review.isAuthorTrusted,
        requestedByUserId: props.userId,
        isImmediate: true,
      });

      return { taskId: task.id!.toString() };
    }

    const installationId: string | null =
      await CodeTaskGate.getReachableInstallationId({
        projectId,
        repositoryId: repository.id!,
      });

    if (!installationId) {
      throw new BadDataException(CODE_TASK_REPOSITORY_NOT_CONNECTED_MESSAGE);
    }

    const github: GitHubTaskContext | null = getGitHubTaskContext(
      stored?.taskContext,
    );

    if (!github || github.pullRequestNumber === undefined) {
      throw new BadDataException(CODE_TASK_NOT_A_PRODUCTION_REVIEW_MESSAGE);
    }

    await ProductionReviewQueue.request({
      projectId,
      codeRepositoryId: repository.id!,
      installationId,
      organizationName: repository.organizationName || github.organizationName,
      repositoryName: repository.repositoryName || github.repositoryName,
      pullRequestNumber: github.pullRequestNumber,
      pullRequestTitle: stored?.title || "",
      headSha: review.headSha,
      isFromFork: Boolean(github.isPullRequestFromFork),
      trigger: ProductionReviewTrigger.OneUptime,
      isAuthorTrusted: review.isAuthorTrusted,
      requestedByUserId: props.userId,
      isImmediate: true,
    });

    return { taskId: task.id!.toString() };
  }

  /*
   * Review one of a repository's pull requests against production, now,
   * by its number - any of them, one from a fork, a bot or anyone else
   * too, which is never reviewed on its own (ProductionReviewAsk). On
   * GitHub the "@oneuptime production review" command asks the same; on
   * GitLab, Forgejo and Gitea this is the one way. For those who may ask AI
   * in the repository. Body: { number } - 12, "12", "#12" or "!12".
   * Answers the review's task.
   */
  private async reviewPullRequest(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const repositoryId: ObjectID = CodeTaskAPI.readId(
      req.params["repositoryId"],
      "repository",
    );

    const readable: CodeRepository = await CodeTaskAccess.getReadableRepository(
      {
        props,
        projectId,
        repositoryId,
      },
    );

    if (
      !(await CodeTaskAccess.canAskInRepository({
        props,
        projectId,
        repositoryId,
      }))
    ) {
      throw new NotAuthorizedException(
        CODE_TASK_REVIEW_PULL_REQUEST_REFUSED_MESSAGE,
      );
    }

    const body: JSONObject = (req.body as JSONObject) || {};
    const pullRequestNumber: number | null =
      ProductionReviewUtil.readPullRequestNumber(body["number"]);

    if (pullRequestNumber === null) {
      throw new BadDataException(
        getPullRequestNumberRefusedMessage(readable.repositoryHostedAt),
      );
    }

    // How it is reached, read as root: never part of what a reader sees.
    const repository: CodeRepository | null =
      await CodeRepositoryService.findOneBy({
        query: { _id: repositoryId.toString(), projectId },
        select: CODE_HOST_REPOSITORY_SELECT,
        props: { isRoot: true },
      });

    if (!repository) {
      throw new NotFoundException(CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE);
    }

    const run: AIRun = await ProductionReviewAsk.ask({
      projectId,
      repository,
      pullRequestNumber,
      requestedByUserId: props.userId,
    });

    return { taskId: run.id!.toString() };
  }

  /*
   * The task, when the caller may read it, and its repository. One about a
   * private incident or alert they do not see is answered as one that does
   * not exist, whatever its repository (#9165).
   */
  private async getReadableTask(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<{ task: AIRun; repository: CodeRepository | null }> {
    const taskId: ObjectID = CodeTaskAPI.readId(req.params["taskId"], "task");

    const task: AIRun | null = await CodeTaskThread.findTask({
      projectId,
      taskId,
      readableBy: props,
    });

    if (!task) {
      throw new NotFoundException(CODE_TASK_NOT_FOUND_MESSAGE);
    }

    if (!task.codeRepositoryId) {
      if (!CodeTaskAccess.mayReadTasksWithoutRepository(props)) {
        throw new NotFoundException(CODE_TASK_NOT_FOUND_MESSAGE);
      }

      return { task, repository: null };
    }

    const repository: CodeRepository | null =
      await CodeTaskAccess.findReadableRepository({
        props,
        projectId,
        repositoryId: task.codeRepositoryId,
      });

    if (!repository) {
      throw new NotFoundException(CODE_TASK_NOT_FOUND_MESSAGE);
    }

    return { task, repository };
  }

  /*
   * The task, when the caller may continue it: read it, ask in its
   * repository, and AI can work there now.
   */
  private async getTaskTheCallerMayContinue(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<AIRun> {
    const { task, repository } = await this.getReadableTask(
      req,
      props,
      projectId,
    );

    if (!repository) {
      throw new BadDataException(
        "This task is not linked to a repository, so AI cannot continue it. Start a new task from a repository in Code.",
      );
    }

    await CodeTaskGate.assertCanStart({
      props,
      projectId,
      repository,
      canAsk: await CodeTaskAccess.canAskInRepository({
        props,
        projectId,
        repositoryId: repository.id!,
      }),
    });

    return task;
  }

  private static async readContext(
    raw: unknown,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<Array<CodeTaskContextItem>> {
    const inputs: Array<CodeTaskContextInput> =
      CodeTaskContextInputUtil.readList(raw);

    return await CodeTaskContextBuilder.build({ inputs, projectId, props });
  }

  /*
   * A repository as the Code pages read it: what it is, where it is hosted,
   * and how it connects (CodeHostAccess's summary - never a token). With no
   * summary it reads as not connected.
   */
  public static toRepositoryJSON(
    repository: CodeRepository,
    connection: CodeHostConnectionSummary | undefined,
    connectionUse?: Map<string, number> | undefined,
  ): CodeTaskRepositoryJSON {
    const json: CodeTaskRepositoryJSON = {
      id: repository.id!.toString(),
      name: repository.name || "",
      isConnected: connection?.state === CodeHostConnectionState.Connected,
      provider: CodeHost.readType(repository.repositoryHostedAt),
    };

    if (connection && CodeHost.usesConnection(connection.provider)) {
      const summary: CodeTaskRepositoryConnectionJSON = {
        isTokenRefused:
          connection.state === CodeHostConnectionState.TokenRefused,
        isReachableFromServer: connection.isReachableFromServer,
      };

      if (connection.connectionId) {
        summary.id = connection.connectionId;

        const repositoryCount: number | undefined = connectionUse?.get(
          connection.connectionId,
        );

        if (repositoryCount !== undefined) {
          summary.repositoryCount = repositoryCount;
        }
      }

      if (connection.hostUrl) {
        summary.hostUrl = connection.hostUrl;
      }

      if (connection.hostProduct) {
        summary.hostProduct = connection.hostProduct;
      }

      if (connection.accountLogin) {
        summary.accountLogin = connection.accountLogin;
      }

      if (connection.credentialHint) {
        summary.credentialHint = connection.credentialHint;
      }

      json.connection = summary;
    }

    if (repository.description) {
      json.description = repository.description;
    }

    if (repository.organizationName) {
      json.organizationName = repository.organizationName;
    }

    if (repository.repositoryName) {
      json.repositoryName = repository.repositoryName;
    }

    if (repository.mainBranchName) {
      json.mainBranchName = repository.mainBranchName;
    }

    if (repository.repositoryUrl) {
      json.repositoryUrl = repository.repositoryUrl.toString();
    }

    // Read with the repository: unset (null) is off, as the server has it.
    if (repository.isProductionReviewEnabled !== undefined) {
      json.isProductionReviewEnabled =
        repository.isProductionReviewEnabled === true;
    }

    /*
     * Unset (null) is on, as GitHubCommandAuthorizer.areCommandsEnabled
     * reads it: the production review command is answered only while it is.
     */
    if (repository.isGitHubCommandsEnabled !== undefined) {
      json.isGitHubCommandsEnabled =
        repository.isGitHubCommandsEnabled !== false;
    }

    return json;
  }

  /*
   * What a person typed to find a branch: the start of a branch's name, as
   * git takes one - empty for none. Anything a branch's name cannot start
   * with finds nothing, so it is refused before GitHub is asked.
   */
  private static readBranchSearch(raw: unknown): string {
    if (raw === undefined || raw === null) {
      return "";
    }

    if (typeof raw !== "string") {
      throw new BadDataException("A branch search must be text.");
    }

    const search: string = raw.trim();

    if (!search) {
      return "";
    }

    /*
     * A prefix may end where a whole name could not ("feature/", "v1."),
     * so the name it would start is checked instead.
     */
    if (
      search.length > CODE_TASK_LIMITS.maxBranchNameLength ||
      !CodeTaskBranchName.isValid(`${search}x`)
    ) {
      throw new BadDataException(
        "A branch search can only hold what a branch's name can.",
      );
    }

    return search;
  }

  /*
   * The branch is on the repository's Git server now. A repository whose
   * server OneUptime does not reach is not asked: its Runner checks the
   * branch out, and stops when it is not there.
   */
  private static async assertBranchExists(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    branchName: string;
  }): Promise<void> {
    const reader: CodeHostReader = await CodeTaskAPI.getReachableReader({
      projectId: data.projectId,
      repositoryId: data.repository.id!,
    });

    if (!reader.canListBranches) {
      return;
    }

    let branch: CodeHostBranch | null = null;

    try {
      branch = await reader.getBranch(data.branchName);
    } catch (error) {
      logger.error(error);
      throw new BadDataException(CODE_TASK_BRANCHES_UNREADABLE_MESSAGE);
    }

    if (!branch) {
      throw new BadDataException(CODE_TASK_BRANCH_NOT_FOUND_MESSAGE);
    }
  }

  /*
   * The reader of a repository OneUptime reaches, or a refusal that says
   * why it does not (CodeTaskGate's words).
   */
  private static async getReachableReader(data: {
    projectId: ObjectID;
    repositoryId: ObjectID;
  }): Promise<CodeHostReader> {
    const reader: CodeHostReader | null = await CodeHostAccess.getReader(data);

    if (reader) {
      return reader;
    }

    const summary: CodeHostConnectionSummary | undefined = (
      await CodeHostAccess.getConnectionSummaries({
        projectId: data.projectId,
        repositoryIds: [data.repositoryId],
      })
    ).get(data.repositoryId.toString());

    throw new BadDataException(getRepositoryNotReachableMessage(summary));
  }

  /*
   * How many of the project's repositories use each connection the
   * summaries name: what Replace access token says it changes.
   */
  private static async countConnectionUse(data: {
    projectId: ObjectID;
    connections: Map<string, CodeHostConnectionSummary>;
  }): Promise<Map<string, number>> {
    const connectionIds: Array<string> = [];

    for (const summary of data.connections.values()) {
      if (
        summary.connectionId &&
        !connectionIds.includes(summary.connectionId)
      ) {
        connectionIds.push(summary.connectionId);
      }
    }

    return await CodeHostAccess.countRepositoriesByConnection({
      projectId: data.projectId,
      connectionIds,
    });
  }

  /*
   * How a turn AI is working on stands, and the steps it took after the
   * step the page has: what a task's conversation reads as each step
   * happens (CodeTaskLive), rather than the whole task. Read as the task is
   * (getReadableTask). Body: { runId, afterSequence } - the turn, and the
   * sequence of the last step the page shows (-1 for none).
   */
  private async getTurnProgress(
    req: ExpressRequest,
    props: DatabaseCommonInteractionProps,
    projectId: ObjectID,
  ): Promise<JSONObject> {
    const { task } = await this.getReadableTask(req, props, projectId);
    const body: JSONObject = (req.body as JSONObject) || {};

    const runId: ObjectID = CodeTaskAPI.readId(body["runId"], "turn");
    const afterSequence: number = CodeTaskAPI.readNumber(
      body["afterSequence"],
      { defaultValue: -1, min: -1, max: Number.MAX_SAFE_INTEGER },
    );

    const progress: CodeTaskTurnProgressJSON | null =
      await CodeTaskPresenter.getTurnProgress({
        projectId,
        task,
        runId,
        afterSequence,
      });

    if (!progress) {
      throw new NotFoundException(CODE_TASK_NOT_FOUND_MESSAGE);
    }

    return progress as unknown as JSONObject;
  }

  private static readId(raw: unknown, what: string): ObjectID {
    if (typeof raw !== "string" || !ObjectID.isValidUUID(raw)) {
      throw new BadDataException(`A valid ${what} ID is required.`);
    }

    return new ObjectID(raw);
  }

  // An id the body may leave out (nothing, null or ""); anything else must be one.
  private static readOptionalId(
    raw: unknown,
    what: string,
  ): ObjectID | undefined {
    if (raw === undefined || raw === null || raw === "") {
      return undefined;
    }

    return CodeTaskAPI.readId(raw, what);
  }

  private static readNumber(
    raw: unknown,
    options: { defaultValue: number; min: number; max: number },
  ): number {
    const value: number =
      typeof raw === "number" && Number.isFinite(raw)
        ? Math.floor(raw)
        : options.defaultValue;

    return Math.min(options.max, Math.max(options.min, value));
  }
}
