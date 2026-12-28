import { WORKSPACE_BROKEN_WORDS } from "./WorkspaceBrokenWords";
import OneUptimeDate from "Common/Types/Date";
import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "Common/Types/Workspace/WorkspaceType";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A SLACK OR MICROSOFT TEAMS CONNECTION, OR A RULE'S CHANNEL, THAT STOPPED
 * TAKING POSTS (#12939): Not working, since when and what the workspace
 * said - "Not working since 4 Dec, 15:02: Slack said token_revoked" - and
 * what to do. Nothing while it works. Words in WorkspaceBrokenWords.
 */

export enum WorkspaceBrokenScope {
  // The project's connection: the Slack or Microsoft Teams card.
  Connection = "connection",
  // A notification rule's channel: the rule's row.
  RuleChannel = "rule_channel",
}

export const WORKSPACE_BROKEN_STATUS_TEST_ID: string =
  "workspace-broken-status";

export interface ComponentProps {
  scope: WorkspaceBrokenScope;
  workspaceType: WorkspaceType;
  // Since when it refuses the posts: nothing is drawn while it is unset.
  brokenSince: Date | string | null | undefined;
  // What the workspace said: "token_revoked", "#incidents: is_archived".
  brokenReason?: string | null | undefined;
  className?: string | undefined;
}

// "Not working since …: Slack said token_revoked", in the reader's language.
export const getWorkspaceBrokenSentence: (data: {
  translator: Translator;
  workspaceType: WorkspaceType;
  brokenSince: Date | string;
  brokenReason?: string | null | undefined;
}) => string = (data: {
  translator: Translator;
  workspaceType: WorkspaceType;
  brokenSince: Date | string;
  brokenReason?: string | null | undefined;
}): string => {
  const time: string = OneUptimeDate.getDateAsLocalShortDateTimeString(
    data.brokenSince,
  );
  const reason: string = data.brokenReason?.trim() || "";

  if (!reason) {
    return data.translator.translateTemplate(
      WORKSPACE_BROKEN_WORDS.notWorkingSince,
      { time: time },
    );
  }

  return data.translator.translateTemplate(
    WORKSPACE_BROKEN_WORDS.notWorkingSinceWithReason,
    {
      time: time,
      workspace: getWorkspaceTypeDisplayName(data.workspaceType),
      reason: reason,
    },
  );
};

const WorkspaceBrokenStatus: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.brokenSince) {
    return <></>;
  }

  const workspace: string = getWorkspaceTypeDisplayName(props.workspaceType);

  return (
    <div
      className={`min-w-0 space-y-1 ${props.className || ""}`}
      data-testid={WORKSPACE_BROKEN_STATUS_TEST_ID}
      data-scope={props.scope}
    >
      <Pill text={WORKSPACE_BROKEN_WORDS.notWorking} tone={PillTone.Danger} />
      <div
        className="text-sm text-gray-700 dark:text-gray-200"
        data-testid={`${WORKSPACE_BROKEN_STATUS_TEST_ID}-since`}
      >
        {getWorkspaceBrokenSentence({
          translator: translator,
          workspaceType: props.workspaceType,
          brokenSince: props.brokenSince,
          brokenReason: props.brokenReason,
        })}
      </div>
      <div className="text-xs text-gray-600 dark:text-gray-300">
        {translator.translateTemplate(
          props.scope === WorkspaceBrokenScope.Connection
            ? WORKSPACE_BROKEN_WORDS.connectionNotWorking
            : WORKSPACE_BROKEN_WORDS.ruleChannelNotWorking,
          { workspace: workspace },
        )}
      </div>
    </div>
  );
};

export default WorkspaceBrokenStatus;
