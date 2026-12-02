import React from "react";
import { Alert } from "react-native";
import {
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react-native";
import AddNoteModal from "../components/AddNoteModal";
import {
  LabelsManagerSheet,
  OwnersManagerSheet,
  PageOnCallSheet,
  SeverityPickerSheet,
} from "../components/CommanderActionSheets";
import MonitorDetailScreen from "./MonitorDetailScreen";
import { makeColor, makeMonitor } from "../__tests__/testSupport";
import type { MonitorItem } from "../api/types";

const mockFetchIncidentSeverities: jest.Mock = jest.fn();
const mockUpdateIncidentSeverity: jest.Mock = jest.fn();
const mockFetchRecordUserOwnerRows: jest.Mock = jest.fn();
const mockAddRecordUserOwner: jest.Mock = jest.fn();
const mockRemoveRecordUserOwner: jest.Mock = jest.fn();
const mockFetchRecordTeamOwnerRows: jest.Mock = jest.fn();
const mockAddRecordTeamOwner: jest.Mock = jest.fn();
const mockRemoveRecordTeamOwner: jest.Mock = jest.fn();
const mockUpdateRecordLabels: jest.Mock = jest.fn();
const mockFetchProjectOnCallPolicies: jest.Mock = jest.fn();
const mockExecuteOnCallPolicyForRecord: jest.Mock = jest.fn();
const mockFetchProjectUsers: jest.Mock = jest.fn();
const mockFetchTeams: jest.Mock = jest.fn();
const mockFetchLabels: jest.Mock = jest.fn();
const mockFetchRecordLabels: jest.Mock = jest.fn();
const mockSetMonitorDisabled: jest.Mock = jest.fn();

jest.mock("../api/incidentCommander", () => {
  return {
    isForbiddenError: (err: unknown): boolean => {
      return (
        Boolean(err) &&
        typeof err === "object" &&
        (err as { isAxiosError?: boolean }).isAxiosError === true &&
        (err as { response?: { status?: number } }).response?.status === 403
      );
    },
    fetchIncidentSeverities: (...args: unknown[]) => {
      return mockFetchIncidentSeverities(...args);
    },
    fetchAlertSeverities: (...args: unknown[]) => {
      return mockFetchIncidentSeverities(...args);
    },
    updateIncidentSeverity: (...args: unknown[]) => {
      return mockUpdateIncidentSeverity(...args);
    },
    updateAlertSeverity: (...args: unknown[]) => {
      return mockUpdateIncidentSeverity(...args);
    },
    fetchRecordUserOwnerRows: (...args: unknown[]) => {
      return mockFetchRecordUserOwnerRows(...args);
    },
    addRecordUserOwner: (...args: unknown[]) => {
      return mockAddRecordUserOwner(...args);
    },
    removeRecordUserOwner: (...args: unknown[]) => {
      return mockRemoveRecordUserOwner(...args);
    },
    fetchRecordTeamOwnerRows: (...args: unknown[]) => {
      return mockFetchRecordTeamOwnerRows(...args);
    },
    addRecordTeamOwner: (...args: unknown[]) => {
      return mockAddRecordTeamOwner(...args);
    },
    removeRecordTeamOwner: (...args: unknown[]) => {
      return mockRemoveRecordTeamOwner(...args);
    },
    updateRecordLabels: (...args: unknown[]) => {
      return mockUpdateRecordLabels(...args);
    },
    fetchProjectOnCallPolicies: (...args: unknown[]) => {
      return mockFetchProjectOnCallPolicies(...args);
    },
    executeOnCallPolicyForRecord: (...args: unknown[]) => {
      return mockExecuteOnCallPolicyForRecord(...args);
    },
  };
});

jest.mock("../api/recordFilters", () => {
  return {
    fetchTeams: (...args: unknown[]) => {
      return mockFetchTeams(...args);
    },
    fetchLabels: (...args: unknown[]) => {
      return mockFetchLabels(...args);
    },
  };
});

jest.mock("../api/recordPeople", () => {
  return {
    fetchRecordLabels: (...args: unknown[]) => {
      return mockFetchRecordLabels(...args);
    },
  };
});

jest.mock("../api/projectUsers", () => {
  return {
    fetchProjectUsers: (...args: unknown[]) => {
      return mockFetchProjectUsers(...args);
    },
  };
});

jest.mock("../api/monitors", () => {
  return {
    setMonitorActiveMonitoringDisabled: (...args: unknown[]) => {
      return mockSetMonitorDisabled(...args);
    },
  };
});

const mockMonitorData: { current: MonitorItem | null } = { current: null };
const mockRefetchMonitor: jest.Mock = jest.fn(async () => {
  return undefined;
});

jest.mock("../hooks/useMonitorDetail", () => {
  return {
    useMonitorDetail: () => {
      return {
        data: mockMonitorData.current,
        isLoading: false,
        isError: false,
        refetch: mockRefetchMonitor,
      };
    },
    useMonitorStatusTimeline: () => {
      return {
        data: [],
        isError: false,
        refetch: jest.fn(async () => {
          return undefined;
        }),
      };
    },
    useMonitorProbes: () => {
      return {
        data: [],
        isLoading: false,
        isError: false,
        refetch: jest.fn(async () => {
          return undefined;
        }),
      };
    },
    useMonitorFeed: () => {
      return {
        data: [],
        isError: false,
        refetch: jest.fn(async () => {
          return undefined;
        }),
      };
    },
  };
});

jest.mock("../hooks/useRecordOwnersAndLabels", () => {
  return {
    useRecordOwnersAndLabels: () => {
      return {
        owners: [],
        labels: [],
        isLoading: false,
        ownersFailed: false,
        refetch: jest.fn(async () => {
          return undefined;
        }),
      };
    },
  };
});

jest.mock("../hooks/useScreenPadding", () => {
  return {
    useScreenPadding: () => {
      return 40;
    },
  };
});

beforeEach(() => {
  jest.clearAllMocks();
});

describe("Public Status Page Update toggle in AddNoteModal", () => {
  test("switches between Internal Note and Public Update, displays reach preview, and submits with notifySubscribers", async () => {
    const onSubmit: jest.Mock = jest.fn();
    const onSubmitPublic: jest.Mock = jest.fn();

    await render(
      <AddNoteModal
        visible={true}
        onClose={jest.fn()}
        onSubmit={onSubmit}
        onSubmitPublic={onSubmitPublic}
        allowPublic={true}
        publicNoteReach={{ nothingSentReason: null }}
        isSubmitting={false}
      />,
    );

    expect(screen.getByTestId("note-visibility-toggle")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("note-visibility-public"));
    expect(
      screen.getByRole("header", { name: "Post Public Update" }),
    ).toBeTruthy();
    expect(screen.getByTestId("public-note-reach-card")).toBeTruthy();

    await fireEvent(
      screen.getByTestId("public-note-notify-switch"),
      "valueChange",
      false,
    );
    await fireEvent.changeText(
      screen.getByTestId("add-note-input"),
      "Checkout services are recovering.",
    );
    await fireEvent.press(screen.getByTestId("add-note-submit"));

    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSubmitPublic).toHaveBeenCalledWith(
      "Checkout services are recovering.",
      { notifySubscribers: false },
    );
  });

  test("explains when no monitors are linked so status page subscribers won't be reached", async () => {
    await render(
      <AddNoteModal
        visible={true}
        onClose={jest.fn()}
        onSubmit={jest.fn()}
        onSubmitPublic={jest.fn()}
        allowPublic={true}
        initialVisibility="public"
        publicNoteReach={{ nothingSentReason: "NoMonitors" }}
        isSubmitting={false}
      />,
    );

    expect(screen.getByText(/not linked to any monitors/i)).toBeTruthy();
    expect(screen.queryByTestId("public-note-notify-switch")).toBeNull();
  });
});

