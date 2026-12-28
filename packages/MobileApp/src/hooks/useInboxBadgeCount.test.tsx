import React from "react";
import { Text } from "react-native";
import { act, render, screen, waitFor } from "@testing-library/react-native";
import { QueryClient } from "@tanstack/react-query";
import {
  formatInboxBadge,
  useInboxBadgeCount,
  useInboxCategoryCounts,
} from "./useInboxBadgeCount";
import {
  createQueryWrapper,
  createTestQueryClient,
} from "../__tests__/testSupport";

const mockSelectedProjectId: { current: string | null } = { current: "proj-1" };
const mockFetchIncidents: jest.Mock = jest.fn();
const mockFetchAlerts: jest.Mock = jest.fn();
const mockFetchIncidentStates: jest.Mock = jest.fn();
const mockFetchAlertStates: jest.Mock = jest.fn();

jest.mock("./useProject", () => {
  return {
    useSelectedProjectId: () => {
      return mockSelectedProjectId.current;
    },
  };
});

jest.mock("../api/incidents", () => {
  return {
    fetchIncidents: (...args: unknown[]) => {
      return mockFetchIncidents(...args);
    },
    fetchIncidentStates: (...args: unknown[]) => {
      return mockFetchIncidentStates(...args);
    },
  };
});

jest.mock("../api/alerts", () => {
  return {
    fetchAlerts: (...args: unknown[]) => {
      return mockFetchAlerts(...args);
    },
    fetchAlertStates: (...args: unknown[]) => {
      return mockFetchAlertStates(...args);
    },
  };
});

function BadgeProbe(): React.JSX.Element {
  const count: number = useInboxBadgeCount();
  return <Text testID="badge-count">{String(count)}</Text>;
}

describe("useInboxBadgeCount", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    mockSelectedProjectId.current = "proj-1";
    mockFetchIncidents.mockResolvedValue({ data: [], count: 3 });
    mockFetchAlerts.mockResolvedValue({ data: [], count: 4 });
    mockFetchIncidentStates.mockResolvedValue([]);
    mockFetchAlertStates.mockResolvedValue([]);
  });

  test("formatInboxBadge formats counts and caps above 99", () => {
    expect(formatInboxBadge(0)).toBeUndefined();
    expect(formatInboxBadge(-1)).toBeUndefined();
    expect(formatInboxBadge(7)).toBe(7);
    expect(formatInboxBadge(99)).toBe(99);
    expect(formatInboxBadge(100)).toBe("99+");
  });

  test("returns 0 safely when rendered outside QueryClientProvider", async () => {
    await render(<BadgeProbe />);
    expect(screen.getByTestId("badge-count").props.children).toBe("0");
  });

  test("sums live active incident and alert counts and updates when cache changes", async () => {
    const client: QueryClient = createTestQueryClient();
    const Wrapper: React.ComponentType<{ children: React.ReactNode }> =
      createQueryWrapper(client);

    await render(
      <Wrapper>
        <BadgeProbe />
      </Wrapper>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("badge-count").props.children).toBe("7");
    });

    await act(async () => {
      client.setQueryData(["incidents", "unresolved-count", "proj-1"], {
        data: [],
        count: 1,
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("badge-count").props.children).toBe("5");
    });
  });

  test("includes cached open security case counts without issuing a new security request", async () => {
    const client: QueryClient = new QueryClient({
      defaultOptions: {
        queries: {
          retry: false,
          gcTime: 1000,
          staleTime: 0,
        },
      },
    });
    const Wrapper: React.ComponentType<{ children: React.ReactNode }> =
      createQueryWrapper(client);

    function CategoryProbe(): React.JSX.Element {
      const counts: {
        incidents: number;
        alerts: number;
        security: number;
      } = useInboxCategoryCounts();
      const total: number = useInboxBadgeCount();
      return (
        <Text testID="category-counts">
          {`${counts.incidents}/${counts.alerts}/${counts.security}/${total}`}
        </Text>
      );
    }

    const { unmount } = await render(
      <Wrapper>
        <CategoryProbe />
      </Wrapper>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("category-counts").props.children).toBe(
        "3/4/0/7",
      );
    });

    await act(async () => {
      client.setQueryData(["security-cases-open-count", "proj-1"], 2);
    });

    await waitFor(() => {
      expect(screen.getByTestId("category-counts").props.children).toBe(
        "3/4/2/9",
      );
    });

    await unmount();
    client.clear();
  });
});
