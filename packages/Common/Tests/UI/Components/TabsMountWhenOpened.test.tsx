import { Tab } from "../../../UI/Components/Tabs/Tab";
import Tabs, {
  resetClaimedTabUrlParams,
} from "../../../UI/Components/Tabs/Tabs";
import MountWhenTabOpened from "../../../UI/Components/Tabs/MountWhenTabOpened";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React, { ReactElement, useEffect } from "react";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * #12429: A KEPT-MOUNTED TAB PANEL'S PARTS THAT WAIT FOR THE READER.
 *
 * The incident and alert pages keep their tab panels mounted, so what
 * reads the AI investigation's status on "Telemetry & AI" keeps the
 * header live while the reader is on "Overview & Timeline". That also
 * mounted the tab's telemetry charts, the monitor's summary and the
 * Runbooks tab's list on every open, each reading what it shows, for tabs
 * most readers never open - and the AI card itself (#12512). A
 * MountWhenTabOpened part is drawn the first time its tab is shown, and
 * kept from then on.
 */

// Each part's mounts and unmounts, by its name.
const mounts: Record<string, number> = {};
const unmounts: Record<string, number> = {};

function Part(props: { name: string }): ReactElement {
  useEffect(() => {
    mounts[props.name] = (mounts[props.name] || 0) + 1;

    return () => {
      unmounts[props.name] = (unmounts[props.name] || 0) + 1;
    };
  }, []);

  return <div data-testid={`part-${props.name}`}>{props.name}</div>;
}

function telemetryTabs(): Array<Tab> {
  return [
    {
      name: "Overview & Timeline",
      children: (
        <div>
          <Part name="feed" />
          <MountWhenTabOpened>
            <Part name="overview-extra" />
          </MountWhenTabOpened>
        </div>
      ),
    },
    {
      name: "Telemetry & AI",
      children: (
        <div className="space-y-6">
          <Part name="ai-status-reader" />
          <MountWhenTabOpened>
            <Part name="telemetry-snapshot" />
            <Part name="monitor-summary" />
          </MountWhenTabOpened>
        </div>
      ),
    },
    {
      name: "Runbooks",
      children: (
        <MountWhenTabOpened>
          <Part name="runbooks" />
        </MountWhenTabOpened>
      ),
    },
  ];
}

function renderTabs(
  props: Partial<React.ComponentProps<typeof Tabs>> = {},
): ReturnType<typeof render> {
  return render(
    <Tabs
      label="Incident sections"
      keepPanelsMounted={true}
      tabs={telemetryTabs()}
      onTabChange={() => {}}
      {...props}
    />,
  );
}

function tab(name: string): HTMLElement {
  return screen.getByRole("tab", { name });
}

beforeEach(() => {
  resetClaimedTabUrlParams();
  window.history.replaceState(null, "", "/");
  for (const record of [mounts, unmounts]) {
    for (const key of Object.keys(record)) {
      delete record[key];
    }
  }
});

afterEach(() => {
  cleanup();
  resetClaimedTabUrlParams();
  window.history.replaceState(null, "", "/");
});

describe("a kept-mounted tab panel's parts that wait for the reader", () => {
  test("on load: the shown tab is whole, a hidden tab's other parts are mounted, its waiting parts are not", () => {
    renderTabs();

    expect(mounts).toEqual({
      feed: 1,
      "overview-extra": 1,
      // Hidden, and mounted with the page: it keeps the header live.
      "ai-status-reader": 1,
    });
    expect(screen.getByTestId("part-ai-status-reader")).not.toBeVisible();
    expect(screen.queryByTestId("part-telemetry-snapshot")).toBeNull();
    expect(screen.queryByTestId("part-monitor-summary")).toBeNull();
    expect(screen.queryByTestId("part-runbooks")).toBeNull();
  });

  test("opening a tab mounts its waiting parts, once; going away and back keeps them, hidden in between", () => {
    renderTabs();

    fireEvent.click(tab("Telemetry & AI"));

    expect(screen.getByTestId("part-telemetry-snapshot")).toBeVisible();
    expect(screen.getByTestId("part-monitor-summary")).toBeVisible();
    // Runbooks still has not been opened.
    expect(screen.queryByTestId("part-runbooks")).toBeNull();

    fireEvent.click(tab("Overview & Timeline"));

    expect(screen.getByTestId("part-telemetry-snapshot")).not.toBeVisible();

    fireEvent.click(tab("Telemetry & AI"));
    fireEvent.click(tab("Runbooks"));
    fireEvent.click(tab("Telemetry & AI"));

    expect(screen.getByTestId("part-telemetry-snapshot")).toBeVisible();
    expect(screen.getByTestId("part-runbooks")).not.toBeVisible();
    expect(mounts).toEqual({
      feed: 1,
      "overview-extra": 1,
      "ai-status-reader": 1,
      "telemetry-snapshot": 1,
      "monitor-summary": 1,
      runbooks: 1,
    });
    expect(unmounts).toEqual({});
  });

  test("a tab moved to by the keyboard is opened too", () => {
    renderTabs();

    fireEvent.keyDown(tab("Overview & Timeline"), { key: "End" });

    expect(screen.getByTestId("part-runbooks")).toBeVisible();
    expect(screen.queryByTestId("part-telemetry-snapshot")).toBeNull();
  });

  test("a page that opens on a tab, from its address or its first tab, mounts that tab's parts at once", () => {
    window.history.replaceState(null, "", "/?tab=runbooks");

    renderTabs();

    expect(screen.getByTestId("part-runbooks")).toBeVisible();
    expect(screen.queryByTestId("part-overview-extra")).toBeNull();

    cleanup();
    resetClaimedTabUrlParams();
    window.history.replaceState(null, "", "/");

    renderTabs({ initialTabName: "Telemetry & AI", urlParamKey: false });

    expect(screen.getByTestId("part-telemetry-snapshot")).toBeVisible();
    expect(screen.queryByTestId("part-overview-extra")).toBeNull();
  });

  test("a tab the page selects mounts its parts before onTabChange runs, so an action waiting for the tab finds them", () => {
    const foundWhenChanged: Array<string> = [];
    /*
     * And their effects have run: a part drawn then is already listening
     * for what the action announces, as the AI card listens for its report
     * to be opened by the header's "View report" (#12512).
     */
    const mountedWhenChanged: Array<number> = [];
    const onTabChange: (changed: Tab) => void = (changed: Tab): void => {
      foundWhenChanged.push(
        `${changed.name}: ${document.querySelector('[data-testid="part-monitor-summary"]') ? "summary" : "nothing"}`,
      );
      mountedWhenChanged.push(mounts["monitor-summary"] || 0);
    };

    const { rerender } = renderTabs({ onTabChange });

    rerender(
      <Tabs
        label="Incident sections"
        keepPanelsMounted={true}
        tabs={telemetryTabs()}
        onTabChange={onTabChange}
        selectedTabName="Telemetry & AI"
      />,
    );

    expect(foundWhenChanged).toEqual([
      "Overview & Timeline: nothing",
      "Telemetry & AI: summary",
    ]);
    expect(mountedWhenChanged).toEqual([0, 1]);
  });

  test("outside a kept-mounted panel, the parts are drawn at once", () => {
    render(
      <Tabs
        label="Sections"
        tabs={telemetryTabs()}
        onTabChange={() => {}}
        initialTabName="Telemetry & AI"
        urlParamKey={false}
      />,
    );

    // Only the shown panel is mounted, whole.
    expect(screen.getByTestId("part-telemetry-snapshot")).toBeVisible();
    expect(screen.queryByTestId("part-feed")).toBeNull();

    cleanup();

    render(
      <MountWhenTabOpened>
        <Part name="anywhere" />
      </MountWhenTabOpened>,
    );

    expect(screen.getByTestId("part-anywhere")).toBeVisible();
  });

  test("a part's state survives its tab being hidden and shown again", () => {
    function Counter(): ReactElement {
      const [count, setCount] = React.useState<number>(0);

      return (
        <button
          type="button"
          onClick={() => {
            setCount(count + 1);
          }}
        >
          {`Clicked ${count}`}
        </button>
      );
    }

    render(
      <Tabs
        label="Sections"
        keepPanelsMounted={true}
        urlParamKey={false}
        onTabChange={() => {}}
        tabs={[
          { name: "First", children: <div>first</div> },
          {
            name: "Second",
            children: (
              <MountWhenTabOpened>
                <Counter />
              </MountWhenTabOpened>
            ),
          },
        ]}
      />,
    );

    fireEvent.click(tab("Second"));
    fireEvent.click(screen.getByRole("button", { name: "Clicked 0" }));
    fireEvent.click(tab("First"));
    fireEvent.click(tab("Second"));

    expect(screen.getByRole("button", { name: "Clicked 1" })).toBeVisible();
  });
});