describe("CommanderActionSheets", () => {
  test("SeverityPickerSheet loads severities and updates severity", async () => {
    mockFetchIncidentSeverities.mockResolvedValue([
      {
        _id: "sev-1",
        name: "Critical",
        color: makeColor({ r: 239, g: 68, b: 68 }),
      },
      {
        _id: "sev-2",
        name: "Minor",
        color: makeColor({ r: 59, g: 130, b: 246 }),
      },
    ]);
    mockUpdateIncidentSeverity.mockResolvedValue(undefined);
    const onUpdated: jest.Mock = jest.fn();

    await render(
      <SeverityPickerSheet
        visible={true}
        kind="incident"
        projectId="proj-1"
        recordId="inc-1"
        currentSeverityId="sev-1"
        onUpdated={onUpdated}
        onClose={jest.fn()}
      />,
    );

    const minorOption: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("severity-option-sev-2");
    await fireEvent.press(minorOption);
    await fireEvent.press(screen.getByTestId("severity-picker-save"));

    await waitFor(() => {
      expect(mockUpdateIncidentSeverity).toHaveBeenCalledWith(
        "proj-1",
        "inc-1",
        "sev-2",
      );
      expect(onUpdated).toHaveBeenCalled();
    });
  });

  test("OwnersManagerSheet removes an existing owner and adds a new one", async () => {
    mockFetchRecordUserOwnerRows.mockResolvedValue([
      {
        ownerRowId: "row-1",
        userId: "u-1",
        name: "Alex Rivera",
        email: "alex@example.com",
      },
    ]);
    mockFetchRecordTeamOwnerRows.mockResolvedValue([]);
    mockFetchTeams.mockResolvedValue([{ _id: "team-1", name: "Checkout SRE" }]);
    mockAddRecordTeamOwner.mockResolvedValue(undefined);
    mockRemoveRecordTeamOwner.mockResolvedValue(undefined);
    mockFetchProjectUsers.mockResolvedValue([
      { userId: "u-1", name: "Alex Rivera", email: "alex@example.com" },
      { userId: "u-2", name: "Priya Patel", email: "priya@example.com" },
    ]);
    mockRemoveRecordUserOwner.mockResolvedValue(undefined);
    mockAddRecordUserOwner.mockResolvedValue(undefined);
    const onUpdated: jest.Mock = jest.fn();

    await render(
      <OwnersManagerSheet
        visible={true}
        kind="incident"
        projectId="proj-1"
        recordId="inc-1"
        onUpdated={onUpdated}
        onClose={jest.fn()}
      />,
    );

    const removeBtn: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("remove-owner-u-1");
    await fireEvent.press(removeBtn);

    await waitFor(() => {
      expect(mockRemoveRecordUserOwner).toHaveBeenCalledWith(
        "proj-1",
        "incident",
        "row-1",
      );
    });

    await fireEvent.press(screen.getByTestId("owners-add-button"));
    const pickPriya: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("user-option-u-2");
    await fireEvent.press(pickPriya);

    await waitFor(() => {
      expect(mockAddRecordUserOwner).toHaveBeenCalledWith(
        "proj-1",
        "incident",
        "inc-1",
        "u-2",
      );
    });
  });

  test("PageOnCallSheet triggers policy execution with observer option", async () => {
    const alertSpy: jest.SpyInstance = jest
      .spyOn(Alert, "alert")
      .mockImplementation(() => {
        return undefined;
      });
    mockFetchProjectOnCallPolicies.mockResolvedValue([
      {
        _id: "pol-1",
        name: "Database SRE",
        description: "Primary DBA rotation",
      },
    ]);
    mockExecuteOnCallPolicyForRecord.mockResolvedValue(undefined);

    await render(
      <PageOnCallSheet
        visible={true}
        kind="alert"
        projectId="proj-1"
        recordId="alert-9"
        onPaged={jest.fn()}
        onClose={jest.fn()}
      />,
    );

    const policyOption: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("policy-option-pol-1");
    // Explicit selection is required before Page Policy becomes enabled.
    expect(screen.getByTestId("page-oncall-confirm")).toBeDisabled();
    await fireEvent.press(policyOption);
    await fireEvent(
      screen.getByTestId("page-oncall-observer-switch"),
      "valueChange",
      true,
    );
    await fireEvent.press(screen.getByTestId("page-oncall-confirm"));

    await waitFor(() => {
      expect(mockExecuteOnCallPolicyForRecord).toHaveBeenCalledWith("proj-1", {
        kind: "alert",
        recordId: "alert-9",
        onCallDutyPolicyId: "pol-1",
        isObserverPage: true,
      });
    });
    alertSpy.mockRestore();
  });

  test("OwnersManagerSheet adds and removes team owners alongside user owners", async () => {
    mockFetchRecordUserOwnerRows.mockResolvedValue([]);
    mockFetchRecordTeamOwnerRows.mockResolvedValue([
      { ownerRowId: "trow-1", teamId: "team-1", name: "Checkout SRE" },
    ]);
    mockFetchProjectUsers.mockResolvedValue([]);
    mockFetchTeams.mockResolvedValue([
      { _id: "team-1", name: "Checkout SRE" },
      { _id: "team-2", name: "Platform Ops" },
    ]);
    mockRemoveRecordTeamOwner.mockResolvedValue(undefined);
    mockAddRecordTeamOwner.mockResolvedValue(undefined);
    const onUpdated: jest.Mock = jest.fn();

    await render(
      <OwnersManagerSheet
        visible={true}
        kind="incident"
        projectId="proj-1"
        recordId="inc-1"
        onUpdated={onUpdated}
        onClose={jest.fn()}
      />,
    );

    const removeTeamBtn: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("remove-team-owner-team-1");
    await fireEvent.press(removeTeamBtn);

    await waitFor(() => {
      expect(mockRemoveRecordTeamOwner).toHaveBeenCalledWith(
        "proj-1",
        "incident",
        "trow-1",
      );
    });

    await fireEvent.press(screen.getByTestId("owners-add-team-button"));
    await fireEvent.press(await screen.findByTestId("add-team-owner-team-2"));

    await waitFor(() => {
      expect(mockAddRecordTeamOwner).toHaveBeenCalledWith(
        "proj-1",
        "incident",
        "inc-1",
        "team-2",
      );
    });
  });

  test("LabelsManagerSheet toggles project labels and saves changes", async () => {
    mockFetchLabels.mockResolvedValue([
      { _id: "lbl-1", name: "Production" },
      { _id: "lbl-2", name: "Customer Impact" },
    ]);
    mockFetchRecordLabels.mockResolvedValue([
      { id: "lbl-1", name: "Production" },
    ]);
    mockUpdateRecordLabels.mockResolvedValue(undefined);
    const onUpdated: jest.Mock = jest.fn();
    const onClose: jest.Mock = jest.fn();

    await render(
      <LabelsManagerSheet
        visible={true}
        kind="incident"
        projectId="proj-1"
        recordId="inc-1"
        onUpdated={onUpdated}
        onClose={onClose}
      />,
    );

    const secondLabel: ReturnType<typeof screen.getByTestId> =
      await screen.findByTestId("label-option-lbl-2");
    expect(screen.getByTestId("labels-manager-save")).toBeDisabled();
    await fireEvent.press(secondLabel);
    expect(screen.getByTestId("labels-manager-save")).not.toBeDisabled();
    await fireEvent.press(screen.getByTestId("labels-manager-save"));

    await waitFor(() => {
      expect(mockUpdateRecordLabels).toHaveBeenCalledWith(
        "proj-1",
        "incident",
        "inc-1",
        ["lbl-1", "lbl-2"],
      );
      expect(onUpdated).toHaveBeenCalled();
      expect(onClose).toHaveBeenCalled();
    });
  });
});

