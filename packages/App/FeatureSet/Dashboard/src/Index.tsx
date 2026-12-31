import App, { fetchHomeIfFirst } from "./App";
import getRecordHistoryRoute from "./Components/AuditLogs/RecordHistoryRoute";
import { DASHBOARD_RECORD_PAGES } from "./Components/UniqueNames/RecordPages";
import RecordPageContext from "Common/UI/Components/RecordPage/RecordPageContext";
import { sendPushConfigurationToRegisteredServiceWorker } from "./Components/NotificationMethods/BrowserPushRegistration";
import { i18nReady } from "./Utils/i18n";
import reportSignUpFromSignIn from "./Utils/ReportSignUpFromSignIn";
import "Common/UI/Styles/Theme.css";
/*
 * A monitor's steps and criteria, read back from JSON on every page here,
 * from the first: they join JSON reading as their module loads, and a page
 * that never reads a monitor - a sign-in page, a status page - leaves them
 * out (Common/Types/Monitor/MonitorJsonTypes).
 */
import "Common/Types/Monitor/MonitorJsonTypes";
import Telemetry from "Common/UI/Utils/Telemetry/Telemetry";
import UiAnalytics from "Common/UI/Utils/Analytics";
import ErrorBoundary from "Common/UI/Components/ErrorBoundary";
import RecordHistoryContext from "Common/UI/Components/Detail/RecordHistoryContext";
import ToastRegion from "Common/UI/Components/Toast/ToastRegion";
import NewVersionNavigation from "Common/UI/Components/NewVersion/NewVersionNavigation";
import NewVersionNotice from "Common/UI/Components/NewVersion/NewVersionNotice";
import NewVersion, {
  NewVersionAudience,
} from "Common/UI/Utils/NewVersion/NewVersion";
import ForeignDomMutationGuard from "Common/UI/Utils/ForeignDomMutationGuard";
import ProjectUtil from "Common/UI/Utils/Project";
import Realtime from "Common/UI/Utils/Realtime";
import ThemeUtil from "Common/UI/Utils/Theme";
import UserUtil from "Common/UI/Utils/User";
import UserActivity from "Common/UI/Utils/UserActivity";
import API from "Common/UI/Utils/API/API";
import { VAPID_PUBLIC_KEY } from "Common/UI/Config";
import { enablePrivateImageSessionRefresh } from "Common/UI/Components/Markdown.tsx/SessionAwareImage";
import React from "react";
import ReactDOM from "react-dom/client";
import { BrowserRouter } from "react-router-dom";

/*
 * Before anything renders. Browser extensions - translators, password
 * managers - wrap, move or remove nodes React manages, and React's next commit
 * would then throw NotFoundError and take the page down with it (see
 * ForeignDomMutationGuard).
 */
ForeignDomMutationGuard.install();

/*
 * Home's code, for whoever starts there: a file of its own (App.tsx), asked
 * for now, beside the reader's language and the list of projects, rather
 * than once both are in and App draws it.
 */
fetchHomeIfFirst(window.location.pathname);

/*
 * When the person last clicked, typed or scrolled, in any tab: every renewal
 * of the session says how long ago that was, and the server's idle timeout
 * is counted from it (Common/UI/Utils/UserActivity). While they use the
 * page, the session is renewed often enough that the server always knows
 * they are here, so it can record an idle timeout soon after it ran out
 * without ever signing out someone still working (issue #8188).
 */
UserActivity.install({
  reportActivity: (): void => {
    void API.reportActivityWhileInUse();
  },
});

ThemeUtil.initialize();

/*
 * Resolve every date the app renders / accepts in the timezone the user picked
 * in User Settings, not the one the browser happens to report. Runs before the
 * first render so no date is ever painted in the wrong zone.
 */
UserUtil.initializeUserTimezone();

/*
 * Write every time on the 12- or 24-hour clock the user chose in User
 * Settings, not the browser's (#10304), from the first render.
 */
UserUtil.initializeUserClock();

/*
 * Let a private markdown image that failed because the access token lapsed
 * refresh this app's session and load again (see SessionAwareImage). Opt-in
 * per app: status pages and public dashboards render the same markdown
 * without a session of this kind.
 */
