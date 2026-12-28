/*
 * The docs' page script: the navigation, search, the drawer, the table of
 * contents, copy buttons, the theme switch and the rest of what a docs page
 * does once it is drawn. Views/Partials/Scripts.ejs links it at the end of
 * the body, after the strings it reads (window.__docsI18n, __docsLang), by
 * an address that names its content (Utils/DocsStaticAssets.ts): a browser
 * keeps it a year rather than reading it again in every page (#12600).
 */
(function () {
    var i18n = window.__docsI18n || {};

    function escapeHtml(value) {
        return String(value).replace(/[&<>"']/g, function (character) {
            return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[character];
        });
    }

    /* ================= Scroll scheduling (shared) =================== */
    var scrollScheduled = false;
    var scrollTasks = [];

    function scheduleScrollWork(task) {
        if (scrollTasks.indexOf(task) === -1) {
            scrollTasks.push(task);
        }
        if (scrollScheduled) {
            return;
        }
        scrollScheduled = true;
        window.requestAnimationFrame(function () {
            scrollScheduled = false;
            scrollTasks.forEach(function (item) {
                item();
            });
        });
    }

    /* ============================ Theme ============================ */
    var themeToggle = document.getElementById('docs-theme-toggle');
    if (themeToggle) {
        var themeOrder = ['system', 'light', 'dark'];
        var describeTheme = function () {
            var pref = (window.__docsTheme && typeof window.__docsTheme.preference === 'function')
                ? window.__docsTheme.preference()
                : (document.documentElement.classList.contains('dark') ? 'dark' : 'light');
            var label = pref === 'light' ? (i18n.themeLight || 'Light theme')
                : pref === 'dark' ? (i18n.themeDark || 'Dark theme')
                    : (i18n.themeSystem || 'System theme');
            var stateEl = themeToggle.querySelector('[data-theme-state]');
            if (stateEl) {
                stateEl.textContent = label;
            }
            themeToggle.setAttribute('title', label);
        };
        themeToggle.addEventListener('click', function () {
            var current = (window.__docsTheme && typeof window.__docsTheme.preference === 'function')
                ? window.__docsTheme.preference()
                : 'system';
            var next = themeOrder[(themeOrder.indexOf(current) + 1) % themeOrder.length];
            var storageKey = (window.__docsTheme && window.__docsTheme.key) || 'oneuptime-dashboard-theme';
            var legacyKey = (window.__docsTheme && window.__docsTheme.legacyKey) || 'oneuptime-docs-theme';
            try {
                window.localStorage.setItem(storageKey, next);
                window.localStorage.removeItem(legacyKey);
            } catch (e) {
                /* Storage unavailable — the choice just will not persist. */
            }
            if (window.__docsTheme && typeof window.__docsTheme.apply === 'function') {
                window.__docsTheme.apply(true);
            } else {
                var nextIsDark = next === 'dark';
                document.documentElement.classList.toggle('dark', nextIsDark);
                document.documentElement.style.colorScheme = nextIsDark ? 'dark' : 'light';
                window.dispatchEvent(new CustomEvent('docs:themechange', { detail: { dark: nextIsDark } }));
            }
            describeTheme();
        });
        window.addEventListener('storage', function (event) {
            if (!event || !event.key || event.key === 'oneuptime-dashboard-theme' || event.key === 'oneuptime-docs-theme') {
                describeTheme();
            }
        });
        describeTheme();
    }

    /* ====================== OS shortcut badge ====================== */
    (function () {
        var isApple = typeof navigator !== 'undefined' && /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || '');
        if (!isApple) {
            document.querySelectorAll('[data-shortcut-kbd]').forEach(function (el) {
                el.textContent = 'Ctrl K';
            });
        }
    })();

    /* ============== Collapsible nav + persistence + filter ========= */
    var NAV_STATE_KEY = 'oneuptime-docs-nav-state';
    function readNavState() {
        try {
            var parsed = JSON.parse(window.sessionStorage.getItem(NAV_STATE_KEY) || '{}');
            return parsed && typeof parsed === 'object' ? parsed : {};
        } catch (e) {
            return {};
        }
    }
    function writeNavState(state) {
        try {
            window.sessionStorage.setItem(NAV_STATE_KEY, JSON.stringify(state));
        } catch (e) {
            /* Storage unavailable — ignore. */
        }
    }
    var savedNavState = readNavState();
    document.querySelectorAll('[data-docs-nav]').forEach(function (navRoot) {
        var filterInput = navRoot.querySelector('[data-nav-filter]');
        var filterClear = navRoot.querySelector('[data-nav-filter-clear]');
        var filterEmpty = navRoot.querySelector('[data-nav-filter-empty]');
        var sections = Array.prototype.slice.call(navRoot.querySelectorAll('[data-nav-section]'));
        var groups = Array.prototype.slice.call(navRoot.querySelectorAll('[data-nav-group]'));
        var preFilterExpanded = null;

        /* Restore persisted expand/collapse state without closing active group. */
        groups.forEach(function (group) {
            var key = group.getAttribute('data-nav-group-key') || '';
            var toggle = group.querySelector('[data-nav-toggle]');
            var list = toggle ? document.getElementById(toggle.getAttribute('aria-controls')) : null;
            if (!toggle || !list || toggle.classList.contains('is-current')) {
                return;
            }
            if (Object.prototype.hasOwnProperty.call(savedNavState, key)) {
                var open = Boolean(savedNavState[key]);
                toggle.setAttribute('aria-expanded', open ? 'true' : 'false');
                list.classList.toggle('is-open', open);
            }
        });

        groups.forEach(function (group) {
            var key = group.getAttribute('data-nav-group-key') || '';
            var button = group.querySelector('[data-nav-toggle]');
            if (!button) {
                return;
            }
            button.addEventListener('click', function () {
                var expanded = button.getAttribute('aria-expanded') === 'true';
                var list = document.getElementById(button.getAttribute('aria-controls'));
                button.setAttribute('aria-expanded', expanded ? 'false' : 'true');
                if (list) {
                    list.classList.toggle('is-open', !expanded);
                }
                if (!filterInput || !filterInput.value.trim()) {
                    var state = readNavState();
                    state[key] = !expanded;
                    writeNavState(state);
                }
            });
        });

        function applyNavFilter(raw) {
            var query = String(raw || '').toLowerCase().trim();
            if (filterClear) {
                filterClear.hidden = raw.length === 0;
            }
            if (!query) {
                sections.forEach(function (section) { section.hidden = false; });
                groups.forEach(function (group, idx) {
                    group.hidden = false;
                    Array.prototype.forEach.call(group.querySelectorAll('[data-nav-item]'), function (item) {
                        item.hidden = false;
                    });
                    if (preFilterExpanded) {
                        var toggle = group.querySelector('[data-nav-toggle]');
                        var list = toggle ? document.getElementById(toggle.getAttribute('aria-controls')) : null;
                        if (toggle && list) {
                            var wasOpen = Boolean(preFilterExpanded[idx]);
                            toggle.setAttribute('aria-expanded', wasOpen ? 'true' : 'false');
                            list.classList.toggle('is-open', wasOpen);
                        }
                    }
                });
                preFilterExpanded = null;
                if (filterEmpty) {
                    filterEmpty.hidden = true;
                }
                return;
            }

            if (!preFilterExpanded) {
                preFilterExpanded = groups.map(function (group) {
                    var toggle = group.querySelector('[data-nav-toggle]');
                    return Boolean(toggle && toggle.getAttribute('aria-expanded') === 'true');
                });
            }

            var visibleGroups = 0;
            sections.forEach(function (section) {
                var sectionGroups = Array.prototype.slice.call(section.querySelectorAll('[data-nav-group]'));
                var sectionHasMatch = false;
                sectionGroups.forEach(function (group) {
                    var titleEl = group.querySelector('[data-nav-group-title]');
                    var groupTitle = titleEl ? titleEl.textContent.toLowerCase() : '';
                    var groupMatches = groupTitle.indexOf(query) !== -1;
                    var items = Array.prototype.slice.call(group.querySelectorAll('[data-nav-item]'));
                    var itemMatched = false;
                    items.forEach(function (item) {
                        var text = (item.textContent || '').toLowerCase();
                        var show = groupMatches || text.indexOf(query) !== -1;
                        item.hidden = !show;
                        if (show) {
                            itemMatched = true;
                        }
                    });
                    var showGroup = groupMatches || itemMatched;
                    group.hidden = !showGroup;
                    if (showGroup) {
                        visibleGroups++;
                        sectionHasMatch = true;
                        var toggle = group.querySelector('[data-nav-toggle]');
                        var list = toggle ? document.getElementById(toggle.getAttribute('aria-controls')) : null;
                        if (toggle && list) {
                            toggle.setAttribute('aria-expanded', 'true');
                            list.classList.add('is-open');
                        }
                    }
                });
                section.hidden = !sectionHasMatch;
            });

            if (filterEmpty) {
                filterEmpty.hidden = visibleGroups > 0;
            }
        }

        if (filterInput) {
            filterInput.addEventListener('input', function () {
                applyNavFilter(filterInput.value);
            });
            filterInput.addEventListener('keydown', function (event) {
                if (event.key === 'Escape' && filterInput.value) {
                    event.preventDefault();
                    event.stopPropagation();
                    filterInput.value = '';
                    applyNavFilter('');
                }
            });
        }
        if (filterClear && filterInput) {
            filterClear.addEventListener('click', function () {
                filterInput.value = '';
                applyNavFilter('');
                filterInput.focus();
            });
        }
    });

    /*
     * Bring the current page into view inside the sidebar without
     * scrolling the document — scrollIntoView would drag the article down
     * with it on load.
     */
    var sidebarScroll = document.getElementById('docs-sidebar-scroll');
    var activeNavLink = sidebarScroll && sidebarScroll.querySelector('[data-nav-active]');
    if (sidebarScroll && activeNavLink) {
        sidebarScroll.scrollTop = Math.max(0, activeNavLink.offsetTop - (sidebarScroll.clientHeight / 2));
    }

    /* ========================= Mobile drawer ======================= */
    var openButton = document.querySelector('[data-mobile-menu-open]');
    var closeButton = document.querySelector('[data-mobile-menu-close]');
    var overlay = document.querySelector('[data-mobile-menu-overlay]');
    var drawer = document.querySelector('[data-mobile-menu-drawer]');
    /*
     * The page draws its nav once, in the sidebar (#12600). The drawer shows
     * that same <nav> while it is open - its filter, its open groups and its
     * current page with it - and hands it back once it has closed. Below lg
     * the sidebar is not shown and from lg the drawer is not, so the nav is
     * only ever seen in one of them.
     */
    var drawerNavPlace = drawer ? drawer.querySelector('[data-mobile-menu-nav]') : null;
    var sidebarNavPlace = document.getElementById('docs-sidebar-scroll');
    var pageNav = sidebarNavPlace ? sidebarNavPlace.querySelector('[data-docs-nav]') : null;

    function moveNavTo(place) {
        if (pageNav && place && pageNav.parentNode !== place) {
            place.appendChild(pageNav);
        }
    }

    function isDrawerOpen() {
        return Boolean(drawer) && !drawer.classList.contains('hidden');
    }

    function focusableIn(container) {
        if (!container) {
            return [];
        }
        return Array.prototype.slice.call(
            container.querySelectorAll('a[href], button:not([disabled]):not([hidden]), input:not([disabled]):not([hidden]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])')
        ).filter(function (el) {
            return !el.hasAttribute('hidden') && el.offsetParent !== null;
        });
    }

    function closeDrawer() {
        if (!drawer || drawer.classList.contains('hidden')) {
            return;
        }
        drawer.classList.add('-translate-x-full');
        overlay.classList.remove('opacity-100');
        document.body.classList.remove('overflow-hidden');
        if (openButton) {
            openButton.setAttribute('aria-expanded', 'false');
            openButton.focus();
        }
        window.setTimeout(function () {
            // Opened again while it slid away: it stays open, nav and all.
            if (openButton && openButton.getAttribute('aria-expanded') === 'true') {
                return;
            }
            drawer.classList.add('hidden');
            overlay.classList.add('hidden');
            moveNavTo(sidebarNavPlace);
        }, 200);
    }

    if (openButton && overlay && drawer) {
        openButton.addEventListener('click', function () {
            moveNavTo(drawerNavPlace);
            overlay.classList.remove('hidden');
            drawer.classList.remove('hidden');
            window.requestAnimationFrame(function () {
                drawer.classList.remove('-translate-x-full');
                overlay.classList.add('opacity-100');
            });
            document.body.classList.add('overflow-hidden');
            openButton.setAttribute('aria-expanded', 'true');
            if (closeButton) {
                closeButton.focus();
            }
        });
        overlay.addEventListener('click', closeDrawer);
        if (closeButton) {
            closeButton.addEventListener('click', closeDrawer);
        }

        /*
         * A window widened to lg with the drawer open - a tablet turned on
         * its side - would hide the drawer and leave the sidebar without its
         * nav: the drawer closes, and hands the nav back.
         */
        if (window.matchMedia) {
            var wideLayout = window.matchMedia('(min-width: 1024px)');
            var closeDrawerWhenWide = function () {
                if (wideLayout.matches) {
                    closeDrawer();
                }
            };
            if (wideLayout.addEventListener) {
                wideLayout.addEventListener('change', closeDrawerWhenWide);
            } else if (wideLayout.addListener) {
                wideLayout.addListener(closeDrawerWhenWide);
            }
        }
    }

    /* ========================== Back to top ======================== */
    document.querySelectorAll('[data-back-to-top]').forEach(function (link) {
        link.addEventListener('click', function (event) {
            event.preventDefault();
            var reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
            window.scrollTo({ top: 0, behavior: reduced ? 'auto' : 'smooth' });
        });
    });

    /* ==================== Table of contents ======================== */
    var tocList = document.getElementById('toc-list');
    var tocPanel = document.getElementById('toc-panel');
    var mobileToc = document.getElementById('mobile-toc');
    var mobileTocList = document.getElementById('mobile-toc-list');
    var article = document.querySelector('.docs-content');

    if ((tocList || mobileTocList) && article) {
        /*
         * h4 is included on purpose: the pages are not consistent about
         * starting at h2, and a contents list that silently skips a page's
         * only section headings is worse than no list at all.
         */
        var headings = Array.prototype.slice.call(article.querySelectorAll('h2[id], h3[id], h4[id]'));

        if (headings.length < 2) {
            if (tocPanel) {
                tocPanel.style.display = 'none';
            }
        } else {
            /*
             * Entries keep the article's direction, which is not the
             * page's when an untranslated page shows the English copy:
             * in a right-to-left list "1. Is the token valid?" would be
             * drawn "?Is the token valid .1".
             */
            var articleDirection = window.getComputedStyle(article).direction;

            headings.forEach(function (heading) {
                var textNode = heading.querySelector('.docs-heading__text');
                var headingLabel = (textNode ? textNode.textContent : heading.textContent).trim();
                if (tocList) {
                    var item = document.createElement('li');
                    var anchor = document.createElement('a');
                    var label = document.createElement('span');
                    anchor.href = '#' + heading.id;
                    label.dir = articleDirection;
                    label.textContent = headingLabel;
                    anchor.appendChild(label);
                    anchor.className = 'docs-toc__link';
                    anchor.setAttribute('data-level', heading.tagName.slice(1));
                    anchor.setAttribute('data-toc-id', heading.id);
                    item.appendChild(anchor);
                    tocList.appendChild(item);
                }
                if (mobileTocList) {
                    var mItem = document.createElement('li');
                    var mAnchor = document.createElement('a');
                    var mLabel = document.createElement('span');
                    mAnchor.href = '#' + heading.id;
                    mLabel.dir = articleDirection;
                    mLabel.textContent = headingLabel;
                    mAnchor.appendChild(mLabel);
                    mAnchor.className = 'docs-mobile-toc__link';
                    mAnchor.setAttribute('data-level', heading.tagName.slice(1));
                    mItem.appendChild(mAnchor);
                    mobileTocList.appendChild(mItem);
                }
            });

            if (mobileToc && mobileTocList) {
                mobileToc.hidden = false;
                mobileTocList.addEventListener('click', function (event) {
                    if (event.target && event.target.closest && event.target.closest('a')) {
                        mobileToc.open = false;
                    }
                });
            }

            var tocLinks = tocList ? Array.prototype.slice.call(tocList.querySelectorAll('.docs-toc__link')) : [];

            /*
             * Pick the last heading that has scrolled past the header
             * rather than reacting to whichever one most recently crossed
             * it: with short sections several cross at once and an
             * observer-based highlight lands on the wrong entry.
             */
            function updateActiveHeading() {
                var current = headings[0];
                for (var index = 0; index < headings.length; index++) {
                    if (headings[index].getBoundingClientRect().top <= 120) {
                        current = headings[index];
                    } else {
                        break;
                    }
                }
                if (window.innerHeight + window.scrollY >= document.body.offsetHeight - 8) {
                    current = headings[headings.length - 1];
                }
                tocLinks.forEach(function (linkElement) {
                    linkElement.classList.toggle('is-active', linkElement.getAttribute('data-toc-id') === current.id);
                });
            }

            window.addEventListener('scroll', function () {
                scheduleScrollWork(updateActiveHeading);
            }, { passive: true });
            updateActiveHeading();
        }
    }

    /* ========================== Clipboard ========================== */
    /*
     * Text onto the clipboard, resolving whether it got there: the page's
     * own copy of Common/UI/Utils/Clipboard.ts (issue #5132). A docs page
     * served over plain http - a self-hosted install reached by a LAN
     * hostname - has no navigator.clipboard, and an unfocused document
     * has it refuse; the browser's older copy command still works then.
     * A button says "Copied" only when this resolves true, and "Copy
     * failed" otherwise.
     */
    function copyWithCommand(text) {
        if (typeof document.execCommand !== 'function' || !document.body) {
            return false;
        }
        var focused = document.activeElement;
        var scratch = document.createElement('textarea');
        scratch.value = text;
        scratch.setAttribute('readonly', '');
        scratch.setAttribute('aria-hidden', 'true');
        scratch.setAttribute('tabindex', '-1');
        scratch.style.position = 'fixed';
        scratch.style.top = '0';
        scratch.style.left = '-9999px';
        scratch.style.opacity = '0';
        /* iOS zooms the page into a focused field under 16px. */
        scratch.style.fontSize = '16px';
        document.body.appendChild(scratch);
        try {
            scratch.select();
            scratch.setSelectionRange(0, text.length);
            return document.execCommand('copy') === true;
        } catch (error) {
            return false;
        } finally {
            document.body.removeChild(scratch);
            /* Selecting the scratch field took the focus: give it back. */
            if (focused && focused !== document.body && typeof focused.focus === 'function') {
                focused.focus();
            }
        }
    }

    function copyText(text) {
        var useCommand = function () {
            return copyWithCommand(text);
        };
        try {
            if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
                return navigator.clipboard.writeText(text).then(function () {
                    return true;
                }, useCommand);
            }
        } catch (error) {
            /* Refused outright: the older command may still copy. */
        }
        return Promise.resolve(useCommand());
    }

    /* ============ Code block copy + word-wrap toggle =============== */
    var CODE_WRAP_KEY = 'oneuptime-docs-code-wrap';
    var wrapIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M3 6h18M3 12h14a3 3 0 110 6h-4m0 0l2.5-2.5M13 18l2.5 2.5M3 18h5"/></svg>';
    var initialWrap = false;
    try {
        initialWrap = window.localStorage.getItem(CODE_WRAP_KEY) === 'true';
    } catch (e) {
        initialWrap = false;
    }
    function setAllCodeWrap(wrapped) {
        document.querySelectorAll('.docs-code').forEach(function (block) {
            block.classList.toggle('is-wrapped', wrapped);
        });
        document.querySelectorAll('[data-wrap-code]').forEach(function (btn) {
            btn.setAttribute('aria-pressed', wrapped ? 'true' : 'false');
            btn.classList.toggle('is-active', wrapped);
        });
    }
    document.querySelectorAll('.docs-code__bar').forEach(function (bar) {
        var copyBtn = bar.querySelector('[data-copy-code]');
        if (!copyBtn) {
            return;
        }
        var wrapBtn = document.createElement('button');
        wrapBtn.type = 'button';
        wrapBtn.className = 'docs-code__wrap' + (initialWrap ? ' is-active' : '');
        wrapBtn.setAttribute('data-wrap-code', '');
        wrapBtn.setAttribute('aria-pressed', initialWrap ? 'true' : 'false');
        wrapBtn.setAttribute('aria-label', i18n.toggleWrap || 'Toggle word wrap');
        wrapBtn.setAttribute('title', i18n.toggleWrap || 'Toggle word wrap');
        wrapBtn.innerHTML = wrapIcon;
        wrapBtn.addEventListener('click', function () {
            var nextWrap = wrapBtn.getAttribute('aria-pressed') !== 'true';
            setAllCodeWrap(nextWrap);
            try {
                window.localStorage.setItem(CODE_WRAP_KEY, String(nextWrap));
            } catch (e) {
                /* Storage blocked — lasts for this page. */
            }
        });
        bar.insertBefore(wrapBtn, copyBtn);
    });
    if (initialWrap) {
        setAllCodeWrap(true);
    }

    /* ==================== Quick-launch tabs (Hub) ================== */
    document.querySelectorAll('[data-quicklaunch]').forEach(function (ql) {
        var tabs = Array.prototype.slice.call(ql.querySelectorAll('[data-ql-tab]'));
        var panels = Array.prototype.slice.call(ql.querySelectorAll('[data-ql-panel]'));
        function selectQl(index, moveFocus) {
            tabs.forEach(function (tab, pos) {
                var active = pos === index;
                tab.setAttribute('aria-selected', active ? 'true' : 'false');
                tab.setAttribute('tabindex', active ? '0' : '-1');
            });
            panels.forEach(function (panel, pos) {
                var active = pos === index;
                panel.classList.toggle('is-active', active);
                panel.hidden = !active;
            });
            if (moveFocus && tabs[index]) {
                tabs[index].focus();
            }
        }
        tabs.forEach(function (tab, index) {
            tab.addEventListener('click', function () {
                selectQl(index, false);
            });
            tab.addEventListener('keydown', function (event) {
                var isRtl = window.getComputedStyle(ql).direction === 'rtl';
                var next = null;
                if (event.key === 'ArrowRight') {
                    next = isRtl ? index - 1 : index + 1;
                } else if (event.key === 'ArrowLeft') {
                    next = isRtl ? index + 1 : index - 1;
                } else if (event.key === 'Home') {
                    next = 0;
                } else if (event.key === 'End') {
                    next = tabs.length - 1;
                }
                if (next === null) {
                    return;
                }
                event.preventDefault();
                selectQl((next + tabs.length) % tabs.length, true);
            });
        });
        ql.querySelectorAll('[data-copy-quicklaunch]').forEach(function (btn) {
            var resetTimer = null;
            btn.addEventListener('click', function () {
                var panel = btn.closest('[data-ql-panel]');
                var codeEl = panel && panel.querySelector('code');
                if (!codeEl) {
                    return;
                }
                copyText(codeEl.textContent || '').then(function (copied) {
                    window.clearTimeout(resetTimer);
                    btn.classList.toggle('is-copied', copied);
                    btn.textContent = copied ? (i18n.copied || 'Copied') : (i18n.copyFailed || 'Copy failed');
                    resetTimer = window.setTimeout(function () {
                        btn.classList.remove('is-copied');
                        btn.textContent = i18n.copy || 'Copy';
                    }, 2000);
                });
            });
        });
    });

    /* ================ Click-to-copy heading permalinks ============= */
    document.querySelectorAll('.docs-content .docs-anchor').forEach(function (anchor) {
        var resetTimer = null;
        anchor.addEventListener('click', function (event) {
            var href = anchor.getAttribute('href') || '';
            if (!href.startsWith('#')) {
                return;
            }
            event.preventDefault();
            var fullUrl = window.location.origin + window.location.pathname + href;
            if (window.history && typeof window.history.replaceState === 'function') {
                window.history.replaceState(null, '', href);
            }
            var target = document.getElementById(href.slice(1));
            if (target && typeof target.scrollIntoView === 'function') {
                target.scrollIntoView({ behavior: 'smooth', block: 'start' });
            }
            copyText(fullUrl).then(function (copied) {
                if (!copied) {
                    return;
                }
                window.clearTimeout(resetTimer);
                anchor.classList.add('is-copied');
                anchor.setAttribute('data-copied-label', i18n.linkCopied || 'Link copied');
                resetTimer = window.setTimeout(function () {
                    anchor.classList.remove('is-copied');
                }, 1800);
            });
        });
    });

    /* ================ Click-to-zoom image lightbox ================= */
    (function () {
        var images = Array.prototype.slice.call(document.querySelectorAll('.docs-content img.docs-image'));
        if (images.length === 0) {
            return;
        }
        var lightbox = null;
        var lightboxImg = null;
        var lightboxCaption = null;
        var lightboxClose = null;
        var prevFocus = null;

        function closeLightbox() {
            if (!lightbox || !lightbox.classList.contains('is-open')) {
                return;
            }
            lightbox.classList.remove('is-open');
            document.body.classList.remove('overflow-hidden');
            if (prevFocus && typeof prevFocus.focus === 'function') {
                prevFocus.focus();
            }
        }

        function ensureLightbox() {
            if (lightbox) {
                return;
            }
            lightbox = document.createElement('div');
            lightbox.className = 'docs-lightbox';
            lightbox.setAttribute('role', 'dialog');
            lightbox.setAttribute('aria-modal', 'true');
            lightbox.setAttribute('aria-label', i18n.zoomImage || 'Enlarge image');
            lightbox.innerHTML =
                '<button type="button" class="docs-lightbox__close" aria-label="' + escapeHtml(i18n.closePreview || 'Close preview') + '">' +
                '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M18 6L6 18M6 6l12 12"/></svg>' +
                '</button>' +
                '<figure class="docs-lightbox__figure">' +
                '<img class="docs-lightbox__img" alt="">' +
                '<figcaption class="docs-lightbox__caption"></figcaption>' +
                '</figure>';
            document.body.appendChild(lightbox);
            lightboxImg = lightbox.querySelector('.docs-lightbox__img');
            lightboxCaption = lightbox.querySelector('.docs-lightbox__caption');
            lightboxClose = lightbox.querySelector('.docs-lightbox__close');
            lightboxClose.addEventListener('click', closeLightbox);
            lightbox.addEventListener('click', function (event) {
                if (event.target === lightbox) {
                    closeLightbox();
                }
            });
            document.addEventListener('keydown', function (event) {
                if (event.key === 'Escape' && lightbox && lightbox.classList.contains('is-open')) {
                    closeLightbox();
                }
            });
        }

        images.forEach(function (img) {
            img.classList.add('is-zoomable');
            img.addEventListener('click', function () {
                ensureLightbox();
                prevFocus = document.activeElement;
                lightboxImg.src = img.currentSrc || img.src;
                lightboxImg.alt = img.alt || '';
                lightboxCaption.textContent = img.alt || '';
                lightboxCaption.hidden = !img.alt;
                lightbox.classList.add('is-open');
                document.body.classList.add('overflow-hidden');
                lightboxClose.focus();
            });
        });
    })();

    /* ======================= Copy code buttons ===================== */
    var copyIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1"/></svg>';
    var checkIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M5 13l4 4L19 7"/></svg>';
    var alertIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M12 9v3.75m0 3.75h.008M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/></svg>';

    function setCopyButtonLabel(button, icon, label) {
        button.innerHTML = icon + '<span class="docs-code__copy-text">' + escapeHtml(label) + '</span>';
    }

    document.querySelectorAll('[data-copy-code]').forEach(function (button) {
        var block = button.closest('.docs-code');
        var code = block && block.querySelector('code');
        if (!code) {
            button.remove();
            return;
        }
        button.setAttribute('aria-label', i18n.copyCode || 'Copy code');
        /* What the button says after a copy is said to a screen reader too. */
        button.setAttribute('aria-live', 'polite');
        setCopyButtonLabel(button, copyIcon, i18n.copy || 'Copy');
        button.removeAttribute('hidden');
        var resetTimer = null;
        button.addEventListener('click', function () {
            copyText(code.textContent || '').then(function (copied) {
                window.clearTimeout(resetTimer);
                button.classList.toggle('is-copied', copied);
                button.classList.toggle('is-copy-failed', !copied);
                setCopyButtonLabel(
                    button,
                    copied ? checkIcon : alertIcon,
                    copied ? (i18n.copied || 'Copied') : (i18n.copyFailed || 'Copy failed')
                );
                if (!copied) {
                    /* The code, selected where it is, to copy by hand. */
                    var selection = window.getSelection && window.getSelection();
                    if (selection) {
                        selection.selectAllChildren(code);
                    }
                }
                resetTimer = window.setTimeout(function () {
                    button.classList.remove('is-copied', 'is-copy-failed');
                    setCopyButtonLabel(button, copyIcon, i18n.copy || 'Copy');
                }, copied ? 2000 : 4000);
            });
        });
    });

    /* ======================== Copy the page ======================== */
    /*
     * Copies the page's Markdown - what /docs/as-markdown serves, with the
     * generated tables filled in - for pasting into an AI assistant or an
     * issue. Fetched on the click, so pages that are only read do not pay
     * for it.
     */
    document.querySelectorAll('[data-copy-page]').forEach(function (button) {
        if (!navigator.clipboard || !navigator.clipboard.writeText || !window.fetch) {
            return;
        }
        var label = button.querySelector('.docs-page-action__label');
        button.removeAttribute('hidden');
        if (label) {
            label.setAttribute('aria-live', 'polite');
        }
        /* Its icon says what happened too, as a code block's Copy does. */
        var setIcon = function (icon) {
            var shown = button.querySelector('svg');
            if (shown) {
                shown.outerHTML = icon;
            }
        };
        var resetTimer = null;
        var showResult = function (copied) {
            window.clearTimeout(resetTimer);
            button.classList.toggle('is-copied', copied);
            button.classList.toggle('is-copy-failed', !copied);
            setIcon(copied ? checkIcon : alertIcon);
            if (label) {
                label.textContent = copied ? (i18n.copied || 'Copied') : (i18n.copyFailed || 'Copy failed');
            }
            resetTimer = window.setTimeout(function () {
                button.classList.remove('is-copied', 'is-copy-failed');
                setIcon(copyIcon);
                if (label) {
                    label.textContent = i18n.copyPage || 'Copy page';
                }
            }, copied ? 2000 : 4000);
        };
        button.addEventListener('click', function () {
            window.fetch(button.getAttribute('data-markdown-url'))
                .then(function (response) {
                    if (!response.ok) {
                        throw new Error('Markdown not found');
                    }
                    return response.text();
                })
                .then(function (markdown) {
                    return copyText(markdown);
                })
                .then(showResult, function () {
                    /* Offline: say so; "View as Markdown" beside it still works. */
                    showResult(false);
                });
        });
    });

    /* ============================= Tabs ============================ */
    /*
     * A tab set (:::tabs in the markdown) shows one panel at a time. The
     * reader's pick is applied to every set on the page that offers the
     * same label - choose Python once, read Python everywhere - and
     * remembered for the next page. Without this script every panel
     * stays visible under its own label.
     */
    var TAB_PREFERENCES_KEY = 'oneuptime-docs-tabs';
    var tabSets = Array.prototype.slice.call(document.querySelectorAll('[data-docs-tabs]'));

    function readTabPreferences() {
        try {
            var stored = JSON.parse(window.localStorage.getItem(TAB_PREFERENCES_KEY) || '[]');
            return Array.isArray(stored) ? stored.filter(function (item) { return typeof item === 'string'; }) : [];
        } catch (e) {
            return [];
        }
    }

    function rememberTab(key) {
        var preferences = readTabPreferences().filter(function (item) { return item !== key; });
        preferences.unshift(key);
        try {
            window.localStorage.setItem(TAB_PREFERENCES_KEY, JSON.stringify(preferences.slice(0, 12)));
        } catch (e) {
            /* Storage unavailable — the choice holds for this page only. */
        }
    }

    // A set's own tabs and panels, not those of a set nested inside it.
    function partsOf(set) {
        var list = null;
        var panels = [];
        Array.prototype.forEach.call(set.children, function (child) {
            if (child.classList.contains('docs-tabs__list')) {
                list = child;
            } else if (child.classList.contains('docs-tabs__panel')) {
                panels.push(child);
            }
        });
        return {
            tabs: list ? Array.prototype.slice.call(list.children) : [],
            panels: panels
        };
    }

    function selectTab(set, index, moveFocus) {
        var parts = partsOf(set);
        if (!parts.tabs[index]) {
            return;
        }
        parts.tabs.forEach(function (tab, position) {
            var isSelected = position === index;
            tab.setAttribute('aria-selected', isSelected ? 'true' : 'false');
            tab.setAttribute('tabindex', isSelected ? '0' : '-1');
            if (parts.panels[position]) {
                parts.panels[position].classList.toggle('is-active', isSelected);
            }
        });
        if (moveFocus) {
            parts.tabs[index].focus();
        }
    }

    function indexOfKey(set, key) {
        var tabs = partsOf(set).tabs;
        for (var position = 0; position < tabs.length; position++) {
            if (tabs[position].getAttribute('data-docs-tab') === key) {
                return position;
            }
        }
        return -1;
    }

    // Every set offering this label switches to it.
    function selectEverywhere(key) {
        tabSets.forEach(function (set) {
            var position = indexOfKey(set, key);
            if (position >= 0) {
                selectTab(set, position, false);
            }
        });
    }

    if (tabSets.length > 0) {
        var tabPreferences = readTabPreferences();
        tabSets.forEach(function (set) {
            set.classList.add('is-enhanced');
            for (var p = 0; p < tabPreferences.length; p++) {
                var preferred = indexOfKey(set, tabPreferences[p]);
                if (preferred >= 0) {
                    selectTab(set, preferred, false);
                    break;
                }
            }

            partsOf(set).tabs.forEach(function (tab, position) {
                tab.addEventListener('click', function () {
                    var key = tab.getAttribute('data-docs-tab') || '';
                    /*
                     * Switching other sets above this one changes their
                     * height; keep the clicked tab where the reader sees it.
                     */
                    var topBefore = tab.getBoundingClientRect().top;
                    selectTab(set, position, false);
                    if (key) {
                        selectEverywhere(key);
                        rememberTab(key);
                    }
                    var shift = tab.getBoundingClientRect().top - topBefore;
                    if (shift !== 0) {
                        window.scrollBy(0, shift);
                    }
                });

                tab.addEventListener('keydown', function (event) {
                    var count = partsOf(set).tabs.length;
                    var isRightToLeft = window.getComputedStyle(set).direction === 'rtl';
                    var next = null;
                    if (event.key === 'ArrowRight') {
                        next = isRightToLeft ? position - 1 : position + 1;
                    } else if (event.key === 'ArrowLeft') {
                        next = isRightToLeft ? position + 1 : position - 1;
                    } else if (event.key === 'Home') {
                        next = 0;
                    } else if (event.key === 'End') {
                        next = count - 1;
                    }
                    if (next === null) {
                        return;
                    }
                    event.preventDefault();
                    next = (next + count) % count;
                    selectTab(set, next, true);
                    var nextKey = partsOf(set).tabs[next].getAttribute('data-docs-tab') || '';
                    if (nextKey) {
                        selectEverywhere(nextKey);
                        rememberTab(nextKey);
                    }
                });
            });
        });
    }

    /* ============================ Search =========================== */
    var searchOverlay = document.getElementById('search-overlay');
    var searchModal = document.getElementById('search-modal');
    var searchInput = document.getElementById('search-input');
    var searchResults = document.getElementById('search-results');
    var searchClear = document.getElementById('search-clear');
    var searchFilters = document.getElementById('search-filters');
    var searchClose = searchModal ? searchModal.querySelector('[data-search-close]') : null;
    /*
     * The page titles the search box answers from at once: the links of the
     * page's nav, each with its group as its category. They are read from
     * the nav, not sent a second time beside it (#12600).
     */
    function readSearchIndex() {
        var entries = [];
        var navRoot = document.querySelector('[data-docs-nav]');
        if (!navRoot) {
            return entries;
        }
        Array.prototype.forEach.call(navRoot.querySelectorAll('[data-nav-group]'), function (group) {
            var groupTitle = group.querySelector('[data-nav-group-title]');
            var category = groupTitle ? groupTitle.textContent.trim() : '';
            Array.prototype.forEach.call(group.querySelectorAll('[data-nav-item] a[href]'), function (anchor) {
                entries.push({
                    title: anchor.textContent.trim(),
                    url: anchor.getAttribute('href'),
                    category: category
                });
            });
        });
        return entries;
    }
    var searchIndex = readSearchIndex();
    var matches = [];
    var highlightedIndex = -1;
    var lastFocused = null;
    var searchScope = 'all';
    var RECENT_SEARCH_KEY = 'oneuptime-docs-recent-searches';
    var MAX_RECENT_SEARCHES = 5;
    var apiRefIndex = null;
    var apiRefFetchState = 'idle';

    function readRecentSearches() {
        try {
            var raw = window.localStorage.getItem(RECENT_SEARCH_KEY);
            var parsed = raw ? JSON.parse(raw) : [];
            if (!Array.isArray(parsed)) {
                return [];
            }
            return parsed.filter(function (entry) {
                return entry && typeof entry.title === 'string' && typeof entry.url === 'string';
            }).slice(0, MAX_RECENT_SEARCHES);
        } catch (e) {
            return [];
        }
    }

    function saveRecentSearch(entry) {
        if (!entry || !entry.title || !entry.url) {
            return;
        }
        var next = readRecentSearches().filter(function (existing) {
            return existing.url !== entry.url;
        });
        next.unshift({
            title: entry.title,
            url: entry.url,
            meta: entry.meta || '',
            apiPath: entry.apiPath || '',
            isApi: Boolean(entry.isApi)
        });
        try {
            window.localStorage.setItem(RECENT_SEARCH_KEY, JSON.stringify(next.slice(0, MAX_RECENT_SEARCHES)));
        } catch (e) {
            /* Storage unavailable. */
        }
    }

    function clearRecentSearches() {
        try {
            window.localStorage.removeItem(RECENT_SEARCH_KEY);
        } catch (e) {
            /* Storage unavailable. */
        }
    }

    function loadApiReferenceIndex() {
        if (apiRefFetchState !== 'idle' || !window.fetch) {
            return;
        }
        apiRefFetchState = 'loading';
        window.fetch('/reference/search-index/' + encodeURIComponent(window.__docsLang || 'en') + '.json')
            .then(function (response) {
                return response.ok ? response.json() : null;
            })
            .then(function (payload) {
                apiRefFetchState = 'done';
                apiRefIndex = payload && Array.isArray(payload.entries) ? payload.entries : [];
                if (isSearchOpen() && searchInput && searchInput.value.trim()) {
                    renderResults(searchInput.value);
                }
            })
            .catch(function () {
                apiRefFetchState = 'done';
                apiRefIndex = [];
            });
    }

    function findApiMatches(query, limit) {
        if (!Array.isArray(apiRefIndex) || apiRefIndex.length === 0) {
            return [];
        }
        var needle = normalize(query).trim();
        if (!needle) {
            return [];
        }
        var scored = [];
        for (var i = 0; i < apiRefIndex.length; i++) {
            var entry = apiRefIndex[i];
            var name = normalize(entry.name);
            var apiPath = normalize(entry.apiPath);
            var slug = normalize(entry.slug);
            var rank = -1;
            if (apiPath && (apiPath === needle || apiPath.indexOf(needle) === 0)) {
                rank = 0;
            } else if (name.indexOf(needle) === 0) {
                rank = 0;
            } else if ((apiPath && apiPath.indexOf(needle) !== -1) || name.indexOf(needle) > 0 || slug.indexOf(needle) !== -1) {
                rank = 1;
            } else if (normalize(entry.section).indexOf(needle) !== -1) {
                rank = 2;
            } else if (normalize(entry.description).indexOf(needle) !== -1) {
                rank = 3;
            }
            if (rank >= 0) {
                scored.push({ entry: entry, rank: rank });
            }
        }
        scored.sort(function (a, b) {
            return a.rank - b.rank || a.entry.name.length - b.entry.name.length;
        });
        return scored.slice(0, limit || 5).map(function (item) {
            return {
                title: item.entry.name,
                meta: item.entry.section || (i18n.apiReferenceLabel || 'API Reference'),
                detail: item.entry.description || '',
                url: item.entry.url,
                apiPath: item.entry.apiPath || '',
                isSection: false,
                isApi: true
            };
        });
    }

    function getPopularQuickStarts() {
        var lang = window.__docsLang || 'en';
        var quickStartUrls = [
            '/docs/' + lang + '/introduction/quickstart',
            '/docs/' + lang + '/telemetry/open-telemetry',
            '/docs/' + lang + '/installation/kubernetes',
            '/docs/' + lang + '/on-call/index',
            '/docs/' + lang + '/status-pages/index',
            '/docs/' + lang + '/terraform/quick-start'
        ];
        var found = [];
        quickStartUrls.forEach(function (url) {
            for (var i = 0; i < searchIndex.length; i++) {
                if (searchIndex[i].url === url) {
                    found.push({
                        title: searchIndex[i].title,
                        meta: searchIndex[i].category,
                        url: searchIndex[i].url,
                        isSection: false,
                        isApi: false
                    });
                    break;
                }
            }
        });
        found.push({
            title: i18n.apiReferenceLabel || 'API Reference',
            meta: 'REST API · OpenAPI',
            url: '/reference/' + lang + '/introduction',
            apiPath: '/api',
            isSection: false,
            isApi: true
        });
        return found;
    }

    function setSearchScope(nextScope) {
        searchScope = nextScope || 'all';
        if (searchFilters) {
            searchFilters.querySelectorAll('[data-search-scope]').forEach(function (btn) {
                var selected = btn.getAttribute('data-search-scope') === searchScope;
                btn.setAttribute('aria-pressed', selected ? 'true' : 'false');
                btn.classList.toggle('is-active', selected);
            });
        }
        if (searchInput) {
            renderResults(searchInput.value);
        }
    }

    function updateSearchClearButton() {
        if (!searchClear || !searchInput) {
            return;
        }
        searchClear.hidden = searchInput.value.length === 0;
    }

    function isSearchOpen() {
        return Boolean(searchModal) && searchModal.classList.contains('is-open');
    }

    /*
     * `text`, escaped, with every one of `words` in it marked: the words
     * the docs server found for what was typed ("escalation" for
     * "escalaton"), or what was typed itself in the titles search. A
     * word is found as the titles search finds one, by its lower-case
     * letters (normalize), and read as text: no pattern is built from
     * it, so nothing in it needs escaping.
     */
    function highlightWords(text, words) {
        var source = String(text);
        var wanted = (words || []).filter(function (word) {
            return word && word.length > 0;
        }).map(function (word) {
            return { length: String(word).length, letters: normalize(word) };
        });
        if (wanted.length === 0) {
            return escapeHtml(source);
        }
        var html = '';
        var last = 0;
        var offset = 0;
        while (offset < source.length) {
            /* The first of the words that starts here, as an alternation would take it. */
            var length = 0;
            for (var index = 0; index < wanted.length; index++) {
                if (normalize(source.slice(offset, offset + wanted[index].length)) === wanted[index].letters) {
                    length = wanted[index].length;
                    break;
                }
            }
            if (length === 0) {
                offset += 1;
                continue;
            }
            html += escapeHtml(source.slice(last, offset)) + '<mark>' + escapeHtml(source.slice(offset, offset + length)) + '</mark>';
            offset += length;
            last = offset;
        }
        return html + escapeHtml(source.slice(last));
    }

    /*
     * Search asks the docs server (/docs/search/<lang>.json,
     * Utils/DocsSearch.ts), which reads every page in full and forgives
     * a wrong letter, a half-typed word and a reader's other words for
     * the docs' own. While it answers - and if it cannot be reached -
     * the page titles embedded above answer at once.
     */
    var SEARCH_DELAY_MS = 120;
    var searchTimer = null;
    var searchSequence = 0;
    var serverAnswer = null;
    // What the box said when the server could not answer: the titles' answer is the last word.
    var serverFailedFor = null;

    function showIfCurrent(rawQuery) {
        if (isSearchOpen() && searchInput.value === rawQuery) {
            renderResults(rawQuery);
        }
    }

    function askServer(rawQuery) {
        if (!window.fetch) {
            return;
        }
        var sequence = ++searchSequence;
        window.clearTimeout(searchTimer);
        searchTimer = window.setTimeout(function () {
            window.fetch('/docs/search/' + encodeURIComponent(window.__docsLang || 'en') + '.json?q=' + encodeURIComponent(rawQuery))
                .then(function (response) {
                    return response.ok ? response.json() : null;
                })
                .then(function (answer) {
                    /* Only the answer to what the box says now. */
                    if (sequence !== searchSequence) {
                        return;
                    }
                    if (!answer || !Array.isArray(answer.results)) {
                        serverFailedFor = rawQuery;
                    } else {
                        serverAnswer = { query: rawQuery, results: answer.results, words: answer.words || [] };
                    }
                    showIfCurrent(rawQuery);
                })
                .catch(function () {
                    /* Offline or blocked: the titles search keeps answering. */
                    if (sequence === searchSequence) {
                        serverFailedFor = rawQuery;
                        showIfCurrent(rawQuery);
                    }
                });
        }, SEARCH_DELAY_MS);
    }

    function normalize(value) {
        return String(value || '').toLowerCase();
    }

    // Every word of the query appears somewhere in the text.
    function hasEveryTerm(text, terms) {
        var haystack = normalize(text);
        for (var i = 0; i < terms.length; i++) {
            if (haystack.indexOf(terms[i]) === -1) {
                return false;
            }
        }
        return true;
    }

    // The pages whose title (and group) holds what was typed: the answer before the server's.
    function findTitleMatches(query) {
        var terms = query.split(/\s+/).filter(function (term) { return term.length > 0; });
        var found = [];

        searchIndex.forEach(function (item) {
            var titlePosition = normalize(item.title).indexOf(query);
            if (titlePosition !== -1 || hasEveryTerm(item.title + ' ' + item.category, terms)) {
                found.push({
                    title: item.title,
                    meta: item.category,
                    url: item.url,
                    isSection: false,
                    score: titlePosition === -1 ? 400 : 1000 - titlePosition
                });
            }
        });

        return found.sort(function (a, b) {
            return b.score - a.score;
        }).slice(0, 30);
    }

    /*
     * What to show for what the box says: the server's answer once it
     * has one for exactly that, the titles search until then.
     */
    function findMatches(rawQuery, query) {
        if (serverAnswer && serverAnswer.query === rawQuery) {
            return {
                words: serverAnswer.words,
                items: serverAnswer.results.map(function (result) {
                    return {
                        title: result.title,
                        meta: result.where,
                        detail: result.snippet,
                        url: result.url,
                        isSection: Boolean(result.isSection)
                    };
                })
            };
        }
        return { words: [query], items: findTitleMatches(query) };
    }

    var pageIcon = '<svg class="h-4 w-4 flex-none opacity-40" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M9 12h6m-6 4h6m2 5H7a2 2 0 01-2-2V5a2 2 0 012-2h5.586a1 1 0 01.707.293l5.414 5.414a1 1 0 01.293.707V19a2 2 0 01-2 2z"/></svg>';
    var sectionIcon = '<svg class="h-4 w-4 flex-none opacity-40" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M7 20l4-16m2 16l4-16M6 9h14M4 15h14"/></svg>';
    var apiIcon = '<svg class="h-4 w-4 flex-none opacity-50" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M10 20l4-16m4 4l4 4-4 4M6 16l-4-4 4-4"/></svg>';

    function renderResultItemHtml(item, index, highlightList) {
        var icon = item.isApi ? apiIcon : (item.isSection ? sectionIcon : pageIcon);
        var trailingBadge = item.apiPath
            ? '<span class="docs-search__path">' + highlightWords(item.apiPath, highlightList) + '</span>'
            : (item.isApi ? '<span class="docs-search__badge">' + escapeHtml(i18n.searchApiBadge || 'API') + '</span>' : '');
        return '<a href="' + escapeHtml(item.url) + '" role="option" id="search-result-' + index + '"' +
            ' data-result-index="' + index + '"' +
            ' aria-selected="' + (index === 0) + '"' +
            ' class="docs-search__item' + (index === 0 ? ' is-highlighted' : '') + '">' +
            icon +
            '<span class="min-w-0 flex-1">' +
            '<span class="docs-search__item-row">' +
            '<span class="docs-search__item-title truncate">' + highlightWords(item.title, highlightList) + '</span>' +
            trailingBadge +
            '</span>' +
            '<span class="docs-search__item-meta block truncate">' + escapeHtml(item.meta || '') + '</span>' +
            (item.detail ? '<span class="docs-search__item-detail block truncate">' + highlightWords(item.detail, highlightList) + '</span>' : '') +
            '</span>' +
            '<svg class="docs-rtl-mirror h-3.5 w-3.5 flex-none opacity-30" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M9 5l7 7-7 7"/></svg>' +
            '</a>';
    }

    function renderResults(rawQuery) {
        var query = rawQuery.toLowerCase().trim();
        searchInput.setAttribute('aria-expanded', 'true');

        if (!query) {
            forgetFoundNothing();
            matches = [];
            var htmlParts = [];
            var recent = readRecentSearches().filter(function (entry) {
                if (searchScope === 'docs') { return !entry.isApi; }
                if (searchScope === 'api') { return Boolean(entry.isApi); }
                return true;
            });
            if (recent.length > 0) {
                htmlParts.push('<div class="docs-search__group-header" role="presentation"><span>' + escapeHtml(i18n.searchRecent || 'Recent') + '</span><button type="button" class="docs-search__clear-recent" data-clear-recent>' + escapeHtml(i18n.searchClearRecent || 'Clear') + '</button></div>');
                recent.forEach(function (entry) {
                    var idx = matches.length;
                    matches.push(entry);
                    htmlParts.push(renderResultItemHtml(entry, idx, []));
                });
            }

            var quickStarts = [];
            if (searchScope === 'api') {
                var lang = window.__docsLang || 'en';
                quickStarts = [
                    { title: i18n.apiReferenceLabel || 'API Reference', meta: 'Introduction', url: '/reference/' + lang + '/introduction', apiPath: '/api', isApi: true },
                    { title: 'Authentication', meta: i18n.apiReferenceLabel || 'API Reference', url: '/reference/' + lang + '/authentication', isApi: true },
                    { title: 'Monitor', meta: 'Resources', url: '/reference/' + lang + '/monitor', apiPath: '/api/monitor', isApi: true },
                    { title: 'Incident', meta: 'Resources', url: '/reference/' + lang + '/incident', apiPath: '/api/incident', isApi: true },
                    { title: 'OpenAPI Spec', meta: i18n.apiReferenceLabel || 'API Reference', url: '/reference/' + lang + '/openapi', isApi: true }
                ];
            } else {
                quickStarts = getPopularQuickStarts().filter(function (entry) {
                    return searchScope === 'docs' ? !entry.isApi : true;
                });
            }

            if (quickStarts.length > 0) {
                htmlParts.push('<div class="docs-search__group-header" role="presentation"><span>' + escapeHtml(i18n.searchQuickStarts || 'Popular starting points') + '</span></div>');
                quickStarts.forEach(function (entry) {
                    var idx = matches.length;
                    matches.push(entry);
                    htmlParts.push(renderResultItemHtml(entry, idx, []));
                });
            }

            if (matches.length === 0) {
                highlightedIndex = -1;
                searchInput.removeAttribute('aria-activedescendant');
                searchResults.innerHTML = '<div class="docs-search__empty">' + escapeHtml(i18n.typeToSearch || '') + '</div>';
                return;
            }

            highlightedIndex = 0;
            searchResults.innerHTML = htmlParts.join('');
            searchInput.setAttribute('aria-activedescendant', 'search-result-0');
            return;
        }

        var docsFound = searchScope === 'api' ? { words: [query], items: [] } : findMatches(rawQuery, query);
        var apiHits = searchScope === 'docs' ? [] : findApiMatches(query, searchScope === 'api' ? 20 : 5);
        var hasServerAnswer = Boolean(serverAnswer && serverAnswer.query === rawQuery) || serverFailedFor === rawQuery;

        if (docsFound.items.length === 0 && apiHits.length === 0 && searchScope !== 'api' && !hasServerAnswer && window.fetch) {
            /* Nothing by title: say the search is on, and wait for the server, which forgives typos. */
            forgetFoundNothing();
            matches = [];
            highlightedIndex = -1;
            searchInput.removeAttribute('aria-activedescendant');
            searchResults.innerHTML = '<div class="docs-search__empty" data-search-pending>' + escapeHtml(i18n.searching || '') + '</div>';
            return;
        }

        matches = [];
        var sectionsHtml = [];

        if (docsFound.items.length > 0) {
            if (apiHits.length > 0) {
                sectionsHtml.push('<div class="docs-search__group-header" role="presentation"><span>' + escapeHtml(i18n.docsLabel || 'Documentation') + '</span></div>');
            }
            docsFound.items.forEach(function (item) {
                var idx = matches.length;
                matches.push(item);
                sectionsHtml.push(renderResultItemHtml(item, idx, docsFound.words));
            });
        }

        if (apiHits.length > 0) {
            sectionsHtml.push('<div class="docs-search__group-header" role="presentation"><span>' + escapeHtml(i18n.apiReferenceLabel || 'API Reference') + '</span></div>');
            apiHits.forEach(function (item) {
                var idx = matches.length;
                matches.push(item);
                sectionsHtml.push(renderResultItemHtml(item, idx, [query]));
            });
        }

        if (matches.length === 0) {
            highlightedIndex = -1;
            searchInput.removeAttribute('aria-activedescendant');
            var message = (i18n.noResults || '').replace('{{query}}', rawQuery.trim());
            searchResults.innerHTML = '<div class="docs-search__empty">' + escapeHtml(message) + '</div>';
            /* The server answered, with nothing: a search that found nothing. */
            if (searchScope !== 'api' && serverAnswer && serverAnswer.query === rawQuery) {
                noteFoundNothing(rawQuery);
            } else {
                forgetFoundNothing();
            }
            return;
        }

        forgetFoundNothing();
        highlightedIndex = 0;
        searchResults.innerHTML = sectionsHtml.join('');
        searchInput.setAttribute('aria-activedescendant', 'search-result-0');
    }

    function setHighlighted(nextIndex) {
        var items = searchResults.querySelectorAll('.docs-search__item');
        if (items.length === 0) {
            return;
        }
        highlightedIndex = Math.min(Math.max(nextIndex, 0), items.length - 1);
        items.forEach(function (item, index) {
            var isActive = index === highlightedIndex;
            item.classList.toggle('is-highlighted', isActive);
            item.setAttribute('aria-selected', String(isActive));
        });
        searchInput.setAttribute('aria-activedescendant', items[highlightedIndex].id);
        items[highlightedIndex].scrollIntoView({ block: 'nearest' });
    }

    function openSearch() {
        lastFocused = document.activeElement;
        searchOverlay.classList.add('is-open');
        searchModal.classList.add('is-open');
        searchInput.value = '';
        updateSearchClearButton();
        loadApiReferenceIndex();
        setSearchScope('all');
        document.body.classList.add('overflow-hidden');
        searchInput.focus();
    }

    function closeSearch(options) {
        var shouldRestoreFocus = !options || options.restoreFocus !== false;
        if (foundNothingFor) {
            reportFoundNothing(false);
        }
        searchOverlay.classList.remove('is-open');
        searchModal.classList.remove('is-open');
        document.body.classList.remove('overflow-hidden');
        highlightedIndex = -1;
        if (shouldRestoreFocus && lastFocused && lastFocused.focus) {
            lastFocused.focus();
        }
    }

    /*
     * A search that found nothing (#7207), reported where this server
     * sends product analytics (data-search-report="send" on the search
     * box: OneUptime Cloud) and only with the reader's consent, as
     * "Was this page helpful?" is. A search is reported once it settles:
     * 2 characters or more, the docs server's answer in and empty for a
     * second, or the box closed on it - as the Dashboard's Search counts
     * one. A search the server could not answer is not one that found
     * nothing. Each search is reported once; the server takes out every
     * word that could name or reach a person (Utils/DocsSearchReport).
     */
    var SEARCH_SETTLE_MS = 1000;
    var SEARCH_REPORT_MIN_LENGTH = 2;
    /*
     * The most of a search the server keeps (DOCS_SEARCH_REPORT_MAX_LENGTH):
     * the rest is cut here, so a report always fits the 2 KB the server
     * takes in one (DOCS_REPORT_REQUEST_BODY_LIMIT, #10672).
     */
    var SEARCH_REPORT_MAX_LENGTH = 500;
    var isSearchReported = Boolean(searchModal) && searchModal.getAttribute('data-search-report') === 'send';
    var foundNothingFor = null;
    var reportedNothingFor = null;
    var foundNothingTimer = null;

    function reportFoundNothing(isLeaving) {
        window.clearTimeout(foundNothingTimer);
        var query = foundNothingFor;
        foundNothingFor = null;
        if (!query || query === reportedNothingFor || !isMeasurementAllowed()) {
            return;
        }
        reportedNothingFor = query;
        postToDocs('/docs/search/found-nothing', JSON.stringify({
            query: query.slice(0, SEARCH_REPORT_MAX_LENGTH),
            language: window.__docsLang || 'en'
        }), isLeaving);
    }

    function noteFoundNothing(rawQuery) {
        var query = String(rawQuery || '').trim();
        if (!isSearchReported || query.length < SEARCH_REPORT_MIN_LENGTH || query === reportedNothingFor) {
            return;
        }
        if (query === foundNothingFor) {
            return;
        }
        foundNothingFor = query;
        window.clearTimeout(foundNothingTimer);
        foundNothingTimer = window.setTimeout(function () {
            reportFoundNothing(false);
        }, SEARCH_SETTLE_MS);
    }

    function forgetFoundNothing() {
        foundNothingFor = null;
        window.clearTimeout(foundNothingTimer);
    }

    if (searchModal && searchOverlay && searchInput && searchResults) {
        document.querySelectorAll('[data-search-open]').forEach(function (trigger) {
            trigger.addEventListener('click', openSearch);
        });
        searchOverlay.addEventListener('click', closeSearch);
        if (searchClose) {
            searchClose.addEventListener('click', closeSearch);
        }
        if (searchClear) {
            searchClear.addEventListener('click', function () {
                searchInput.value = '';
                updateSearchClearButton();
                searchSequence++;
                window.clearTimeout(searchTimer);
                renderResults('');
                searchInput.focus();
            });
        }
        if (searchFilters) {
            searchFilters.addEventListener('click', function (event) {
                var btn = event.target && event.target.closest ? event.target.closest('[data-search-scope]') : null;
                if (btn) {
                    setSearchScope(btn.getAttribute('data-search-scope'));
                    searchInput.focus();
                }
            });
        }
        searchResults.addEventListener('click', function (event) {
            var clearRecentBtn = event.target && event.target.closest ? event.target.closest('[data-clear-recent]') : null;
            if (clearRecentBtn) {
                event.preventDefault();
                clearRecentSearches();
                renderResults(searchInput.value);
                searchInput.focus();
                return;
            }
            var item = event.target && event.target.closest ? event.target.closest('.docs-search__item') : null;
            if (item) {
                var idx = Number(item.getAttribute('data-result-index'));
                if (!Number.isNaN(idx) && matches[idx]) {
                    saveRecentSearch(matches[idx]);
                }
                /*
                 * Close before navigation so same-page #anchor links do not
                 * leave the dialog open with body scroll locked.
                 */
                closeSearch({ restoreFocus: false });
            }
        });
        searchInput.addEventListener('input', function () {
            var rawQuery = searchInput.value;
            updateSearchClearButton();
            renderResults(rawQuery);
            if (rawQuery.trim()) {
                askServer(rawQuery);
            } else {
                searchSequence++;
                window.clearTimeout(searchTimer);
            }
        });
    }

    document.addEventListener('keydown', function (event) {
        if (searchModal && (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
            event.preventDefault();
            if (isSearchOpen()) {
                closeSearch();
            } else {
                openSearch();
            }
            return;
        }

        if (event.key === 'Escape') {
            if (isSearchOpen()) {
                closeSearch();
            }
            closeDrawer();
            return;
        }

        if (isDrawerOpen() && event.key === 'Tab') {
            var drawerStops = focusableIn(drawer);
            if (drawerStops.length > 0) {
                var firstStop = drawerStops[0];
                var lastStop = drawerStops[drawerStops.length - 1];
                if (event.shiftKey && document.activeElement === firstStop) {
                    event.preventDefault();
                    lastStop.focus();
                } else if (!event.shiftKey && document.activeElement === lastStop) {
                    event.preventDefault();
                    firstStop.focus();
                } else if (!drawer.contains(document.activeElement)) {
                    event.preventDefault();
                    firstStop.focus();
                }
            }
            return;
        }

        if (!isSearchOpen()) {
            /* `/` is the conventional docs shortcut for jumping to search. */
            var active = document.activeElement;
            var typingElsewhere = Boolean(active) &&
                (/^(INPUT|TEXTAREA|SELECT)$/.test(active.tagName) || active.isContentEditable);
            if (searchModal && event.key === '/' && !typingElsewhere) {
                event.preventDefault();
                openSearch();
            }
            return;
        }

        if (event.key === 'ArrowDown') {
            event.preventDefault();
            setHighlighted(highlightedIndex + 1);
        } else if (event.key === 'ArrowUp') {
            event.preventDefault();
            setHighlighted(highlightedIndex - 1);
        } else if (event.key === 'Enter' && highlightedIndex >= 0 && matches[highlightedIndex]) {
            event.preventDefault();
            var chosen = matches[highlightedIndex];
            saveRecentSearch(chosen);
            closeSearch({ restoreFocus: false });
            window.location.href = chosen.url;
        } else if (event.key === 'Tab') {
            var modalStops = [searchInput, searchClear, searchClose].filter(function (el) {
                return Boolean(el) && !el.hidden;
            });
            if (modalStops.length > 1) {
                var currentIdx = modalStops.indexOf(document.activeElement);
                var nextIdx = event.shiftKey
                    ? (currentIdx <= 0 ? modalStops.length - 1 : currentIdx - 1)
                    : (currentIdx === -1 || currentIdx >= modalStops.length - 1 ? 0 : currentIdx + 1);
                event.preventDefault();
                modalStops[nextIdx].focus();
            } else {
                event.preventDefault();
                searchInput.focus();
            }
        }
    });

    /* ===================== Was this page helpful? ==================== */
    /*
     * Views/Partials/PageFeedback.ejs. Where the docs may send an answer
     * (data-feedback-mode="send": product analytics is set up, which is
     * OneUptime Cloud), it is posted to /docs/feedback - and only with
     * the reader's consent, by the rule the Dashboard's events follow
     * (Common/Utils/Analytics isProductAnalyticsAllowed): never after
     * "Reject all", and not under Global Privacy Control unless the
     * reader accepted. Where this server's admins keep the answers
     * (data-feedback-mode="keep", #7209), it is posted to /docs/feedback
     * too, for them: it names nobody and goes nowhere else, as the line
     * under the question says, so it is the reader's answer to give. A
     * no waits for its reason, and goes without one when the reader
     * leaves the page or after a while. Anywhere else nothing is posted:
     * a no offers the GitHub issue, already written.
     */
    var FEEDBACK_REASON_WAIT_MS = 30000;
    var feedbackBox = document.querySelector('[data-docs-feedback]');

    /*
     * Posts a few bytes of JSON to the docs server, as the page is left
     * (a beacon) or not, and never says a word about a failure: an
     * answer or a report is never worth an error on the page.
     */
    function postToDocs(url, body, isLeaving) {
        try {
            if (isLeaving && window.navigator && typeof window.navigator.sendBeacon === 'function') {
                window.navigator.sendBeacon(url, new Blob([body], { type: 'application/json' }));
                return;
            }
            if (window.fetch) {
                window.fetch(url, {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: body,
                    keepalive: true
                }).catch(function () {
                    /* As above. */
                });
            }
        } catch (error) {
            /* As above. */
        }
    }

    function isMeasurementAllowed() {
        var consent = 'unset';
        try {
            if (window.oneUptimeConsent && typeof window.oneUptimeConsent.state === 'function') {
                consent = window.oneUptimeConsent.state();
            } else {
                var stored = window.localStorage.getItem('cookiesAccepted');
                consent = stored === 'true' ? 'granted' : (stored === 'false' ? 'denied' : 'unset');
            }
        } catch (error) {
            consent = 'unset';
        }
        if (consent === 'granted') {
            return true;
        }
        if (consent === 'denied') {
            return false;
        }
        try {
            return !(window.navigator && window.navigator.globalPrivacyControl === true);
        } catch (error) {
            return true;
        }
    }

    if (feedbackBox) {
        var feedbackMode = feedbackBox.getAttribute('data-feedback-mode');
        var feedbackSent = false;
        var pendingNo = null;
        var pendingTimer = null;

        var showFeedbackStep = function (step) {
            feedbackBox.querySelectorAll('[data-feedback-step]').forEach(function (element) {
                element.hidden = element.getAttribute('data-feedback-step') !== step;
            });
        };

        // Whether an answer is posted at all: sent with consent, or kept for the admins.
        var isFeedbackPosted = feedbackMode === 'send' || feedbackMode === 'keep';

        var postFeedback = function (answer, isLeaving) {
            if (!isFeedbackPosted || feedbackSent) {
                return;
            }
            if (feedbackMode === 'send' && !isMeasurementAllowed()) {
                return;
            }
            feedbackSent = true;
            postToDocs('/docs/feedback', JSON.stringify({
                page: feedbackBox.getAttribute('data-feedback-page') || '',
                language: feedbackBox.getAttribute('data-feedback-language') || '',
                isHelpful: answer.isHelpful,
                reason: answer.reason || undefined
            }), isLeaving);
        };

        var sendPendingNo = function (isLeaving) {
            if (!pendingNo) {
                return;
            }
            window.clearTimeout(pendingTimer);
            var answer = pendingNo;
            pendingNo = null;
            postFeedback(answer, isLeaving);
        };

        feedbackBox.querySelectorAll('[data-feedback-answer]').forEach(function (button) {
            button.addEventListener('click', function () {
                if (button.getAttribute('data-feedback-answer') === 'yes') {
                    postFeedback({ isHelpful: true }, false);
                    showFeedbackStep('thanks');
                    return;
                }
                showFeedbackStep('no');
                if (isFeedbackPosted) {
                    pendingNo = { isHelpful: false };
                    pendingTimer = window.setTimeout(function () {
                        sendPendingNo(false);
                    }, FEEDBACK_REASON_WAIT_MS);
                }
            });
        });

        feedbackBox.querySelectorAll('[data-feedback-reason]').forEach(function (button) {
            button.addEventListener('click', function () {
                if (pendingNo) {
                    pendingNo.reason = button.getAttribute('data-feedback-reason') || undefined;
                }
                sendPendingNo(false);
                showFeedbackStep('thanks');
            });
        });

        window.addEventListener('pagehide', function () {
            sendPendingNo(true);
        });

        feedbackBox.hidden = false;
    }

    window.addEventListener('pagehide', function () {
        if (foundNothingFor) {
            reportFoundNothing(true);
        }
    });

    /* ================= Scroll progress + header state ============== */
    var progressBar = document.getElementById('scroll-progress');
    var header = document.getElementById('docs-header');

    function updateScrollChrome() {
        var scrollTop = window.scrollY || document.documentElement.scrollTop;
        var scrollable = document.documentElement.scrollHeight - document.documentElement.clientHeight;
        if (progressBar) {
            progressBar.style.width = (scrollable > 0 ? (scrollTop / scrollable) * 100 : 0) + '%';
        }
        if (header) {
            header.classList.toggle('is-scrolled', scrollTop > 8);
        }
    }

    window.addEventListener('scroll', function () {
        scheduleScrollWork(updateScrollChrome);
    }, { passive: true });
    updateScrollChrome();

    /* ======================= Language switcher ===================== */
    /*
     * The place the address points at, as every copy of the page names
     * it, so the page picked in another language opens there too: a
     * heading by its English anchor, which a translated copy answers as
     * well (Utils/AnchorAliases.ts). An English copy's heading has it as
     * its id; a translated heading names it in data-english-anchor, and
     * so does the heading of the mark it answers with. A translated
     * heading with none - its copy's headings do not line up with the
     * English page's - is a place no other copy has, so the page opens
     * at its top, as it always did. Anything else keeps its id: it is
     * the same in every copy.
     */
    function placeInEveryCopy() {
        var hash = window.location.hash.slice(1);
        if (!hash) {
            return '';
        }
        var id = hash;
        try {
            id = decodeURIComponent(hash);
        } catch (error) {
            /* Not percent-encoding: the id as it is written. */
        }
        var target = document.getElementById(id);
        if (!target) {
            return '';
        }
        var heading = target.closest('.docs-heading');
        if (!heading) {
            return id;
        }
        if (heading.hasAttribute('data-english-anchor')) {
            return heading.getAttribute('data-english-anchor') || '';
        }
        var copyLanguage = (article && article.getAttribute('lang')) || window.__docsLang;
        return copyLanguage === 'en' ? heading.id : '';
    }

    document.querySelectorAll('[data-language-switcher]').forEach(function (switcher) {
        switcher.addEventListener('change', function () {
            var currentPath = switcher.getAttribute('data-current-path') || '';
            var place = placeInEveryCopy();
            window.location.href = currentPath.replace(/^\/docs\/[^/]+/, '/docs/' + switcher.value) + (place ? '#' + encodeURIComponent(place) : '');
        });
    });
})();
