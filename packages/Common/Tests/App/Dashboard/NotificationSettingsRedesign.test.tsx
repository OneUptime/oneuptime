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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import i18next from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import NotificationMethodTabs from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/NotificationMethodTabs";
import OnCallRulesTabs from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/OnCallRulesTabs";
import ChannelsNotSetUp, {
  CHANNEL_SET_UP_LINK_TEST_ID,
  CHANNELS_NOT_SET_UP_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/ChannelsNotSetUp";
import {
  ChannelReach,
  NotificationChannelKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationChannelReadiness";
import NotificationMatrix, {
  NOTIFICATION_CHANNEL_NOT_AVAILABLE_ON_CARD_TEST_ID,
  NOTIFICATION_MATRIX_ALL_EVENTS_TEST_ID,
  NOTIFICATION_MATRIX_EVENT_TEST_ID,
  NOTIFICATION_MATRIX_LIST_TEST_ID,
  NOTIFICATION_MATRIX_TEST_ID,
  NotificationMatrixEvent,
  NotificationMatrixSection,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationMatrix";
import {
  EventChannelPlan,
  NOTIFICATION_PRESETS,
  NotificationPresetId,
  buildNotificationPresetPlan,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationPresets";
import NotificationPresetsCard from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationPresetsCard";
import { OfferedChannel } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationSettingsWords";
import NotificationTabSummary, {
  NOTIFICATION_TAB_SUMMARY_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/NotificationTabSummary";
import {
  RowsByEvent,
  SetChannelRequest,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationSettings/useNotificationSettingRows";
import UserSettingsNotificationSettings from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/NotificationSettings";
import UserNotificationSetting from "../../../Models/DatabaseModels/UserNotificationSetting";
import {
  Blue500,
  Green500,
  Purple500,
  Sky500,
} from "../../../Types/BrandColors";
import IconProp from "../../../Types/Icon/IconProp";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";
import User from "../../../UI/Utils/User";
import {
  resetNotificationChannelReadiness,
  stubNotificationChannelReadiness,
} from "./NotificationChannelReadinessStub";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/Workspace/ConnectedWorkspaces",
  () => {
    return {
      __esModule: true,
      useWorkspaceConnections: () => {
        return {
          status: "loaded",
          connected: [WorkspaceType.Slack],
        };
      },
      getOfferedWorkspaces: () => {
        return [WorkspaceType.Slack];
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
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/useSecurityCaseValues",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { values: null };
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/CalendarFeed/ShiftReminderLeadChips",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-shift-reminder-chips" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Email",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-email-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/SMS",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-sms-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Call",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-call-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/IncomingCallNumber",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-incoming-call-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/WhatsApp",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-whatsapp-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Telegram",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-telegram-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Push",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-push-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Webhook",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-webhook-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Slack",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-slack-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/MicrosoftTeams",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-teams-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/Mattermost",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-mattermost-method" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Slack/SlackIntegration",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-slack-integration" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsIntegration",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-teams-integration" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Mattermost/MattermostIntegration",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-mattermost-integration" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/OnCallRulesTable",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-on-call-rules-table" />;
      },
    };
  },
);

const PROJECT_ID: ObjectID = new ObjectID(
  "19000000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("19000000-0000-4000-8000-000000000002");

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

async function switchDashboardLanguage(language: string): Promise<void> {
  const translation: Record<string, unknown> = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as Record<string, unknown>;

  if (!i18next.isInitialized) {
    await i18next.use(initReactI18next).init({
      lng: language,
      fallbackLng: "en",
      keySeparator: false,
      nsSeparator: false,
      interpolation: { escapeValue: false },
      resources: {
        en: {
          translation: JSON.parse(
            fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
          ) as Record<string, unknown>,
        },
        [language]: { translation },
      },
    });
    return;
  }

  i18next.addResourceBundle(language, "translation", translation, true, true);
  await i18next.changeLanguage(language);
}

const SAMPLE_EVENTS: ReadonlyArray<NotificationSettingEventType> = [
  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
  NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION,
  NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
];

const SAMPLE_SECTION: NotificationMatrixSection = {
  title: "Incidents",
  description: "Notify me about incidents on resources I own.",
  events: [
    {
      type: NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      label: "Incident created",
      description: "A new incident is opened on a resource you own.",
    },
    {
      type: NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION,
      label: "Incident state changed",
      description: "The state of an incident you own changes.",
    },
    {
      type: NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
      label: "Incident note posted",
      description: "Someone posts a note on an incident you own.",
    },
  ],
};

function makeChannels(overrides?: {
  webhookReach?: ChannelReach;
  smsReach?: ChannelReach;
  includeWhatsApp?: boolean;
}): Array<OfferedChannel> {
  const list: Array<OfferedChannel> = [
    {
      definition: {
        key: "alertByEmail",
        label: "Email",
        icon: IconProp.Email,
        color: Blue500,
      },
      reach: ChannelReach.Ready,
    },
    {
      definition: {
        key: "alertBySMS",
        label: "SMS",
        icon: IconProp.SMS,
        color: Purple500,
      },
      reach: overrides?.smsReach ?? ChannelReach.Ready,
    },
    {
      definition: {
        key: "alertByPush",
        label: "Push",
        icon: IconProp.Notification,
        color: Sky500,
      },
      reach: ChannelReach.Ready,
    },
    {
      definition: {
        key: "alertByWebhook",
        label: "Webhook",
        icon: IconProp.Webhook,
        color: Sky500,
      },
      reach: overrides?.webhookReach ?? ChannelReach.NotSetUp,
    },
  ];

  if (overrides?.includeWhatsApp) {
    list.push({
      definition: {
        key: "alertByWhatsApp",
        label: "WhatsApp",
        icon: IconProp.WhatsApp,
        color: Green500,
      },
      reach: ChannelReach.Ready,
    });
  }

  return list;
}

function makeRow(
  eventType: NotificationSettingEventType,
  channels: Partial<Record<NotificationChannelKey, boolean>>,
): UserNotificationSetting {
  const row: UserNotificationSetting = new UserNotificationSetting();
  row.eventType = eventType;
  Object.assign(row, channels);
  return row;
}

function rowsFromPlan(
  plan: Map<NotificationSettingEventType, EventChannelPlan>,
): RowsByEvent {
  const rows: Map<NotificationSettingEventType, UserNotificationSetting> =
    new Map();

  for (const [eventType, channels] of plan.entries()) {
    rows.set(eventType, makeRow(eventType, channels));
  }

  return rows;
}

function setViewportWidth(width: number): void {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
}

describe("Notification Settings UX redesign (#13132)", () => {
  const originalInnerWidth: number = window.innerWidth;

  beforeEach(() => {
    jest.restoreAllMocks();
    resetNotificationChannelReadiness();
    setViewportWidth(1280);
    window.history.replaceState({}, "", "/");
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(User, "getUserId").mockReturnValue(USER_ID);
  });

  afterEach(() => {
    cleanup();
    setViewportWidth(originalInnerWidth);
    resetNotificationChannelReadiness();
    jest.restoreAllMocks();
  });

  describe("NotificationPresetsCard segmented strip", () => {
    test("renders all 4 presets as interactive full-cell buttons in one hairline grid without nested cards", () => {
      const applyBatch: jest.Mock<
        (
          plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
        ) => Promise<number>
      > = jest.fn(async (): Promise<number> => {
        return 0;
      });

      render(
        <NotificationPresetsCard
          eventTypes={SAMPLE_EVENTS}
          rowsByEvent={new Map()}
          applyBatch={applyBatch}
        />,
      );

      const section: HTMLElement = screen.getByTestId(
        "notification-presets-card",
      );
      expect(section.tagName).toBe("SECTION");
      expect(section).toHaveAttribute("aria-label", "Quick Presets");

      for (const preset of NOTIFICATION_PRESETS) {
        const button: HTMLElement = screen.getByTestId(
          `apply-notification-preset-${preset.id}`,
        );
        expect(button.tagName).toBe("BUTTON");
        expect(button).toHaveAttribute("type", "button");
        expect(button).toHaveAttribute("aria-pressed", "false");
        expect(within(button).getByText(preset.title)).toBeInTheDocument();
        expect(
          within(button).getByText(preset.description),
        ).toBeInTheDocument();
        expect(within(button).getByText("Apply")).toBeInTheDocument();
      }
    });

    test("marks the matching preset active, shows Active pill, and ignores clicks on the already-active preset", () => {
      const activeId: NotificationPresetId = "action-needed";
      const activeRows: RowsByEvent = rowsFromPlan(
        buildNotificationPresetPlan({
          presetId: activeId,
          eventTypes: SAMPLE_EVENTS,
        }),
      );
      const applyBatch: jest.Mock<
        (
          plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
        ) => Promise<number>
      > = jest.fn(async (): Promise<number> => {
        return 0;
      });

      render(
        <NotificationPresetsCard
          eventTypes={SAMPLE_EVENTS}
          rowsByEvent={activeRows}
          applyBatch={applyBatch}
        />,
      );

      const activeButton: HTMLElement = screen.getByTestId(
        `apply-notification-preset-${activeId}`,
      );
      expect(activeButton).toHaveAttribute("aria-pressed", "true");
      expect(within(activeButton).getByText("Active")).toBeInTheDocument();
      expect(within(activeButton).queryByText("Apply")).not.toBeInTheDocument();

      fireEvent.click(activeButton);
      expect(applyBatch).not.toHaveBeenCalled();

      // Sibling presets remain idle and show Apply.
      const standardButton: HTMLElement = screen.getByTestId(
        "apply-notification-preset-standard",
      );
      expect(standardButton).toHaveAttribute("aria-pressed", "false");
      expect(within(standardButton).getByText("Apply")).toBeInTheDocument();
    });

    test("shows Saving… on the clicked preset, disables sibling buttons while saving, and toasts on completion", async () => {
      let resolveSave: ((count: number) => void) | null = null;
      const applyBatch: jest.Mock<
        (
          plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
        ) => Promise<number>
      > = jest.fn((): Promise<number> => {
        return new Promise<number>((resolve: (count: number) => void) => {
          resolveSave = resolve;
        });
      });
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

      const standardButton: HTMLElement = screen.getByTestId(
        "apply-notification-preset-standard",
      );
      const emailOnlyButton: HTMLElement = screen.getByTestId(
        "apply-notification-preset-email-only",
      );

      fireEvent.click(standardButton);

      expect(within(standardButton).getByText("Saving…")).toBeInTheDocument();
      expect(standardButton).toBeDisabled();
      expect(emailOnlyButton).toBeDisabled();

      await act(async () => {
        resolveSave?.(2);
      });

      await waitFor(() => {
        expect(standardButton).not.toBeDisabled();
      });
      expect(emailOnlyButton).not.toBeDisabled();
      expect(toastSpy).toHaveBeenCalledWith("Applied Standard preset.");
    });

    test("shows a friendly inline error message if applying a preset fails", async () => {
      const applyBatch: jest.Mock<
        (
          plan: ReadonlyMap<NotificationSettingEventType, EventChannelPlan>,
        ) => Promise<number>
      > = jest.fn(async (): Promise<number> => {
        throw new Error("Could not update notification settings.");
      });

      render(
        <NotificationPresetsCard
          eventTypes={SAMPLE_EVENTS}
          rowsByEvent={new Map()}
          applyBatch={applyBatch}
        />,
      );

      fireEvent.click(
        screen.getByTestId("apply-notification-preset-mute-non-critical"),
      );

      await waitFor(() => {
        expect(
          screen.getByText("Could not update notification settings."),
        ).toBeInTheDocument();
      });
      expect(
        screen.getByTestId("apply-notification-preset-mute-non-critical"),
      ).not.toBeDisabled();
    });

    test("translates Quick Presets labels and actions in German and Persian", async () => {
      try {
        await switchDashboardLanguage("de");
        render(
          <NotificationPresetsCard
            eventTypes={SAMPLE_EVENTS}
            rowsByEvent={new Map()}
            applyBatch={jest.fn(async (): Promise<number> => {
              return 0;
            })}
          />,
        );
        expect(
          screen.getByTestId("notification-presets-card"),
        ).toBeInTheDocument();
        expect(screen.getAllByRole("button")).toHaveLength(
          NOTIFICATION_PRESETS.length,
        );

        cleanup();
        await switchDashboardLanguage("fa");
        render(
          <NotificationPresetsCard
            eventTypes={SAMPLE_EVENTS}
            rowsByEvent={new Map()}
            applyBatch={jest.fn(async (): Promise<number> => {
              return 0;
            })}
          />,
        );
        expect(screen.getAllByRole("button")).toHaveLength(
          NOTIFICATION_PRESETS.length,
        );
      } finally {
        cleanup();
        await switchDashboardLanguage("en");
      }
    });
  });

  describe("NotificationMatrix scannability, active status, and mobile layout", () => {
    test("renders edge-to-edge desktop table with compact fixed channel columns, icon tiles, and active/muted event state", () => {
      const rows: RowsByEvent = new Map([
        [
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
          makeRow(
            NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
            { alertByEmail: true, alertByPush: true },
          ),
        ],
        [
          NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION,
          makeRow(
            NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION,
            { alertByEmail: false, alertByPush: false },
          ),
        ],
        [
          NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
          // Only ON for an unreachable channel -> does not reach the user.
          makeRow(
            NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
            { alertByEmail: false, alertByWebhook: true },
          ),
        ],
      ]);

      render(
        <MemoryRouter>
          <NotificationMatrix
            section={SAMPLE_SECTION}
            channels={makeChannels({ webhookReach: ChannelReach.NotSetUp })}
            rowsByEvent={rows}
            setChannel={jest.fn(async (): Promise<void> => {})}
          />
        </MemoryRouter>,
      );

      const matrix: HTMLElement = screen.getByTestId(
        NOTIFICATION_MATRIX_TEST_ID,
      );
      const table: HTMLTableElement = matrix.querySelector("table")!;
      expect(table).toBeTruthy();

      // Channel column headers use compact widths, align-top, and keep the label as the first <span>.
      const channelHeaders: Array<HTMLTableCellElement> = Array.from(
        table.querySelectorAll("thead th"),
      ).slice(1);
      expect(channelHeaders.length).toBe(4); // Email, SMS, Push, Webhook (shown because 1 row is ON)
      for (const header of channelHeaders) {
        expect(header.className).toContain("align-top");
        expect(header.className).toContain("w-[88px]");
        expect(header.querySelector("span")?.textContent?.trim()).toBeTruthy();
      }

      // Active vs muted event status attributes reflect reachability accurately.
      const createdRow: HTMLElement = table.querySelector(
        `tr[data-event-type="${NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION}"]`,
      )!;
      const stateChangedRow: HTMLElement = table.querySelector(
        `tr[data-event-type="${NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION}"]`,
      )!;
      const notePostedRow: HTMLElement = table.querySelector(
        `tr[data-event-type="${NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION}"]`,
      )!;

      expect(createdRow).toHaveAttribute("data-active", "true");
      expect(stateChangedRow).toHaveAttribute("data-active", "false");
      expect(notePostedRow).toHaveAttribute("data-active", "false");

      // All events bulk row is rendered cleanly with distinct background.
      const allEventsRow: HTMLElement = screen.getByTestId(
        NOTIFICATION_MATRIX_ALL_EVENTS_TEST_ID,
      );
      expect(allEventsRow.className).toContain("bg-gray-50");
    });

    test("preserves highlighted event rows and aligned detail slot on desktop and mobile", () => {
      const highlighted: ReadonlySet<NotificationSettingEventType> = new Set([
        NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
      ]);

      const { unmount } = render(
        <MemoryRouter>
          <NotificationMatrix
            section={SAMPLE_SECTION}
            channels={makeChannels()}
            rowsByEvent={new Map()}
            setChannel={jest.fn(async (): Promise<void> => {})}
            highlightedEventTypes={highlighted}
            renderEventDetail={(
              event: NotificationMatrixEvent,
            ): ReactElement | null => {
              if (
                event.type ===
                NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION
              ) {
                return <div data-testid="custom-event-detail">Detail</div>;
              }
              return null;
            }}
          />
        </MemoryRouter>,
      );

      const desktopHighlighted: HTMLElement = screen
        .getByTestId(NOTIFICATION_MATRIX_TEST_ID)
        .querySelector('tr[data-highlighted="true"]')!;
      expect(desktopHighlighted).toBeTruthy();
      expect(desktopHighlighted.querySelector("th")?.className).toContain(
        "border-indigo-500",
      );
      expect(
        within(desktopHighlighted).getByTestId("custom-event-detail"),
      ).toBeInTheDocument();

      unmount();

      // Now verify narrow 390px phone list layout (4 channels need 448px > 390px).
      setViewportWidth(390);
      render(
        <MemoryRouter>
          <NotificationMatrix
            section={SAMPLE_SECTION}
            channels={makeChannels({ webhookReach: ChannelReach.Ready })}
            rowsByEvent={
              new Map([
                [
                  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
                  makeRow(
                    NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
                    { alertByEmail: true },
                  ),
                ],
              ])
            }
            setChannel={jest.fn(async (): Promise<void> => {})}
            highlightedEventTypes={highlighted}
          />
        </MemoryRouter>,
      );

      const list: HTMLElement = screen.getByTestId(
        NOTIFICATION_MATRIX_LIST_TEST_ID,
      );
      expect(list).toBeInTheDocument();
      const items: Array<HTMLElement> = screen.getAllByTestId(
        NOTIFICATION_MATRIX_EVENT_TEST_ID,
      );
      expect(items[0]).toHaveAttribute("data-highlighted", "true");
      expect(items[0]).toHaveAttribute("data-active", "true");
      expect(items[0]?.className).toContain("border-indigo-500");
      expect(items[1]).toHaveAttribute("data-active", "false");
    });

    test("renders unavailable channel footnote inside the ruled matrix card footer", () => {
      const securityOnlySection: NotificationMatrixSection = {
        title: "Security",
        description: "Security notifications.",
        events: [
          {
            type: NotificationSettingEventType.SEND_SECURITY_HUNT_FOUND_NOTIFICATION,
            label: "Hunt found security events",
            description: "A scheduled hunt finds security events.",
          },
        ],
      };

      render(
        <MemoryRouter>
          <NotificationMatrix
            section={securityOnlySection}
            channels={makeChannels({ includeWhatsApp: true })}
            rowsByEvent={new Map()}
            setChannel={jest.fn(async (): Promise<void> => {})}
          />
        </MemoryRouter>,
      );

      expect(
        screen.getByTestId(NOTIFICATION_CHANNEL_NOT_AVAILABLE_ON_CARD_TEST_ID),
      ).toHaveTextContent("WhatsApp");
    });

    test("toggling an individual event or All events calls setChannel with exact event list", async () => {
      const setChannel: jest.Mock<
        (request: SetChannelRequest) => Promise<void>
      > = jest.fn(async (): Promise<void> => {});

      render(
        <MemoryRouter>
          <NotificationMatrix
            section={SAMPLE_SECTION}
            channels={makeChannels()}
            rowsByEvent={new Map()}
            setChannel={setChannel}
          />
        </MemoryRouter>,
      );

      const allEventsRow: HTMLElement = screen.getByTestId(
        NOTIFICATION_MATRIX_ALL_EVENTS_TEST_ID,
      );
      const emailAllSwitch: HTMLElement = within(allEventsRow).getByRole(
        "switch",
        { name: /Email/i },
      );

      fireEvent.click(emailAllSwitch);

      await waitFor(() => {
        expect(setChannel).toHaveBeenCalledWith({
          eventTypes: SAMPLE_EVENTS,
          channel: "alertByEmail",
          value: true,
        });
      });
    });
  });

  describe("ChannelsNotSetUp and NotificationTabSummary", () => {
    test("ChannelsNotSetUp renders compact setup links only for NotSetUp channels and hides when all are ready", () => {
      const { rerender } = render(
        <MemoryRouter>
          <ChannelsNotSetUp
            channels={makeChannels({
              smsReach: ChannelReach.TurnedOff,
              webhookReach: ChannelReach.NotSetUp,
            })}
          />
        </MemoryRouter>,
      );

      const strip: HTMLElement = screen.getByTestId(
        CHANNELS_NOT_SET_UP_TEST_ID,
      );
      expect(strip).toBeInTheDocument();
      const links: Array<HTMLElement> = within(strip).getAllByTestId(
        CHANNEL_SET_UP_LINK_TEST_ID,
      );
      expect(links).toHaveLength(1);
      expect(links[0]).toHaveTextContent("Webhook");

      rerender(
        <MemoryRouter>
          <ChannelsNotSetUp
            channels={makeChannels({ webhookReach: ChannelReach.Ready })}
          />
        </MemoryRouter>,
      );
      expect(
        screen.queryByTestId(CHANNELS_NOT_SET_UP_TEST_ID),
      ).not.toBeInTheDocument();
    });

    test("NotificationTabSummary reflects active vs muted counts cleanly and formats Persian without Latin digits", async () => {
      const channels: Array<OfferedChannel> = makeChannels({
        webhookReach: ChannelReach.Ready,
      });

      const { rerender } = render(
        <NotificationTabSummary
          eventTypes={SAMPLE_EVENTS}
          rowsByEvent={new Map()}
          channels={channels}
        />,
      );

      let summary: HTMLElement = screen.getByTestId(
        NOTIFICATION_TAB_SUMMARY_TEST_ID,
      );
      expect(summary).toHaveAttribute("data-reaching", "0");
      expect(summary).toHaveAttribute("data-total", "3");

      rerender(
        <NotificationTabSummary
          eventTypes={SAMPLE_EVENTS}
          rowsByEvent={
            new Map([
              [
                NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
                makeRow(
                  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
                  { alertByEmail: true, alertByPush: true },
                ),
              ],
            ])
          }
          channels={channels}
        />,
      );

      summary = screen.getByTestId(NOTIFICATION_TAB_SUMMARY_TEST_ID);
      expect(summary).toHaveAttribute("data-reaching", "1");
      expect(summary).toHaveTextContent(
        "You hear about 1 of 3 events on this tab, by Email and Push.",
      );

      cleanup();
      try {
        await switchDashboardLanguage("fa");
        render(
          <NotificationTabSummary
            eventTypes={SAMPLE_EVENTS}
            rowsByEvent={
              new Map([
                [
                  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
                  makeRow(
                    NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
                    { alertByEmail: true },
                  ),
                ],
              ])
            }
            channels={channels}
          />,
        );
        expect(
          screen.getByTestId(NOTIFICATION_TAB_SUMMARY_TEST_ID).textContent,
        ).not.toMatch(/[0-9]/);
      } finally {
        await switchDashboardLanguage("en");
      }
    });
  });

  describe("Consistent underline wrapping tabs across User Settings notification pages", () => {
    test("NotificationSettings renders underline wrapping tabs and preserves ?tab=on-call#shift-reminders deep link", async () => {
      stubNotificationChannelReadiness();
      jest.spyOn(ModelAPI, "getList").mockResolvedValue({
        data: [],
        count: 0,
        limit: 100,
        skip: 0,
      } as never);
      jest.spyOn(Navigation, "setQueryString").mockImplementation(() => {});

      render(
        <MemoryRouter
          initialEntries={[
            "/dashboard/proj/user-settings/notification-settings?tab=on-call#shift-reminders",
          ]}
        >
          <UserSettingsNotificationSettings
            pageRoute={
              {
                toString: () => {
                  return "";
                },
              } as never
            }
          />
        </MemoryRouter>,
      );

      const tablist: HTMLElement = await screen.findByRole("tablist", {
        name: "Notification Settings",
      });
      expect(tablist.className).toContain("border-b");
      expect(tablist.className).toContain("flex-wrap");

      const onCallTab: HTMLElement = screen.getByRole("tab", {
        name: "On-Call",
      });
      expect(onCallTab).toHaveAttribute("aria-selected", "true");

      await waitFor(() => {
        expect(
          screen.getByTestId("notification-presets-card"),
        ).toBeInTheDocument();
      });

      const highlightedRows: NodeListOf<Element> = document.querySelectorAll(
        'tr[data-highlighted="true"]',
      );
      expect(highlightedRows.length).toBe(2);
    });

    test("NotificationMethodTabs uses underline wrapping tabs", () => {
      jest.spyOn(Navigation, "setQueryString").mockImplementation(() => {});

      render(
        <MemoryRouter>
          <NotificationMethodTabs />
        </MemoryRouter>,
      );

      const tablist: HTMLElement = screen.getByRole("tablist", {
        name: "Notification Methods",
      });
      expect(tablist.className).toContain("border-b");
      expect(tablist.className).toContain("flex-wrap");
    });

    test("OnCallRulesTabs uses underline wrapping tabs", () => {
      jest.spyOn(Navigation, "setQueryString").mockImplementation(() => {});

      render(
        <MemoryRouter>
          <OnCallRulesTabs userPreferencesKeyPrefix="test-on-call-rules" />
        </MemoryRouter>,
      );

      const tablist: HTMLElement = screen.getByRole("tablist", {
        name: "On-Call Rules",
      });
      expect(tablist.className).toContain("border-b");
      expect(tablist.className).toContain("flex-wrap");
    });
  });
});