describe("MonitorDetailScreen pause and resume", () => {
  test("confirms before pausing active monitoring and resumes directly when paused", async () => {
    const alertSpy: jest.SpyInstance = jest
      .spyOn(Alert, "alert")
      .mockImplementation(
        (
          _title: string,
          _msg?: string,
          buttons?: Array<{ text?: string; onPress?: () => void }>,
        ) => {
          const confirmBtn: { onPress?: () => void } | undefined =
            buttons?.find((b: { text?: string }) => {
              return b.text === "Pause Monitoring";
            });
          confirmBtn?.onPress?.();
        },
      );
    mockSetMonitorDisabled.mockResolvedValue(undefined);
    mockMonitorData.current = makeMonitor({
      _id: "mon-1",
      name: "Checkout API",
      disableActiveMonitoring: false,
    });

    const props: React.ComponentProps<typeof MonitorDetailScreen> = {
      route: { params: { monitorId: "mon-1", projectId: "proj-1" } },
    } as unknown as React.ComponentProps<typeof MonitorDetailScreen>;

    await render(<MonitorDetailScreen {...props} />);
    await fireEvent.press(
      screen.getByTestId("monitor-toggle-active-monitoring"),
    );

    await waitFor(() => {
      expect(mockSetMonitorDisabled).toHaveBeenCalledWith(
        "proj-1",
        "mon-1",
        true,
      );
      expect(mockRefetchMonitor).toHaveBeenCalled();
    });

    // Now test resuming a paused monitor (no confirmation dialog needed)
    jest.clearAllMocks();
    mockMonitorData.current = makeMonitor({
      _id: "mon-1",
      name: "Checkout API",
      disableActiveMonitoring: true,
    });
    await render(<MonitorDetailScreen {...props} />);
    await fireEvent.press(
      screen.getByTestId("monitor-toggle-active-monitoring"),
    );

    await waitFor(() => {
      expect(mockSetMonitorDisabled).toHaveBeenCalledWith(
        "proj-1",
        "mon-1",
        false,
      );
    });
    expect(alertSpy).not.toHaveBeenCalled();
    alertSpy.mockRestore();
  });
});
