import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";
import NotificationRuleForm, {
  NotificationRuleFormPart,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleForm";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import IncidentNotificationRule from "../../../Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import getJestMockFunction, { MockFunction } from "../../MockType";

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

/*
 * THE SWITCH THAT LEAVES A CHANNEL'S TOPIC TO PEOPLE (#13788).
 *
 * A channel a rule creates for an incident, alert, episode or maintenance
 * event says in its topic where the record stands, and OneUptime changes it
 * as the record changes. Most rules want that, so it is on, and folded
 * under the channel's More fields with its name prefix; a team that writes
 * its own topics turns it off there. Mattermost calls the topic a channel's
 * header. Microsoft Teams shows a channel no topic, and a monitor's or an
 * on-call policy's channel stands for no incident, so their rules have no
 * such switch. A rule saved before the switch keeps the topic up to date,
 * and its switch shows it on.
 */

const SAVED_RULE: IncidentNotificationRule = {
  _type: "IncidentNotificationRule",
  filterCondition: FilterCondition.All,
  filters: [],
  shouldCreateNewChannel: true,
  newChannelTemplateName: "",
  shouldPostToExistingChannel: false,
  existingChannelNames: "",
  inviteTeamsToNewChannel: [],
  inviteUsersToNewChannel: [],
  shouldInviteOwnersToNewChannel: false,
  archiveChannelAutomatically: false,
  shouldAutomaticallyInviteOnCallUsersToNewChannel: false,
} as IncidentNotificationRule;

const TOPIC_SWITCH: RegExp = /^Keep the channel topic up to date/;
const HEADER_SWITCH: RegExp = /^Keep the channel header up to date/;

interface DestinationProps {
  value: IncidentNotificationRule;
  workspaceType: WorkspaceType;
  eventType: NotificationRuleEventType;
  onChange: (value: IncidentNotificationRule) => void;
}

/*
 * The Destination step as the rule's dialog holds it: each change becomes
 * the rule the step is handed, so the box under it says what the rule now
 * does.
 */
function Destination(props: DestinationProps): React.ReactElement {
  const [value, setValue] = React.useState<IncidentNotificationRule>(
    props.value,
  );

  return (
    <NotificationRuleForm
      part={NotificationRuleFormPart.Destination}
      value={value}
      onChange={(changed: IncidentNotificationRule) => {
        setValue(changed);
        props.onChange(changed);
      }}
      eventType={props.eventType}
      alertStates={[]}
      alertSeverities={[]}
      incidentSeverities={[]}
      incidentStates={[]}
      scheduledMaintenanceStates={[]}
      monitorStatus={[]}
      workspaceType={props.workspaceType}
      teams={[]}
      users={[]}
      microsoftTeamsTeams={[]}
      microsoftTeamsChats={[]}
      numberPrefixes={{
        [NotificationRuleEventType.Incident]: "INC-",
        [NotificationRuleEventType.Alert]: "ALT-",
        [NotificationRuleEventType.IncidentEpisode]: "IE-",
        [NotificationRuleEventType.AlertEpisode]: "AE-",
        [NotificationRuleEventType.ScheduledMaintenance]: "SM-",
      }}
    />
  );
}

async function renderDestination(data: {
  value?: IncidentNotificationRule | undefined;
  workspaceType?: WorkspaceType | undefined;
  eventType?: NotificationRuleEventType | undefined;
}): Promise<MockFunction> {
  const onChange: MockFunction = getJestMockFunction();

  await act(async (): Promise<void> => {
    render(
      <Destination
        value={data.value || SAVED_RULE}
        onChange={(value: IncidentNotificationRule) => {
          onChange(value);
        }}
        eventType={data.eventType || NotificationRuleEventType.Incident}
        workspaceType={data.workspaceType || WorkspaceType.Slack}
      />,
    );
  });

  // BasicForm hands a change up once its initial values settle.
  await act(async (): Promise<void> => {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 50);
    });
  });

  return onChange;
}

async function openMoreFields(): Promise<void> {
  await userEvent
    .setup({ delay: null })
    .click(screen.getByRole("button", { name: "More fields" }));
}

function lastChange(onChange: MockFunction): IncidentNotificationRule {
  return onChange.mock.calls[
    onChange.mock.calls.length - 1
  ]![0] as IncidentNotificationRule;
}

// What the box under the step says the rule does, one sentence a line.
function summary(): Array<string> {
  return within(screen.getByTestId("notification-rule-summary"))
    .queryAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return item.textContent || "";
    });
}

afterEach(() => {
  cleanup();
});

