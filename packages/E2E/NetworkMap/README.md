# Network map

Run `npm run test-network-map-ui` from `packages/E2E` after installing its, `Common`'s,
`App`'s and the Dashboard's dependencies and Playwright Chromium.

This suite covers a network drawn on the world map, in both places that draw one
(issue #22003):

- **Network > Map**: the real Network layout around the real Network Map page;
- **a dashboard's Network Map widget**: the real view layout around the real Dashboard
  page.

Both are bundled with the app's esbuild config by `Fixture/server.js`, with only
`ModelAPI`, `AnalyticsModelAPI` and `API` answered from fixture data
(`Fixture/AppFixture.js`). It needs no database or running OneUptime services. The
fixture listens only on `127.0.0.1:4823`, or the port `NETWORK_MAP_FIXTURE_PORT` names
(its server, the config and the spec all read it).

The network (`Fixture/Sites.js`) is a retailer's stores in five regions and a data
center: a region with a store offline, one degraded and two that nothing has polled yet,
a region where one store is degraded, one that is mostly offline, one whose only store
without a status is new, and one where nothing reports yet. The map's answers are worked
out from those stores as the server works them out. `?sites=region` leaves only the
Great Lakes stores, a project whose sites are in a few neighboring states,
`?sites=healthy` the same with nothing wrong, `?board=small` draws the widget at its
smallest size beside one drawn as a list, and `?theme=dark` and `?lang=de|fa` set the
theme and the words.

Desktop (1280px) and phone (390px) Chromium cover: a store with no status yet leaving the
marker it shares green on the page and on the widget, in the same words, and counted in
them; the same store needing no attention in the page's filter; an offline site red and a
degraded one amber, on the map and on the site cards, whose words count each; the legend,
the same on both, and what its (i) says of each color; the widget fitting both windows,
and the page the desktop's, in the light and the dark theme, in German and in Persian;
each page loading its own language alone; and no request leaving the fixture's server.
Screenshots are under `output/playwright/network-map-ui`.
