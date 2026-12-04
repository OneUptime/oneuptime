import "@testing-library/jest-dom";
import { act, cleanup, render, screen } from "@testing-library/react";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React, { ReactElement } from "react";

/*
 * A BOARD'S REFRESH READS ONLY THE WIDGETS ON SCREEN (#12438).
 *
 * The dashboard canvas, rendered for real, holding Value widgets made to
 * send one read through the browser's API client each time the refresh
 * count they are handed changes, as the dashboard's widgets do. The
 * browser's IntersectionObserver is a stand-in that says what the test
 * says is on screen.
 *
 * A widget off screen keeps the count it had: the board's refreshes send
 * nothing for it. Back on screen, it reads once if it missed a refresh,
 * however many it missed. A playlist's turn reads every widget, on screen
 * or not, so the board it draws out of sight ahead of its turn is up to
 * date when the turn comes. The canvas is shared by the dashboard and the
 * public dashboard, so this holds on both.
 */

jest.setTimeout(120000);

// The Value widget: one read for each refresh count it is handed.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardValueComponent",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    const apiModule: { default: typeof BaseAPIType } = jest.requireActual(
      "../../../UI/Utils/API/API",
    ) as { default: typeof BaseAPIType };
    const urlModule: { default: typeof URLType } = jest.requireActual(
      "../../../Types/API/URL",
    ) as { default: typeof URLType };

    return {
      __esModule: true,
      default: (props: {
        componentId: { toString: () => string };
        refreshTick?: number | undefined;
      }): ReactElement => {
        const widgetId: string = props.componentId.toString();

        reactModule.useEffect(() => {
          apiModule.default
            .post({
              url: urlModule.default.fromString(
                "https://oneuptime.test/api/widget-read",
              ),
              data: { widget: widgetId },
            })
            .catch(() => {
              return undefined;
            });
        }, [props.refreshTick]);

        return reactModule.createElement("div", {
          "data-testid": `value-widget-${widgetId}`,
          "data-refresh-tick": String(props.refreshTick ?? 0),
        });
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/ArgumentsForm",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;

    return {
      __esModule: true,
      default: () => {
        return reactModule.createElement("div", {
          "data-testid": "arguments-form-stub",
        });
      },
    };
  },
);

import type BaseAPIType from "../../../UI/Utils/API/API";
import type URLType from "../../../Types/API/URL";
import CoreAPI, { APIFetchOptions } from "../../../Utils/API";
import DashboardCanvas from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/Index";
import { preloadDashboardWidgets } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";

const TOP_ID: string = "550e8400-e29b-41d4-a716-446655440101";
const MIDDLE_ID: string = "550e8400-e29b-41d4-a716-446655440102";
const BOTTOM_ID: string = "550e8400-e29b-41d4-a716-446655440103";

function valueWidget(id: string, top: number): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: new ObjectID(id),
    componentType: DashboardComponentType.Value,
    topInDashboardUnits: top,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 4,
    heightInDashboardUnits: 3,
    minWidthInDashboardUnits: 1,
    minHeightInDashboardUnits: 1,
    arguments: {},
  };
}

const BOARD: DashboardViewConfig = {
  _type: ObjectType.DashboardViewConfig,
  heightInDashboardUnits: 40,
  components: [
    valueWidget(TOP_ID, 0),
    valueWidget(MIDDLE_ID, 12),
    valueWidget(BOTTOM_ID, 30),
  ],
};

const PAST_HOUR: RangeStartAndEndDateTime = { range: TimeRange.PAST_ONE_HOUR };

function canvas(
  refreshTick: number,
  isPlayback: boolean = false,
): ReactElement {
  return (
    <DashboardCanvas
      dashboardViewConfig={BOARD}
      onDashboardViewConfigChange={() => {}}
      isEditMode={false}
      currentTotalDashboardWidthInPx={1200}
      onComponentSelected={() => {}}
      onComponentUnselected={() => {}}
      selectedComponentId={null}
      metrics={{ metricTypes: [], telemetryAttributes: [] }}
      dashboardStartAndEndDate={PAST_HOUR}
      refreshTick={refreshTick}
      isPlayback={isPlayback}
    />
  );
}

