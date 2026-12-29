import "@testing-library/jest-dom";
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
import { Mock } from "jest-mock";
import {
  act,
  cleanup,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import React, { FunctionComponent, ReactElement } from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";

/*
 * WHAT A MARKER OF THE NETWORK MAP STANDS FOR (#22004).
 *
 * On a dashboard a marker of several sites was a dead end: a number, a
 * browser tooltip of names that said nothing of how each site is, and a
 * press that did nothing. It says now, as the Network Map page does, how
 * each of its sites is, the worst first, under the pointer and on the
 * keyboard's focus, and a press opens the list of them.
 *
 * The widget is drawn as a board and as a public dashboard draw it, and the
 * page's map on its own; both draw the same card and the same list. The
 * widget settings' live preview is DashboardWidgetPreviewListLinks'.
 */

type ListResponse = { data: Array<Record<string, unknown>>; count: number };

const listMock: Mock<() => Promise<ListResponse>> =
  jest.fn<() => Promise<ListResponse>>();

// Lazy dereference: jest.mock factories are hoisted above these assignments.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: () => {
        return listMock();
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("44444444-4444-4444-8444-444444444444");
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyErrorMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

// The land the markers lie on: none, and nothing to fetch.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/Geo/WorldGeometry",
  () => {
    return {
      __esModule: true,
      getCachedGeometryFeatures: () => {
        return [];
      },
      loadGeometryFeatures: () => {
        return Promise.resolve([]);
      },
    };
  },
);

