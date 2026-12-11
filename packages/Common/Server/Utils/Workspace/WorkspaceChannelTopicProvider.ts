import { WorkspaceChannelTopicFormat } from "../../../Utils/Workspace/WorkspaceChannelTopicText";

// A channel's topic as its workspace has it now (WorkspaceChannelTopicProvider.read).
export interface WorkspaceChannelTopicNow {
  // The topic, as the workspace stores it: empty when the channel has none.
  topic: string;
  /*
   * Whether OneUptime's app set it, where the workspace says who did
   * (Slack: the topic's creator). Undefined where it does not say.
   */
  isSetByOneUptime?: boolean | undefined;
}

/*
 * HOW ONE WORKSPACE READS AND SETS A CHANNEL'S TOPIC (#13788): Slack's
 * channel topic (SlackChannelTopic), Mattermost's channel header
 * (MattermostChannelHeader) and a Matrix room's topic (MatrixRoomTopic).
 * WorkspaceChannelTopic decides what a channel's topic says and when it is
 * changed; a provider only talks to its workspace.
 */
export interface WorkspaceChannelTopicProvider {
  // How the workspace stores a topic: its limit and what it escapes.
  format: WorkspaceChannelTopicFormat;
  /*
   * A topic as the workspace stores it, reduced to how it reads, so a topic
   * the workspace gives back is compared with the one OneUptime sent it as
   * the same text, however the workspace escaped it.
   */
  normalize: (topic: string) => string;
  /*
   * The channel's topic now. Null when there is no channel to keep a topic
   * in any more: it is archived, deleted, or OneUptime left it. Throws when
   * the workspace could not be asked.
   */
  read: (data: {
    authToken: string;
    channelId: string;
    // OneUptime's own user in the workspace, where it has one.
    botUserId?: string | undefined;
  }) => Promise<WorkspaceChannelTopicNow | null>;
  // Sets the channel's topic. Throws what the workspace refused.
  write: (data: {
    authToken: string;
    channelId: string;
    topic: string;
  }) => Promise<void>;
}
