# Network map

Run `npm run test-network-map-ui` from `packages/E2E` after installing its, `Common`'s,
`App`'s and the Dashboard's dependencies and Playwright Chromium.

This suite covers a network drawn on the world map, in every place that draws one, and
a site's own pages (issues #22003, #22004 and #22009). `NetworkMap.spec.ts` is about the
map, `SiteMonitors.spec.ts` about the monitors that are put at a site; `Helpers.ts` holds
what both use. The pages:

- **Network > Map**: the real Network layout around the real Network Map page;
- **a site's Overview and Monitors**: the real site layout around both pages;
- **a dashboard's Network Map widget**: the real view layout around the real Dashboard
  page, with the widget's Live Preview in its settings;
- **the same dashboard published**: the real public dashboard, in the page its server
  sends.

They are bundled with the esbuild configs of the two apps by `Fixture/server.js`, with
only `ModelAPI`, `AnalyticsModelAPI` and `API` answered from fixture data
(`Fixture/AppFixture.js` and `Fixture/PublicFixture.js`, over the board of
`Fixture/Board.js` and the site's answers of `Fixture/SitePages.js`). It needs no database or running OneUptime services. The fixture
listens only on `127.0.0.1:4823`, or the port `NETWORK_MAP_FIXTURE_PORT` names (its
server, the config and the spec all read it).

The network (`Fixture/Sites.js`) is a retailer's stores in five regions and a data
center: a region with a store offline, one degraded and two that nothing has polled yet,
a region where one store is degraded, one that is mostly offline, one whose only store
without a status is new, and one where nothing reports yet. The map's answers are worked
out from those stores as the server works them out. `?sites=region` leaves only the
Great Lakes stores, a project whose sites are in a few neighboring states,
`?sites=healthy` the same with nothing wrong, `?sites=monitors` puts monitors at some of
those stores, one of which has its server down while its router answers, `?board=small` draws a narrow widget
beside one drawn as a list and `?board=smallest` one as small as it can be made, and
`?theme=dark` and `?lang=de|fa` set the theme and the words.

Desktop (1280px) and phone (390px) Chromium cover: a store with no status yet leaving
the marker it shares green on the page and on the widget, in the same words, and counted
in them; the same store needing no attention in the page's filter; an offline site red
and a degraded one amber, on the map and on the site cards, whose words count each; the
legend, the same on both, and what its (i) says of each color; state lines and lakes on
a widget that is near enough, and a map of the world fetching neither the lines nor the
detailed outlines; every name 12px, in a narrow widget and on a phone too; the smallest
widget all map, with what is wrong in the line above it; the card under the pointer and
the list a press opens, both with the worst site first, and where a site opens from them
by mouse and by keyboard; a public dashboard and a Live Preview saying the same and
leading nowhere; page and widget fitting both windows in the light and the dark theme,
in German and in Persian; each page loading its own language alone; and no request
leaving the fixture's server.

For the monitors at a site they cover: a store red on the map because its server is down,
and its card saying that one of its monitors is; the lines of a card starting on the same
side in a right-to-left language although the store's name is Latin; the store's Overview
opening which monitor is offline and why the store is; a store with devices only looking
as it did; its Monitors page listing the monitors, offering the ones there are where a
store has none, putting one at a store and taking one out of it without deleting it; and
both pages fitting both windows in the same themes and languages. Screenshots are under
`output/playwright/network-map-ui`.