import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import DashboardNetworkMapComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardNetworkMapComponent";
import {
  PublicDashboardContext,
  setPublicDashboardContext,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import SiteGeoMap, {
  ComponentProps as SiteGeoMapProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteGeoMap";
import { MapSiteView } from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteHierarchyTypes";
import URL from "../../../Types/API/URL";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import Navigation from "../../../UI/Utils/Navigation";
import { emptyDeviceHealthCounts } from "../../../Utils/NetworkDevice/DeviceHealthStateUtil";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

const LANGUAGES: ReadonlyArray<string> = ["en", "fa"];

type HealthWord = "Operational" | "Degraded" | "Offline" | null;

interface SiteInput {
  name: string;
  status: HealthWord;
  latitude: number;
  longitude: number;
}

const AMSTERDAM: { latitude: number; longitude: number } = {
  latitude: 52.37,
  longitude: 4.9,
};

/*
 * Seven sites of one city, whose marker they share on a map of the world,
 * handed over in no order, and one site on the other side of it.
 */
const SITES: ReadonlyArray<SiteInput> = [
  { name: "Centrum", status: "Operational", ...AMSTERDAM },
  { name: "Noord", status: "Offline", ...AMSTERDAM },
  { name: "Zuidas", status: null, ...AMSTERDAM },
  { name: "Buitenveldert", status: "Operational", ...AMSTERDAM },
  { name: "IJburg", status: "Degraded", ...AMSTERDAM },
  { name: "Diemen", status: "Offline", ...AMSTERDAM },
  { name: "Oost", status: "Operational", ...AMSTERDAM },
  {
    name: "Sydney",
    status: "Operational",
    latitude: -33.87,
    longitude: 151.21,
  },
];

// The worst first, and by name among equals; no status is no bad news.
const WORST_FIRST: ReadonlyArray<string> = [
  "Diemen",
  "Noord",
  "IJburg",
  "Buitenveldert",
  "Centrum",
  "Oost",
  "Zuidas",
];

function idOf(name: string): string {
  const index: number = SITES.findIndex((site: SiteInput): boolean => {
    return site.name === name;
  });

  return `5e000000-0000-4000-8000-00000000000${index}`;
}

// What the widget reads of each site.
function rows(): Array<Record<string, unknown>> {
  return SITES.map((site: SiteInput): Record<string, unknown> => {
    return {
      _id: idOf(site.name),
      name: site.name,
      latitude: site.latitude,
      longitude: site.longitude,
      networkSiteType: { name: "Store" },
      currentMonitorStatus: site.status
        ? {
            name: site.status,
            isOperationalState: site.status === "Operational",
            isOfflineState: site.status === "Offline",
          }
        : undefined,
    };
  });
}

// What the page's map is handed for the same sites.
function siteViews(): Array<MapSiteView> {
  return SITES.map((site: SiteInput): MapSiteView => {
    return {
      id: idOf(site.name),
      name: site.name,
      siteType: "Store",
      isUnitLevel: true,
      latitude: site.latitude,
      longitude: site.longitude,
      statusPriority: 1,
      isOperational: site.status ? site.status === "Operational" : null,
      isOffline: site.status ? site.status === "Offline" : null,
      parentBreadcrumb: "Netherlands",
      isContainer: false,
      isDerivedLocation: false,
      locatedDescendantCount: 0,
      unlocatedDescendantCount: 0,
      childSiteCount: 0,
      totalUnits: 1,
      operationalUnits: site.status === "Operational" ? 1 : 0,
      degradedUnits: site.status === "Degraded" ? 1 : 0,
      offlineUnits: site.status === "Offline" ? 1 : 0,
      // Two devices, and with a status four monitors, all of them well.
      deviceStats: { ...emptyDeviceHealthCounts(), total: 2, healthy: 2 },
      monitorStats: site.status
        ? { ...emptyDeviceHealthCounts(), total: 4, healthy: 4 }
        : emptyDeviceHealthCounts(),
    };
  });
}

const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-000000022004",
);

type WidgetElement = FunctionComponent<
  DashboardBaseComponentProps & { component: DashboardBaseComponent }
>;

function widget(): ReactElement {
  const Element: WidgetElement =
    DashboardNetworkMapComponentElement as unknown as WidgetElement;

  return (
    <MemoryRouter>
      <Element
        componentId={COMPONENT_ID}
        key={COMPONENT_ID.toString()}
        isEditMode={false}
        isSelected={false}
        onComponentUpdate={() => {}}
        totalCurrentDashboardWidthInPx={1280}
        dashboardCanvasTopInPx={0}
        dashboardCanvasLeftInPx={0}
        dashboardCanvasWidthInPx={1280}
        dashboardCanvasHeightInPx={800}
        dashboardComponentHeightInPx={400}
        dashboardComponentWidthInPx={640}
        dashboardViewConfig={{
          _type: ObjectType.DashboardViewConfig,
          components: [],
          heightInDashboardUnits: 12,
        }}
        dashboardStartAndEndDate={{ range: TimeRange.PAST_ONE_HOUR }}
        metricTypes={[]}
        refreshTick={0}
        variables={[]}
        dashboardId="d0000000-0000-4000-8000-000000022004"
        component={
          {
            _type: ObjectType.DashboardComponent,
            componentId: COMPONENT_ID,
            componentType: DashboardComponentType.NetworkMap,
            topInDashboardUnits: 0,
            leftInDashboardUnits: 0,
            widthInDashboardUnits: 8,
            heightInDashboardUnits: 6,
            minWidthInDashboardUnits: 4,
            minHeightInDashboardUnits: 3,
            arguments: {},
          } as unknown as DashboardBaseComponent
        }
      />
    </MemoryRouter>
  );
}

// The marker of the seven, and the one of Sydney.
interface Markers {
  several: HTMLElement;
  one: HTMLElement;
}

function markersOf(all: ReadonlyArray<HTMLElement>): Markers {
  expect(all).toHaveLength(2);

  const [several, one]: Array<HTMLElement> = [...all].sort(
    (a: HTMLElement, b: HTMLElement): number => {
      return (
        (b.textContent || "").length - (a.textContent || "").length ||
        (b.getAttribute("aria-label") || "").length -
          (a.getAttribute("aria-label") || "").length
      );
    },
  );

  return { several: several!, one: one! };
}

async function drawWidget(): Promise<Markers> {
  render(widget());

  return markersOf(await screen.findAllByTestId("network-map-widget-marker"));
}

const PUBLIC_DASHBOARD: PublicDashboardContext = {
  dashboardId: new ObjectID("d0000000-0000-4000-8000-000000022004"),
  apiUrl: URL.fromString("https://status.example.com/public-dashboard-api"),
  postJSON: () => {
    return Promise.reject(new Error("Nothing is posted here."));
  },
  apiClient: {} as PublicDashboardContext["apiClient"],
};

let navigateSpy: ReturnType<typeof jest.spyOn>;

function placesOpened(): Array<string> {
  return navigateSpy.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

// The names a card or a list gives, in the order it gives them.
function namesIn(element: HTMLElement): Array<string> {
  return within(element)
    .getAllByRole("listitem")
    .map((item: HTMLElement): string => {
      return (
        SITES.find((site: SiteInput): boolean => {
          return (item.textContent || "").startsWith(site.name);
        })?.name || ""
      );
    });
}

function list(): HTMLElement {
  return screen.getByTestId("site-marker-list");
}

async function inLanguage(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of LANGUAGES) {
    resources[language] = { translation: readDashboardLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(async () => {
  listMock.mockReset();
  listMock.mockResolvedValue({ data: rows(), count: SITES.length });
  navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {
    return undefined;
  });
  setPublicDashboardContext(null);
  window.localStorage.clear();
  await inLanguage("en");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  setPublicDashboardContext(null);
  window.localStorage.clear();
});

afterAll(async () => {
  await i18next.changeLanguage("en");
});

describe("the Network Map widget's markers", () => {
  /*
   * The one card shown, over the page as every tooltip is. One on its way
   * out stays in jsdom, where nothing fades.
   */
  const card: () => HTMLElement = (): HTMLElement => {
    const shown: Array<HTMLElement> = screen
      .queryAllByRole("tooltip", { hidden: true })
      .filter((tooltip: HTMLElement): boolean => {
        return tooltip.getAttribute("data-state") === "visible";
      });

    expect(shown).toHaveLength(1);
    return shown[0]!;
  };

  test("under the pointer, how each of several sites is, the worst first", async () => {
    const { several }: Markers = await drawWidget();

    fireEvent.mouseEnter(several);

    const shown: HTMLElement = await waitFor(card);

    expect(shown).toHaveTextContent("7 sites");
    expect(shown).toHaveTextContent(
      "2 offline · 1 degraded · 3 operational · 1 with no status yet",
    );
    // The first of them, each with its status, and how many more there are.
    expect(namesIn(shown)).toEqual(WORST_FIRST.slice(0, 5));
    expect(
      within(shown)
        .getAllByRole("listitem")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        }),
    ).toEqual([
      "DiemenOffline",
      "NoordOffline",
      "IJburgDegraded",
      "BuitenveldertOperational",
      "CentrumOperational",
    ]);
    expect(shown).toHaveTextContent("+2 more");
  });

  test("the keyboard's focus shows it too", async () => {
    const { several, one }: Markers = await drawWidget();

    expect(several).toHaveAttribute("tabindex", "0");
    act(() => {
      several.focus();
    });
    expect(await waitFor(card)).toHaveTextContent("7 sites");

    act(() => {
      one.focus();
    });
    await waitFor(() => {
      expect(card()).toHaveTextContent("SydneyOperationalStore");
    });
  });

  test("a press opens the list of the sites, each a link to its page", async () => {
    const { several }: Markers = await drawWidget();

    expect(several).toHaveAttribute("role", "button");
    expect(several).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(several);

    expect(several).toHaveAttribute("aria-expanded", "true");
    expect(
      within(list()).getByRole("dialog", { name: "7 sites here" }),
    ).toBeInTheDocument();
    expect(namesIn(list())).toEqual(WORST_FIRST);
    expect(
      within(list())
        .getAllByRole("link")
        .map((link: HTMLElement): string => {
          return link.getAttribute("href") || "";
        }),
    ).toEqual(
      WORST_FIRST.map((name: string): string => {
        return expect.stringMatching(
          new RegExp(`/network-sites/view/${idOf(name)}$`),
        ) as unknown as string;
      }),
    );
    // The press itself leaves the board where it is.
    expect(navigateSpy).not.toHaveBeenCalled();
  });

  test.each(["Enter", " "])(
    "the key %p opens the list as a press does, and Escape closes it",
    async (key: string) => {
      const { several }: Markers = await drawWidget();

      act(() => {
        several.focus();
      });
      fireEvent.keyDown(several, { key: key });
      expect(namesIn(list())).toEqual(WORST_FIRST);

      fireEvent.keyDown(several, { key: "Escape" });
      await waitFor(() => {
        expect(screen.queryByTestId("site-marker-list")).toBeNull();
      });
      expect(several).toHaveAttribute("aria-expanded", "false");
    },
  );

  test("a second press on the marker closes its list", async () => {
    const { several }: Markers = await drawWidget();

    fireEvent.click(several);
    expect(list()).toBeInTheDocument();
    fireEvent.click(several);
    expect(screen.queryByTestId("site-marker-list")).toBeNull();
  });

  test("a press on one site's marker opens the site", async () => {
    const { one }: Markers = await drawWidget();

    expect(one).toHaveAttribute("role", "button");
    fireEvent.click(one);
    fireEvent.keyDown(one, { key: "Enter" });

    expect(placesOpened()).toHaveLength(2);
    for (const place of placesOpened()) {
      expect(place).toMatch(
        new RegExp(`/network-sites/view/${idOf("Sydney")}$`),
      );
    }
    expect(screen.queryByTestId("site-marker-list")).toBeNull();
  });

  /*
   * Whoever a public dashboard is shared with has no page of a site to go
   * to: a link there leads to a sign-in.
   */
  test("on a public dashboard a site is its name and its status, and no link", async () => {
    setPublicDashboardContext(PUBLIC_DASHBOARD);
    const { several, one }: Markers = await drawWidget();

    // Still read out and still on the keyboard's way, for its card.
    expect(one).toHaveAttribute("role", "img");
    expect(one).toHaveAttribute("tabindex", "0");
    expect(one).toHaveAttribute("aria-label", "Sydney · Store · Operational");
    expect(one.style.cursor).toBe("default");
    fireEvent.click(one);
    fireEvent.keyDown(one, { key: "Enter" });
    expect(navigateSpy).not.toHaveBeenCalled();

    fireEvent.click(several);
    expect(namesIn(list())).toEqual(WORST_FIRST);
    expect(document.querySelectorAll("a")).toHaveLength(0);
    // Its Close, and nothing that a site's name would do.
    expect(within(list()).getAllByRole("button")).toHaveLength(1);
    expect(navigateSpy).not.toHaveBeenCalled();
  });

  test("the map holds its markers and no controls", async () => {
    await drawWidget();

    const map: HTMLElement = screen.getByTestId("network-map-widget-svg");

    // An `img` would hide the markers in it from a screen reader.
    expect(map).toHaveAttribute("role", "group");
    expect(
      map.parentElement!.querySelectorAll('button, [role="button"]'),
    ).toHaveLength(2);
  });

  test("the list counts and reads in the reader's language", async () => {
    await inLanguage("fa");
    const { several }: Markers = await drawWidget();

    fireEvent.click(several);

    const words: Record<string, string> = readDashboardLocale("fa");
    const title: string = words["{{count}} sites here"]!.replace(
      "{{count}}",
      "۷",
    );

    expect(
      within(list()).getByRole("dialog", { name: title }),
    ).toBeInTheDocument();
    expect(list()).toHaveTextContent(words["Offline"]!);
    expect(list()).not.toHaveTextContent("Offline");
  });
});

describe("the Network Map page's map", () => {
  type SiteClickMock = Mock<(siteId: string) => void>;

  let onSiteClick: SiteClickMock = jest.fn<(siteId: string) => void>();

  beforeEach(() => {
    onSiteClick = jest.fn<(siteId: string) => void>();
  });

  function map(props?: Partial<SiteGeoMapProps>): ReactElement {
    return (
      <SiteGeoMap
        sites={siteViews()}
        links={[]}
        mode="all"
        selectedMode="all"
        onModeChange={() => {}}
        unplacedSites={[]}
        childTypeLabel="Stores"
        isUnitLevel={true}
        onSiteClick={onSiteClick}
        {...props}
      />
    );
  }

  const picture: () => HTMLElement = (): HTMLElement => {
    return screen.getByRole("group", { name: /^World network site map/ });
  };

  function markers(): Markers {
    return markersOf(within(picture()).getAllByRole("button"));
  }

  const frame: () => string = (): string => {
    return picture().getAttribute("viewBox") || "";
  };

  const MAP_BOX: DOMRect = {
    x: 0,
    y: 0,
    left: 0,
    top: 0,
    width: 960,
    height: 500,
    right: 960,
    bottom: 500,
    toJSON: () => {
      return {};
    },
  };

  // A turn of the wheel over the middle of the map, which jsdom lays nowhere.
  const turnWheel: () => Event = (): Event => {
    jest
      .spyOn(Element.prototype, "getBoundingClientRect")
      .mockReturnValue(MAP_BOX);

    const wheel: Event = createEvent.wheel(picture(), {
      deltaY: -100,
      clientX: 480,
      clientY: 250,
    });
    fireEvent(picture(), wheel);

    return wheel;
  };

  test("the card of several sites is the widget's", () => {
    render(map());
    const { several }: Markers = markers();

    fireEvent.mouseEnter(several);

    const card: HTMLElement = screen.getByTestId("site-geo-map-hover-card");
    expect(card).toHaveTextContent(
      "7 sites2 offline · 1 degraded · 3 operational · 1 with no status yet",
    );
    expect(namesIn(card)).toEqual(WORST_FIRST.slice(0, 5));

    fireEvent.mouseLeave(several);
    expect(screen.queryByTestId("site-geo-map-hover-card")).toBeNull();
  });

  // #22009: what a site's status is made of, without opening the site.
  test("the card of one site counts its devices and its monitors", () => {
    render(map());

    fireEvent.mouseEnter(markers().one);

    expect(screen.getByTestId("site-geo-map-hover-card")).toHaveTextContent(
      "SydneyOperational2 devices · 4 monitorsNetherlands",
    );
  });

  /*
   * A direction on the line, rather than on the name in it, takes a Latin
   * name to the far side of a Persian card, away from its status.
   */
  test("a name reads in its own direction and stays on the card's side", async () => {
    render(map());
    const { several, one }: Markers = markers();
    await inLanguage("fa");

    for (const [marker, names] of [
      [one, ["Sydney", "Netherlands"]],
      [several, WORST_FIRST.slice(0, 5)],
    ] as Array<[HTMLElement, Array<string>]>) {
      fireEvent.mouseEnter(marker);
      const card: HTMLElement = screen.getByTestId("site-geo-map-hover-card");

      expect(
        Array.from(card.querySelectorAll("bdi")).map(
          (name: Element): string => {
            return name.textContent || "";
          },
        ),
      ).toEqual(names);
      expect(card.querySelectorAll("[dir]")).toHaveLength(0);
      fireEvent.mouseLeave(marker);
    }
  });

  test("a press opens the list, and a site in it is where the map goes on", () => {
    render(map());
    const { several }: Markers = markers();

    fireEvent.mouseEnter(several);
    fireEvent.click(several);

    // The list says all the card did.
    expect(screen.queryByTestId("site-geo-map-hover-card")).toBeNull();
    expect(namesIn(list())).toEqual(WORST_FIRST);
    expect(onSiteClick).not.toHaveBeenCalled();

    fireEvent.click(within(list()).getByRole("button", { name: /^IJburg/ }));
    expect(onSiteClick).toHaveBeenCalledTimes(1);
    expect(onSiteClick).toHaveBeenCalledWith(idOf("IJburg"));
    expect(screen.queryByTestId("site-marker-list")).toBeNull();
  });

  test("a press on one site's marker goes on to it", () => {
    render(map());
    const { one }: Markers = markers();

    fireEvent.click(one);
    fireEvent.keyDown(one, { key: "Enter" });

    expect(onSiteClick.mock.calls).toEqual([
      [idOf("Sydney")],
      [idOf("Sydney")],
    ]);
  });

  test("the keys open the list and close it", async () => {
    render(map());
    const { several }: Markers = markers();

    act(() => {
      several.focus();
    });
    fireEvent.keyDown(several, { key: "Enter" });
    expect(namesIn(list())).toEqual(WORST_FIRST);

    fireEvent.keyDown(several, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByTestId("site-marker-list")).toBeNull();
    });
  });

  test("zooming closes the list, whose marker it moves or splits", () => {
    render(map());

    fireEvent.click(markers().several);
    expect(list()).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    expect(screen.queryByTestId("site-marker-list")).toBeNull();
  });

  /*
   * The page reads its sites once a minute. A reader who has zoomed in on a
   * corner of the map stays there, unless what is on the map is another
   * level's.
   */
  test("a poll leaves the frame where the reader put it, and another level frames itself", () => {
    const { rerender } = render(map());
    const fitted: string = frame();

    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    const zoomed: string = frame();
    expect(zoomed).not.toBe(fitted);

    // The same places, one of them back up.
    rerender(
      map({
        sites: siteViews().map((site: MapSiteView): MapSiteView => {
          return { ...site, isOperational: true, isOffline: false };
        }),
      }),
    );
    expect(frame()).toBe(zoomed);

    rerender(map({ sites: siteViews().slice(0, 7) }));
    expect(frame()).not.toBe(zoomed);
    expect(frame()).not.toBe(fitted);
  });

  test("grouping the sites or parting them keeps the frame", () => {
    const { rerender } = render(map());

    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    const zoomed: string = frame();

    rerender(map({ mode: "grouped", selectedMode: "grouped" }));
    expect(frame()).toBe(zoomed);
  });

  /*
   * A level without coordinates draws words where the map goes. The wheel
   * was listened for once, as the page opened, so a map that came after them
   * scrolled the page instead of zooming.
   */
  test("the wheel zooms a map that came after a level with nothing to map", () => {
    const { rerender } = render(map({ sites: [] }));

    expect(screen.queryByRole("group", { name: /^World/ })).toBeNull();
    rerender(map());

    const fitted: string = frame();

    expect(turnWheel().defaultPrevented).toBe(true);
    expect(frame()).not.toBe(fitted);
  });

  const layersToggle: () => HTMLElement = (): HTMLElement => {
    return screen.getByTestId("site-geo-map-layers-toggle");
  };

  const layersPanel: () => HTMLElement | null = (): HTMLElement | null => {
    return screen.queryByTestId("site-geo-map-layers-panel");
  };

  test("Escape, a press beside it and the wheel close the panel of the layers", async () => {
    render(map());

    const toggle: HTMLElement = layersToggle();
    const closings: Array<() => void> = [
      (): void => {
        fireEvent.keyDown(toggle, { key: "Escape" });
      },
      (): void => {
        fireEvent.mouseDown(document.body);
        fireEvent.click(document.body);
      },
      turnWheel,
    ];

    for (const close of closings) {
      fireEvent.click(toggle);
      expect(layersPanel()).toBeInTheDocument();
      expect(toggle).toHaveAttribute("aria-expanded", "true");
      close();
      await waitFor(() => {
        expect(layersPanel()).toBeNull();
      });
      expect(toggle).toHaveAttribute("aria-expanded", "false");
    }
  });

  test("a layer switched off leaves the map, and the panel stays for the next", () => {
    render(map({ mode: "grouped", selectedMode: "grouped" }));
    expect(within(picture()).getByText("Sydney")).toBeInTheDocument();

    fireEvent.click(layersToggle());
    fireEvent.click(screen.getByTestId("site-geo-map-layer-names"));

    expect(within(picture()).queryByText("Sydney")).toBeNull();
    expect(layersPanel()).toBeInTheDocument();
  });
});