describe("keeping the channel's topic up to date", () => {
  test("is on, folded under the channel's More fields, and says what the topic shows", async () => {
    await renderDestination({});

    expect(
      screen.getByTestId("keep-channel-topic-up-to-date"),
    ).not.toBeVisible();

    await openMoreFields();

    const topicSwitch: HTMLElement = screen.getByRole("switch", {
      name: TOPIC_SWITCH,
    });

    expect(topicSwitch).toBeVisible();
    // A rule saved before the switch keeps the topic up to date.
    expect(topicSwitch).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByText(
        "Shows the incident's severity, state, Incident Commander and title, and changes when they do.",
      ),
    ).toBeVisible();
    expect(summary()).toContain("Keeps the channel topic up to date.");
  });

  test("turned off, the rule leaves the topic to people, and stops saying it keeps it", async () => {
    const onChange: MockFunction = await renderDestination({});

    await openMoreFields();
    await userEvent
      .setup({ delay: null })
      .click(screen.getByRole("switch", { name: TOPIC_SWITCH }));

    await waitFor(() => {
      expect(lastChange(onChange).keepChannelTopicUpToDate).toBe(false);
    });
    expect(summary()).not.toContain("Keeps the channel topic up to date.");
    // The rest of the rule is kept.
    expect(lastChange(onChange).shouldCreateNewChannel).toBe(true);
  });

  test("a rule that turned it off opens with it off", async () => {
    await renderDestination({
      value: {
        ...SAVED_RULE,
        keepChannelTopicUpToDate: false,
      } as IncidentNotificationRule,
    });

    await openMoreFields();

    expect(screen.getByRole("switch", { name: TOPIC_SWITCH })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(summary()).not.toContain("Keeps the channel topic up to date.");
  });

  test("is asked only once the rule creates a channel", async () => {
    await renderDestination({
      value: {
        ...SAVED_RULE,
        shouldCreateNewChannel: false,
        shouldPostToExistingChannel: true,
        existingChannelNames: "#ops",
      } as IncidentNotificationRule,
    });

    expect(
      screen.queryByTestId("keep-channel-topic-up-to-date"),
    ).not.toBeInTheDocument();
  });

  test("Mattermost calls it the channel's header", async () => {
    await renderDestination({ workspaceType: WorkspaceType.Mattermost });

    await openMoreFields();

    expect(screen.getByRole("switch", { name: HEADER_SWITCH })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(
      screen.queryByRole("switch", { name: TOPIC_SWITCH }),
    ).not.toBeInTheDocument();
    expect(summary()).toContain("Keeps the channel header up to date.");
  });

  test("Matrix keeps a room's topic", async () => {
    await renderDestination({ workspaceType: WorkspaceType.Matrix });

    await openMoreFields();

    expect(screen.getByRole("switch", { name: TOPIC_SWITCH })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  test.each([
    [
      NotificationRuleEventType.Alert,
      "Shows the alert's severity, state and title, and changes when they do.",
    ],
    [
      NotificationRuleEventType.IncidentEpisode,
      "Shows the episode's severity, state, Incident Commander and title, and changes when they do.",
    ],
    [
      NotificationRuleEventType.AlertEpisode,
      "Shows the episode's severity, state and title, and changes when they do.",
    ],
    [
      NotificationRuleEventType.ScheduledMaintenance,
      "Shows the event's state and title, and changes when they do.",
    ],
  ])(
    "a %s rule says what its channel's topic shows",
    async (eventType: NotificationRuleEventType, description: string) => {
      await renderDestination({ eventType });

      await openMoreFields();

      expect(screen.getByRole("switch", { name: TOPIC_SWITCH })).toBeVisible();
      expect(screen.getByText(description)).toBeVisible();
    },
  );

  test("Microsoft Teams shows a channel no topic: no switch", async () => {
    await renderDestination({ workspaceType: WorkspaceType.MicrosoftTeams });

    expect(
      screen.queryByTestId("keep-channel-topic-up-to-date"),
    ).not.toBeInTheDocument();
    expect(summary().join(" ")).not.toContain("Keeps the channel");
  });

  test.each([
    NotificationRuleEventType.Monitor,
    NotificationRuleEventType.OnCallDutyPolicy,
  ])(
    "a %s rule's channel stands for no incident: no switch",
    async (eventType: NotificationRuleEventType) => {
      await renderDestination({ eventType });

      expect(
        screen.queryByTestId("keep-channel-topic-up-to-date"),
      ).not.toBeInTheDocument();
      expect(summary().join(" ")).not.toContain("Keeps the channel");
    },
  );
});
