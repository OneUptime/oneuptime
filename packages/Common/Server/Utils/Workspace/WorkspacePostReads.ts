import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import WorkspaceProjectAuthTokenService from "../../Services/WorkspaceProjectAuthTokenService";

/*
 * WHAT ONE MESSAGE ABOUT A RECORD READS ON ITS WAY OUT, READ ONCE (#12322).
 *
 * Every feed entry of a record that goes to Slack, Microsoft Teams or
 * Mattermost (WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification)
 * asks the same questions several times before it is posted: which
 * workspaces the project has connected, and then, for each workspace, which
 * of the project's rules match the record - once to open a channel a rule
 * asks for now, once for the existing channels the rules name, once more
 * for the Microsoft Teams chats they name, and again for each way an
 * on-call hand-off is said. Each of those matches read the rules, the
 * record (an incident with its labels and monitors) and its monitors'
 * labels again, and the record's own channels were read again with each
 * question: fifteen to forty reads for every message, and a record makes
 * ten to thirty of them.
 *
 * The answers of one message are kept here, for that message only: the
 * project's connections, each workspace's rules and which of them match
 * the record, the record's values and owners, and its channels in each
 * workspace. A message is about one record, so the record is not part of
 * what an answer is kept by. The next message asks again: a rule changed,
 * a channel opened or a workspace connected counts from the next message
 * on, as it always did. Two questions asked at once share one read, and a
 * read that fails is not kept - whoever asks next reads again, as each of
 * them did.
 */
export default class WorkspacePostReads {
  public readonly projectId: ObjectID;

  // What each question was answered with, by the question.
  private readonly reads: Map<string, Promise<unknown>> = new Map<
    string,
    Promise<unknown>
  >();

  // The project's connections, once a read of them came back.
  private projectAuths: Array<WorkspaceProjectAuthToken> | null = null;

  public constructor(projectId: ObjectID) {
    this.projectId = projectId;
  }

  /*
   * What `read` answers: read the first time `key` is asked, and handed to
   * everybody who asks it again while the message is posted.
   */
  public once<T>(key: string, read: () => Promise<T>): Promise<T> {
    const kept: Promise<unknown> | undefined = this.reads.get(key);

    if (kept) {
      return kept as Promise<T>;
    }

    const reading: Promise<T> = read();
    this.reads.set(key, reading);

    // A read that failed is not kept: whoever asks next reads again.
    reading.catch((): void => {
      if (this.reads.get(key) === reading) {
        this.reads.delete(key);
      }
    });

    return reading;
  }

  /*
   * The project's workspace connections, as
   * WorkspaceProjectAuthTokenService.getProjectAuths reads them.
   */
  public async getProjectAuths(): Promise<Array<WorkspaceProjectAuthToken>> {
    const projectAuths: Array<WorkspaceProjectAuthToken> = await this.once(
      "projectAuths",
      async (): Promise<Array<WorkspaceProjectAuthToken>> => {
        return (
          (await WorkspaceProjectAuthTokenService.getProjectAuths({
            projectId: this.projectId,
          })) || []
        );
      },
    );

    this.projectAuths = projectAuths;

    return projectAuths;
  }

  /*
   * The workspaces the message can be posted in, as the project's
   * connections read for it say (getConnectedWorkspaceTypes): null while
   * they have not been read for it, or could not be.
   */
  public getConnectedWorkspaceTypesRead(): Array<WorkspaceType> | null {
    if (!this.projectAuths) {
      return null;
    }

    return WorkspacePostReads.getConnectedWorkspaceTypes(this.projectAuths);
  }

  /*
   * What a log of something holding this shows: the project, never what
   * was read - the connections kept here hold the workspaces' tokens.
   */
  public toJSON(): { projectId: string } {
    return { projectId: this.projectId.toString() };
  }

  /*
   * The workspaces OneUptime can post in through these connections: each
   * one whose connection holds a token. A connection without one posts
   * nothing (WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot answers
   * it with why), and neither does a workspace with no connection.
   */
  public static getConnectedWorkspaceTypes(
    projectAuths: Array<WorkspaceProjectAuthToken>,
  ): Array<WorkspaceType> {
    const workspaceTypes: Array<WorkspaceType> = [];

    for (const projectAuth of projectAuths) {
      if (
        projectAuth.authToken &&
        projectAuth.workspaceType &&
        !workspaceTypes.includes(projectAuth.workspaceType)
      ) {
        workspaceTypes.push(projectAuth.workspaceType);
      }
    }

    return workspaceTypes;
  }
}