// The reads each widget has sent.
let readsByWidget: Map<string, number> = new Map<string, number>();

function readsOf(id: string): number {
  return readsByWidget.get(id) || 0;
}

function tickShownBy(id: string): string | null {
  return screen
    .getByTestId(`value-widget-${id}`)
    .getAttribute("data-refresh-tick");
}

class FakeIntersectionObserver {
  public static instances: Array<FakeIntersectionObserver> = [];

  public readonly callback: IntersectionObserverCallback;
  public readonly observed: Set<Element> = new Set<Element>();

  public constructor(callback: IntersectionObserverCallback) {
    this.callback = callback;
    FakeIntersectionObserver.instances.push(this);
  }

  public observe(element: Element): void {
    this.observed.add(element);
  }

  public unobserve(element: Element): void {
    this.observed.delete(element);
  }

  public disconnect(): void {
    this.observed.clear();
  }

  public takeRecords(): Array<IntersectionObserverEntry> {
    return [];
  }
}

// What the browser says: these widgets' boxes are on screen, or not.
function sayOnScreen(places: Array<[string, boolean]>): void {
  const observer: FakeIntersectionObserver | undefined =
    FakeIntersectionObserver.instances[
      FakeIntersectionObserver.instances.length - 1
    ];

  if (!observer) {
    throw new Error("No IntersectionObserver was made");
  }

  const entries: Array<IntersectionObserverEntry> = places.map(
    (place: [string, boolean]) => {
      const widget: HTMLElement = screen.getByTestId(
        `value-widget-${place[0]}`,
      );
      const box: Element | undefined = Array.from(observer.observed).find(
        (element: Element) => {
          return element.contains(widget);
        },
      );

      if (!box) {
        throw new Error(`The box of widget ${place[0]} is not watched`);
      }

      return {
        target: box,
        isIntersecting: place[1],
      } as unknown as IntersectionObserverEntry;
    },
  );

  act(() => {
    observer.callback(entries, observer as unknown as IntersectionObserver);
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let turn: number = 0; turn < 10; turn++) {
      await Promise.resolve();
    }
  });
}

class FakeResizeObserver {
  private callback: ResizeObserverCallback;

  public constructor(callback: ResizeObserverCallback) {
    this.callback = callback;
  }

  public observe(): void {
    this.callback(
      [{ contentRect: { width: 800 } } as unknown as ResizeObserverEntry],
      this as unknown as ResizeObserver,
    );
  }

  public unobserve(): void {
    // Nothing to stop observing.
  }

  public disconnect(): void {
    // Nothing to disconnect.
  }
}

const globalScope: Record<string, unknown> = globalThis as unknown as Record<
  string,
  unknown
>;
const ORIGINAL_RESIZE_OBSERVER: unknown = globalScope["ResizeObserver"];
const ORIGINAL_INTERSECTION_OBSERVER: unknown =
  globalScope["IntersectionObserver"];

beforeAll(async () => {
  globalScope["ResizeObserver"] = FakeResizeObserver;
  await preloadDashboardWidgets([DashboardComponentType.Value]);
});

afterAll(() => {
  globalScope["ResizeObserver"] = ORIGINAL_RESIZE_OBSERVER;
});

beforeEach(() => {
  readsByWidget = new Map<string, number>();
  FakeIntersectionObserver.instances = [];
  globalScope["IntersectionObserver"] = FakeIntersectionObserver;

  // Where each read would go out: counted, and answered at once.
  jest.spyOn(CoreAPI, "fetch").mockImplementation(((
    options: APIFetchOptions,
  ) => {
    const widget: string = String((options.data as JSONObject)["widget"]);
    readsByWidget.set(widget, readsOf(widget) + 1);
    return Promise.resolve(new HTTPResponse<JSONObject>(200, {}, {}));
  }) as never);
});

afterEach(() => {
  cleanup();
  globalScope["IntersectionObserver"] = ORIGINAL_INTERSECTION_OBSERVER;
  jest.restoreAllMocks();
});

