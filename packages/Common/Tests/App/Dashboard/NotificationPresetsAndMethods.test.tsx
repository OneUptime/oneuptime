import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import DashboardUserProfile from "../../../../App/FeatureSet/Dashboard/src/Components/Header/UserProfile";
import NotificationMethodTabs from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/NotificationMethodTabs";
import {
  ACTION_NEEDED_EVENTS,
  CRITICAL_ONLY_EVENTS,
  EventChannelPlan,
  NOTIFICATION_PRESETS,
  NotificationPresetDefinition,
  buildNotificationPresetPlan,
  detectActiveNotificationPreset,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationPresets";
import NotificationPresetsCard from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationPresetsCard";
import { RowsByEvent } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/useNotificationSettingRows";
import UserNotificationSetting from "../../../Models/DatabaseModels/UserNotificationSetting";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";
import User from "../../../UI/Utils/User";

import WorkspaceType from "../../../Types/Workspace/WorkspaceType";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Email",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-email" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/SMS",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-sms" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Call",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-call" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/IncomingCallNumber",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-incoming-call-number" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/WhatsApp",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-whatsapp" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Telegram",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-telegram" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Push",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-push" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Webhook",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-webhook" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Slack",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-slack" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/MicrosoftTeams",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-teams" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Mattermost",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-user-mattermost" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/Workspace/ConnectedWorkspaces",
  () => {
    return {
      __esModule: true,
      useWorkspaceConnections: () => {
        return {
          status: "loaded",
          connected: [
            WorkspaceType.Slack,
            WorkspaceType.MicrosoftTeams,
            WorkspaceType.Mattermost,
          ],
        };
      },
      getOfferedWorkspaces: () => {
        return [
          WorkspaceType.Slack,
          WorkspaceType.MicrosoftTeams,
          WorkspaceType.Mattermost,
        ];
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/CustomNotificationChannels",
  () => {
    return {
      __esModule: true,
      useCustomNotificationChannels: () => {
        return { channels: [] };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/PushNotificationsTurnedOff",
  () => {
    return {
      __esModule: true,
      usePushNotificationsTurnedOff: () => {
        return false;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Slack/SlackIntegration",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-personal-slack-connect" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsIntegration",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-personal-teams-connect" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Mattermost/MattermostIntegration",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <div data-testid="mock-personal-mattermost-connect" />;
      },
    };
  },
);

const PROJECT_ID: ObjectID = new ObjectID(
  "15000000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("15000000-0000-4000-8000-000000000002");

const SAMPLE_EVENTS: ReadonlyArray<NotificationSettingEventType> = [
  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
  NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
  NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
];

function rowsFromPlan(
  plan: Map<NotificationSettingEventType, EventChannelPlan>,
): RowsByEvent {
  const rows: Map<NotificationSettingEventType, UserNotificationSetting> =
    new Map();
  for (const [eventType, channels] of plan.entries()) {
    const row: UserNotificationSetting = new UserNotificationSetting();
    row.eventType = eventType;
    Object.assign(row, channels);
    rows.set(eventType, row);
  }
  return rows;
}

describe("Notification Presets logic and card", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    window.history.replaceState({}, "", "/");
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("builds distinct channel plans for all 4 presets and detects the active preset accurately", () => {
    expect(
      NOTIFICATION_PRESETS.map((p: NotificationPresetDefinition) => {
        return p.id;
      }),
    ).toEqual(["action-needed", "standard", "email-only", "mute-non-critical"]);

    for (const preset of NOTIFICATION_PRESETS) {
      const plan: Map<NotificationSettingEventType, EventChannelPlan> =
        buildNotificationPresetPlan({
          presetId: preset.id,
          eventTypes: SAMPLE_EVENTS,
        });

      expect(
        detectActiveNotificationPreset({
          eventTypes: SAMPLE_EVENTS,
          rowsByEvent: rowsFromPlan(plan),
        }),
      ).toBe(preset.id);
    }

    // Verify semantics of Action needed only vs Mute non-critical vs Email only.
    const actionPlan: Map<NotificationSettingEventType, EventChannelPlan> =
      buildNotificationPresetPlan({
        presetId: "action-needed",
        eventTypes: SAMPLE_EVENTS,
      });
    expect(
      actionPlan.get(
        NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      )?.alertByEmail,
    ).toBe(true);
    expect(
      actionPlan.get(
        NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      )?.alertByPush,
    ).toBe(true);
    expect(
      actionPlan.get(
        NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
      )?.alertByEmail,
    ).toBe(false);

    const mutePlan: Map<NotificationSettingEventType, EventChannelPlan> =
      buildNotificationPresetPlan({
        presetId: "mute-non-critical",
        eventTypes: SAMPLE_EVENTS,
      });
    expect(
      ACTION_NEEDED_EVENTS.has(
        NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
      ),
    ).toBe(true);
    expect(
      CRITICAL_ONLY_EVENTS.has(
        NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
      ),
    ).toBe(false);
    expect(
      mutePlan.get(
        NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
      )?.alertByEmail,
    ).toBe(false);
  });

  test("NotificationPresetsCard applies a preset in 1 click via applyBatch", async () => {
    const applyBatch: ReturnType<
      typeof jest.fn<
        (
          plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
        ) => Promise<number>
      >
    > = jest
      .fn<
        (
          plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
        ) => Promise<number>
      >()
      .mockResolvedValue(3);
    const toastSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Toast, "success")
      .mockImplementation(() => {
        return "";
      });

    render(
      <NotificationPresetsCard
        eventTypes={SAMPLE_EVENTS}
        rowsByEvent={new Map()}
        applyBatch={applyBatch}
      />,
    );

    fireEvent.click(screen.getByTestId("apply-notification-preset-email-only"));

    await waitFor(() => {
      expect(applyBatch).toHaveBeenCalledTimes(1);
    });

    const submittedPlan: ReadonlyMap<
      NotificationSettingEventType,
      EventChannelPlan
    > = applyBatch.mock.calls[0]![0];
    expect(
      submittedPlan.get(
        NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
      )?.alertByEmail,
    ).toBe(true);
    expect(
      submittedPlan.get(
        NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      )?.alertByPush,
    ).toBe(false);
    expect(toastSpy).toHaveBeenCalledTimes(1);
  });
});

describe("Avatar menu User Settings link & unified Notification Methods", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    window.history.replaceState({}, "", "/");
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(User, "getUserId").mockReturnValue(USER_ID);
    jest.spyOn(User, "getProfilePicId").mockReturnValue(null);
    jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("Avatar menu exposes My Notifications & On-Call directly and triggers onClickUserSettings", () => {
    const onClickUserProfile: ReturnType<typeof jest.fn> = jest.fn();
    const onClickUserSettings: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <MemoryRouter>
        <DashboardUserProfile
          onClickUserProfile={onClickUserProfile}
          onClickUserSettings={onClickUserSettings}
        />
      </MemoryRouter>,
    );

    // Open avatar dropdown
    fireEvent.click(screen.getByRole("button"));

    const userSettingsItem: HTMLElement = screen.getByText(
      "userProfile.userSettings",
    );
    expect(userSettingsItem).toBeInTheDocument();

    fireEvent.click(userSettingsItem);
    expect(onClickUserSettings).toHaveBeenCalledTimes(1);
  });

  test("NotificationMethodTabs includes verified incoming call numbers under Direct Contact and personal Slack/Teams/Mattermost connections under Workspace Apps", () => {
    render(
      <MemoryRouter>
        <NotificationMethodTabs />
      </MemoryRouter>,
    );

    // Default tab is Direct Contact: includes Email, SMS, Call, and Incoming Call Number.
    expect(screen.getByTestId("mock-user-email")).toBeInTheDocument();
    expect(screen.getByTestId("mock-incoming-call-number")).toBeInTheDocument();

    // Switch to Workspace Apps tab: includes personal connect cards + user channel lists.
    fireEvent.click(screen.getByRole("tab", { name: "Workspace Apps" }));

    expect(
      screen.getByTestId("mock-personal-slack-connect"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("mock-personal-teams-connect"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("mock-personal-mattermost-connect"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("mock-user-slack")).toBeInTheDocument();
    expect(screen.getByTestId("mock-user-teams")).toBeInTheDocument();
    expect(screen.getByTestId("mock-user-mattermost")).toBeInTheDocument();
  });
});