enablePrivateImageSessionRefresh((): Promise<boolean> => {
  return API.refreshSession();
});

Telemetry.init({
  serviceName: "dashboard",
});

/*
 * Notice a new version of OneUptime deployed while this tab is open, and
 * move the reader onto it: the next page they open loads it, the notice
 * says it is ready, and a page whose code is gone loads it instead of
 * failing (Common/UI/Utils/NewVersion/NewVersion.ts).
 */
NewVersion.start({ audience: NewVersionAudience.Members });

/*
 * The live connection - the header's incident and alert counts, and lists
 * that keep themselves current as their records change (Common's
 * ModelTable/UseLiveRows) - opened as the app starts, for someone signed
 * in, so every list on the first page can join it. A list never opens one
 * of its own.
 */
if (UserUtil.isLoggedIn()) {
  Realtime.init();
}

/*
 * Tell OneUptime's service worker, in a browser registered for push
 * notifications, the server's VAPID key: it renews the browser's push
 * subscription when the browser replaces it, and cannot read the key for
 * itself. Signed in, because the worker also uses the moment to report a
 * replacement it could not report when it happened.
 */
if (UserUtil.isLoggedIn() && "serviceWorker" in window.navigator) {
  void sendPushConfigurationToRegisteredServiceWorker({
    container: window.navigator.serviceWorker,
    vapidPublicKey: VAPID_PUBLIC_KEY,
  });
}

/*
 * Seed RUM context so browser spans carry the signed-in user and the project
 * being viewed. Project context is kept fresh on switch via
 * ProjectUtil.setCurrentProject.
 */
Telemetry.setGlobalAttributes({
  ...(UserUtil.isLoggedIn() ? { userId: UserUtil.getUserId().toString() } : {}),
  ...(ProjectUtil.getCurrentProjectId()
    ? { projectId: ProjectUtil.getCurrentProjectId()!.toString() }
    : {}),
});

/*
 * Let Google Analytics join a signed-in person's sessions across devices, on
 * the internal user ID. Nothing is sent unless consent let the page load
 * Google Analytics.
 */
if (UserUtil.isLoggedIn()) {
  UiAnalytics.setGoogleAnalyticsUserId(UserUtil.getUserId().toString());
}

reportSignUpFromSignIn();

const root: any = ReactDOM.createRoot(
  document.getElementById("root") as HTMLElement,
);

/*
 * Locale bundles other than English are lazy chunks (Utils/i18n.ts), so a
 * detected non-English language arrives asynchronously. Waiting for
 * i18nReady before the first render means no frame is ever painted with raw
 * translation keys; for English (the statically-bundled fallback) the
 * promise settles in a microtask. i18nReady never hangs — a failed locale
 * fetch resolves it after i18next's retries — and the catch below renders
 * the app with English strings even if initialization itself blew up.
 *
 * The ErrorBoundary is the last-resort boundary: anything that throws above
 * the route-level boundary (or before routing is even mounted) would
 * otherwise unmount the entire tree and paint a blank white page with no way
 * back.
 */
i18nReady
  .catch((): void => {
    // Render anyway — the bundled English strings are always available.
  })
  .then((): void => {
    root.render(
      <ErrorBoundary>
        {/*
         * Product route bundles are lazy. React Router v7 otherwise wraps the
         * location update in a transition, which keeps the previous product
         * painted while a cold bundle suspends instead of revealing App's
         * PageLoader fallback. Product navigation should acknowledge the click
         * immediately, so keep router updates synchronous and let the nearest
         * Suspense boundary show its loading state.
         */}
        <BrowserRouter useTransitions={false}>
          <NewVersionNavigation />
          {/*
           * Where each record's history is, for the line its details end
           * with ("History", #10290).
           */}
          <RecordHistoryContext.Provider value={getRecordHistoryRoute}>
            {/*
             * Where each record is opened, for a form that warns its name
             * is another record's and the names a project holds twice
             * (#10761).
             */}
            <RecordPageContext.Provider value={DASHBOARD_RECORD_PAGES}>
              <App />
            </RecordPageContext.Provider>
          </RecordHistoryContext.Provider>
        </BrowserRouter>
        <NewVersionNotice />
        <ToastRegion />
      </ErrorBoundary>,
    );
  });
