/*
 * The marketing site's own measurement, one file every page of it shares,
 * so a browser keeps it a year instead of reading it again inside every
 * page (#12711). head-basic.ejs loads it with `defer`: it runs once the page
 * is parsed, before DOMContentLoaded, in the order the two parts below ran
 * when they were inline. Neither has to run sooner:
 *
 *  - PostHog's loader only asks window.oneUptimeConsent (the consent partial,
 *    still inline above it) to start PostHog when measurement is allowed, and
 *    then waits for the browser to be idle. The stub that queues capture
 *    calls until then stays inline in head-basic.ejs, so a call made while the
 *    page parses is queued as before.
 *  - The page view and the CTA clicks are recorded at DOMContentLoaded, which
 *    has not fired when a deferred script runs.
 *
 * Pages link it through homeScriptUrl, which names its content (?v=), so a
 * release never hands an earlier version to a page rendered after it
 * (Utils/StaticAssets.ts).
 */

// Defer PostHog initialization until after page render
(function() {
    var started = false;

    function initPostHog() {
        /*
         * Asked again when the browser is idle: a visitor can refuse in
         * the moment between scheduling this and it running.
         */
        if (started || !window.oneUptimeConsent.isAllowed()) { return; }
        started = true;

        !function (t, e) { var o, n, p, r; e.__SV || (window.posthog = e, e._i = [], e.init = function (i, s, a) { function g(t, e) { var o = e.split("."); 2 == o.length && (t = t[o[0]], e = o[1]), t[e] = function () { t.push([e].concat(Array.prototype.slice.call(arguments, 0))) } } (p = t.createElement("script")).type = "text/javascript", p.async = !0, p.src = s.api_host + "/static/array.js", (r = t.getElementsByTagName("script")[0]).parentNode.insertBefore(p, r); var u = e; for (void 0 !== a ? u = e[a] = [] : a = "posthog", u.people = u.people || [], u.toString = function (t) { var e = "posthog"; return "posthog" !== a && (e += "." + a), t || (e += " (stub)"), e }, u.people.toString = function () { return u.toString(1) + ".people (stub)" }, o = "capture identify alias people.set people.set_once set_config register register_once unregister opt_out_capturing has_opted_out_capturing opt_in_capturing reset isFeatureEnabled onFeatureFlags getFeatureFlag getFeatureFlagPayload reloadFeatureFlags group updateEarlyAccessFeatureEnrollment getEarlyAccessFeatures getActiveMatchingSurveys getSurveys".split(" "), n = 0; n < o.length; n++)g(u, o[n]); e._i.push([i, s, a]) }, e.__SV = 1) }(document, window.posthog || []);
        posthog.init('phc_lrbfSHsDc1YOhfbabPI8ncLCKz8eqeGdmu0O6IRKaz1', { api_host: 'https://eu.posthog.com', autocapture: false });

        /*
         * Loaded means allowed. A refusal on an earlier visit opted this
         * browser out, and PostHog remembers that on its own, so it is
         * lifted here - silently, without an opt-in event.
         */
        posthog.opt_in_capturing({ captureEventName: false });
    }

    function initWhenIdle() {
        // Use requestIdleCallback to defer PostHog until browser is idle
        if ('requestIdleCallback' in window) {
            requestIdleCallback(initPostHog);
        } else {
            setTimeout(initPostHog, 1);
        }
    }

    /*
     * Only once measurement is allowed: now, or when the visitor accepts.
     * The stub above queues capture calls until then, and they are sent
     * only if the library does load.
     */
    window.oneUptimeConsent.whenAllowed(initWhenIdle);

    /*
     * An answer on this page takes effect on this page: a refusal stops a
     * running PostHog at once, and accepting after a refusal starts it
     * again.
     */
    window.oneUptimeConsent.onChange(function (allowed) {
        if (!started) {
            if (allowed) {
                initWhenIdle();
            }
            return;
        }

        if (allowed) {
            window.posthog.opt_in_capturing({ captureEventName: false });
        } else {
            window.posthog.opt_out_capturing();
        }
    });
})();

document.addEventListener('DOMContentLoaded', function () {
    // Track page view
    if (typeof posthog !== 'undefined' && posthog && posthog.capture) {
        posthog.capture('home/page_view', {
            'page': {
                'path': window.location.pathname,
                'referrer': document.referrer,
                'search': window.location.search,
                'url': window.location.href,
                'title': document.title,
            }
        });
    }

    /*
     * CTA clicks, for conversion funnel analysis.
     *
     * `data-ou-cta` names the event explicitly and is the path to prefer.
     * The href patterns below are the fallback that covers the register
     * and demo links scattered across the site without tagging each one.
     *
     * A[href*="demo"] used to be in that fallback and was wrong in both
     * directions at once: it matched in-page scroll anchors like
     * #book-demo on the demo page itself - a visitor moving down a page
     * they had already reached, counted as a fresh demo request - while
     * matching nothing at all on the self-hosted page, whose enterprise
     * CTAs point at #architecture-assessment. The one CTA that mattered
     * most to a sales-led funnel was the one that fired nothing.
     */
    document.querySelectorAll('a[data-ou-cta], a[href="/accounts/register"], a[href*="register"], a[href="/enterprise/demo"]').forEach(function(link) {
        link.addEventListener('click', function(e) {
            var href = this.getAttribute('href');
            var eventName = this.getAttribute('data-ou-cta')
                || (href.indexOf('register') !== -1 ? 'cta_get_started' : 'cta_request_demo');

            // PostHog
            if (typeof posthog !== 'undefined' && posthog && posthog.capture) {
                posthog.capture('home/' + eventName, {
                    'page': window.location.pathname,
                    'href': href,
                    'text': this.innerText.trim()
                });
            }

            // GA4 via dataLayer
            if (typeof dataLayer !== 'undefined') {
                dataLayer.push({
                    'event': eventName,
                    'eventCategory': 'cta_click',
                    'eventAction': eventName,
                    'eventLabel': window.location.pathname
                });
            }
        });
    });
});