describe("a board's refresh reads only the widgets on screen", () => {
  test("a widget off screen sends nothing on a refresh, and reads once when it comes back", async () => {
    const { rerender } = render(canvas(0));
    await settle();

    // Every widget reads for its first draw, wherever it is.
    expect([readsOf(TOP_ID), readsOf(MIDDLE_ID), readsOf(BOTTOM_ID)]).toEqual([
      1, 1, 1,
    ]);

    sayOnScreen([
      [TOP_ID, true],
      [MIDDLE_ID, false],
      [BOTTOM_ID, false],
    ]);

    for (const tick of [1, 2, 3]) {
      rerender(canvas(tick));
      await settle();
    }

    // The top widget read on each of the three refreshes; the others on none.
    expect([readsOf(TOP_ID), readsOf(MIDDLE_ID), readsOf(BOTTOM_ID)]).toEqual([
      4, 1, 1,
    ]);
    expect(tickShownBy(TOP_ID)).toBe("3");
    expect(tickShownBy(MIDDLE_ID)).toBe("0");
    expect(tickShownBy(BOTTOM_ID)).toBe("0");

    // Scrolled to the middle one: it reads once, for the latest refresh.
    sayOnScreen([[MIDDLE_ID, true]]);
    await settle();

    expect(readsOf(MIDDLE_ID)).toBe(2);
    expect(tickShownBy(MIDDLE_ID)).toBe("3");
    expect(readsOf(BOTTOM_ID)).toBe(1);
  });

  test("back on screen without having missed a refresh, a widget sends nothing", async () => {
    const { rerender } = render(canvas(0));
    await settle();

    rerender(canvas(1));
    await settle();
    expect(readsOf(BOTTOM_ID)).toBe(2);

    sayOnScreen([[BOTTOM_ID, false]]);
    sayOnScreen([[BOTTOM_ID, true]]);
    await settle();

    expect(readsOf(BOTTOM_ID)).toBe(2);
    expect(tickShownBy(BOTTOM_ID)).toBe("1");
  });

  test("a widget that leaves the screen as a refresh comes keeps what it had", async () => {
    const { rerender } = render(canvas(0));
    await settle();

    sayOnScreen([[BOTTOM_ID, false]]);
    rerender(canvas(1));
    await settle();

    expect(readsOf(BOTTOM_ID)).toBe(1);
    expect(tickShownBy(BOTTOM_ID)).toBe("0");
    expect(readsOf(TOP_ID)).toBe(2);
  });

  test("on screen until the browser says otherwise: a refresh before it does reads every widget", async () => {
    const { rerender } = render(canvas(0));
    await settle();

    rerender(canvas(1));
    await settle();

    expect([readsOf(TOP_ID), readsOf(MIDDLE_ID), readsOf(BOTTOM_ID)]).toEqual([
      2, 2, 2,
    ]);
  });

  test("a playlist's turn reads every widget on every refresh, on screen or not", async () => {
    const { rerender } = render(canvas(0, true));
    await settle();

    // Nothing is watched: no widget of a turn waits to be seen.
    expect(
      FakeIntersectionObserver.instances.reduce(
        (count: number, observer: FakeIntersectionObserver) => {
          return count + observer.observed.size;
        },
        0,
      ),
    ).toBe(0);

    rerender(canvas(1, true));
    await settle();
    rerender(canvas(2, true));
    await settle();

    expect([readsOf(TOP_ID), readsOf(MIDDLE_ID), readsOf(BOTTOM_ID)]).toEqual([
      3, 3, 3,
    ]);
  });

  test("where the browser cannot say what is on screen, every widget reads on every refresh, as before", async () => {
    delete globalScope["IntersectionObserver"];

    const { rerender } = render(canvas(0));
    await settle();
    rerender(canvas(1));
    await settle();

    expect([readsOf(TOP_ID), readsOf(MIDDLE_ID), readsOf(BOTTOM_ID)]).toEqual([
      2, 2, 2,
    ]);
  });

  test("one observer watches every widget's box", async () => {
    render(canvas(0));
    await settle();

    expect(FakeIntersectionObserver.instances).toHaveLength(1);
    expect(FakeIntersectionObserver.instances[0]!.observed.size).toBe(3);
  });
});
