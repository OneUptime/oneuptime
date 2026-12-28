/*
 * A blog post's features (table of contents, back to top, heading links,
 * the lightbox, long code folding, copy link, the validation report): one
 * file every post shares, so a reader's browser keeps it a year instead of
 * reading it again inside every post (#12711). Blog/Post.ejs loads it with
 * `defer` where it was inline, at the end of the page, so it runs as it did:
 * once everything it works on is parsed. The post's <head> preloads it.
 */

(function(){
    /*
     * The page's features, one function each, run one by one at
     * the bottom. A feature with nothing to do returns from its
     * own function, and one that fails is logged, so neither
     * stops the others: a post without an h2 heading has no
     * table of contents, which used to return from this whole
     * script and leave the rest of the page without back to
     * top, image hints, heading links, the lightbox, long code
     * folding, copy link and the validation report.
     */

    // Language name mapping for display
    var langNames = {
        'js': 'JavaScript', 'javascript': 'JavaScript', 'ts': 'TypeScript', 'typescript': 'TypeScript',
        'py': 'Python', 'python': 'Python', 'rb': 'Ruby', 'ruby': 'Ruby',
        'go': 'Go', 'java': 'Java', 'css': 'CSS', 'html': 'HTML', 'xml': 'XML',
        'json': 'JSON', 'yaml': 'YAML', 'yml': 'YAML', 'sql': 'SQL',
        'bash': 'Bash', 'shell': 'Shell', 'sh': 'Shell', 'zsh': 'Shell',
        'dockerfile': 'Dockerfile', 'docker': 'Dockerfile',
        'rust': 'Rust', 'cpp': 'C++', 'c': 'C', 'csharp': 'C#',
        'php': 'PHP', 'graphql': 'GraphQL', 'http': 'HTTP',
        'markdown': 'Markdown', 'md': 'Markdown', 'plaintext': 'Text'
    };

    /*
     * Text onto the clipboard, resolving whether it got there
     * (the website's copy of Common/UI/Utils/Clipboard.ts,
     * issue #5132): the async clipboard, then - when that is
     * missing or refuses (an unfocused document) - the older
     * copy command. A button says Copied only when this
     * resolves true, and Copy failed otherwise.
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
            if (focused && focused !== document.body && typeof focused.focus === 'function') {
                focused.focus();
            }
        }
    }

    function copyText(text) {
        var useCommand = function() {
            return copyWithCommand(text);
        };
        try {
            if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
                return navigator.clipboard.writeText(text).then(function() {
                    return true;
                }, useCommand);
            }
        } catch (error) {
            /* Refused outright: the older command may still copy. */
        }
        return Promise.resolve(useCommand());
    }

    // Add copy button and language label to code blocks
    function codeBlockHeaders() {
        var codeBlocks = document.querySelectorAll('.blog-body pre');
        codeBlocks.forEach(function(pre) {
            var codeEl = pre.querySelector('code');
            if(!codeEl) return;

            // Detect language from class
            var lang = '';
            var classes = (codeEl.className || '').split(/\s+/);
            for(var i = 0; i < classes.length; i++){
                var m = classes[i].match(/^(?:language-|hljs-)(.+)$/);
                if(m && m[1] !== 'hljs'){ lang = m[1]; break; }
            }
            if(!lang && codeEl.dataset && codeEl.dataset.highlightedLanguage){
                lang = codeEl.dataset.highlightedLanguage;
            }

            var displayLang = langNames[lang] || (lang ? lang.charAt(0).toUpperCase() + lang.slice(1) : '');

            // Create header bar
            var header = document.createElement('div');
            header.className = 'code-block-header';

            // Language label
            var labelEl = document.createElement('span');
            labelEl.className = 'code-lang-label';
            labelEl.textContent = displayLang;
            header.appendChild(labelEl);

            // Copy button
            var copyBtn = document.createElement('button');
            copyBtn.className = 'code-copy-btn';
            copyBtn.setAttribute('aria-label', 'Copy code');
            // What it says after a copy is said to a screen reader too.
            copyBtn.setAttribute('aria-live', 'polite');
            var copyIcon = '<svg fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1"/></svg>';
            var checkIcon = '<svg fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M5 13l4 4L19 7"/></svg>';
            var alertIcon = '<svg fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M12 9v3.75m0 3.75h.008M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/></svg>';
            var resetTimer = null;
            copyBtn.innerHTML = copyIcon + '<span>Copy</span>';
            copyBtn.addEventListener('click', function(){
                var text = codeEl.textContent || '';
                copyText(text).then(function(copied){
                    clearTimeout(resetTimer);
                    copyBtn.classList.toggle('copied', copied);
                    copyBtn.classList.toggle('copy-failed', !copied);
                    copyBtn.innerHTML = copied
                        ? checkIcon + '<span>Copied!</span>'
                        : alertIcon + '<span>Copy failed</span>';
                    if(!copied){
                        // The code, selected where it is, to copy by hand.
                        var selection = window.getSelection && window.getSelection();
                        if(selection){
                            selection.selectAllChildren(codeEl);
                        }
                    }
                    resetTimer = setTimeout(function(){
                        copyBtn.classList.remove('copied', 'copy-failed');
                        copyBtn.innerHTML = copyIcon + '<span>Copy</span>';
                    }, copied ? 2000 : 4000);
                });
            });
            header.appendChild(copyBtn);

            pre.style.position = 'relative';
            pre.insertBefore(header, pre.firstChild);
        });
    }

    // Reading time
    function readingTime() {
        const container = document.querySelector('.blog-body');
        if(container){
            const text = container.textContent || '';
            const words = text.trim().split(/\s+/).filter(Boolean).length;
            const minutes = Math.max(1, Math.round(words / 200));
            const rt = minutes + ' min read';
            const el = document.getElementById('reading-time');
            if(el){ el.insertAdjacentText('beforeend', rt); }
            const el2 = document.getElementById('reading-time-inline');
            if(el2){ el2.textContent = rt; }
        }
    }

    // Reading progress indicator
    function readingProgress() {
        const progressBar = document.getElementById('reading-progress');
        const target = document.querySelector('.blog-body');
        if(progressBar && target){
            let start = 0;
            let end = 0;
            const recalc = () => {
                const rect = target.getBoundingClientRect();
                const scrollTop = window.scrollY || window.pageYOffset;
                start = scrollTop + rect.top - 120;
                end = start + target.offsetHeight;
            };
            const update = () => {
                if(!end){ recalc(); }
                const scrollPos = window.scrollY || window.pageYOffset;
                const distance = end - start;
                if(distance <= 0){ return; }
                const progress = Math.min(1, Math.max(0, (scrollPos - start) / distance));
                progressBar.style.width = (progress * 100).toFixed(2) + '%';
            };
            recalc();
            window.addEventListener('scroll', update, { passive: true });
            window.addEventListener('resize', () => {
                end = 0;
                recalc();
                update();
            });
            update();
        }
    }

    // TOC with active state tracking and sticky positioning
    function tableOfContents() {
        const container = document.querySelector('.blog-body');
        const contentWrapper = document.getElementById('content-wrapper');
        if(!container){ return; }
        const headings = container.querySelectorAll('h2');
        if(!headings.length){
            // Nothing to list: leave out the empty "On this page" panel.
            var emptyToc = document.getElementById('floating-toc');
            if(emptyToc){ emptyToc.remove(); }
            return;
        }
        const toc = document.getElementById('toc');
        const floatingToc = document.getElementById('floating-toc');
        if(!toc){ return; }
        const tocLinks = [];
        headings.forEach(h => {
            if(!h.id){
                h.id = h.textContent.toLowerCase().replace(/[^a-z0-9]+/g,'-').replace(/^-+|-+$/g,'');
            }
            const a = document.createElement('a');
            a.href = '#' + h.id;
            a.textContent = h.textContent;
            a.className = h.tagName === 'H3' ? 'toc-h3' : '';
            a.dataset.target = h.id;
            toc.appendChild(a);
            tocLinks.push({ link: a, heading: h });
        });

        // Track active TOC item and position on scroll
        const updateToc = () => {
            const scrollPos = window.scrollY + 150;
            let activeIndex = 0;
            tocLinks.forEach((item, i) => {
                const rect = item.heading.getBoundingClientRect();
                const top = rect.top + window.scrollY;
                if(scrollPos >= top){
                    activeIndex = i;
                }
            });
            tocLinks.forEach((item, i) => {
                if(i === activeIndex){
                    item.link.classList.add('toc-active');
                } else {
                    item.link.classList.remove('toc-active');
                }
            });

            // Handle TOC positioning: top (absolute), fixed, or bottom (absolute)
            if(floatingToc && contentWrapper){
                const wrapperRect = contentWrapper.getBoundingClientRect();
                const tocHeight = floatingToc.offsetHeight;
                const viewportHeight = window.innerHeight;
                const fixedTopPosition = (viewportHeight - tocHeight) / 2;

                // When content top is above the point where TOC would be centered
                const shouldBeFixed = wrapperRect.top < fixedTopPosition && wrapperRect.bottom > (fixedTopPosition + tocHeight);

                // When content bottom is above where the fixed TOC would end
                const shouldBeBottom = wrapperRect.bottom <= (fixedTopPosition + tocHeight);

                floatingToc.classList.remove('is-fixed', 'is-bottom');

                if(shouldBeBottom){
                    floatingToc.classList.add('is-bottom');
                } else if(shouldBeFixed){
                    floatingToc.classList.add('is-fixed');
                }
                // else: stays at absolute top (default)
            }
        };
        window.addEventListener('scroll', updateToc, { passive: true });
        window.addEventListener('resize', updateToc, { passive: true });
        updateToc();
    }

    // Back to top button
    function backToTop() {
        const backToTopBtn = document.getElementById('back-to-top');
        if(backToTopBtn){
            const toggleVisibility = () => {
                if(window.scrollY > 400){
                    backToTopBtn.classList.add('visible');
                } else {
                    backToTopBtn.classList.remove('visible');
                }
            };
            window.addEventListener('scroll', toggleVisibility, { passive: true });
            toggleVisibility();
            backToTopBtn.addEventListener('click', () => {
                window.scrollTo({ top: 0, behavior: 'smooth' });
            });
        }
    }

    // Stabilize images inside blog body (add width/height if missing & lazy-load non-hero images)
    function imageHints() {
        const imgs = document.querySelectorAll('.blog-body img');
        imgs.forEach((img, index) => {
            // If width/height already specified, skip dimension inference
            if(!img.hasAttribute('width') || !img.hasAttribute('height')){
                if(img.naturalWidth && img.naturalHeight){
                    img.setAttribute('width', img.naturalWidth);
                    img.setAttribute('height', img.naturalHeight);
                } else {
                    // If not yet loaded, attach a one-time listener
                    img.addEventListener('load', function handler(){
                        if(!img.hasAttribute('width') && img.naturalWidth){ img.setAttribute('width', img.naturalWidth); }
                        if(!img.hasAttribute('height') && img.naturalHeight){ img.setAttribute('height', img.naturalHeight); }
                        img.removeEventListener('load', handler);
                    });
                }
            }
            // Lazy-load images after the first one (often top/hero) for better LCP while reducing CLS
            if(index > 0 && !img.hasAttribute('loading')){
                img.setAttribute('loading', 'lazy');
            }
            if(!img.hasAttribute('decoding')){
                img.setAttribute('decoding', 'async');
            }
            // Ensure display block for centered images without causing late shifts
            if(!img.className.includes('inline') && !img.className.includes('block')){
                img.classList.add('block');
            }
        });
    }

    // Anchor links on headings
    function headingLinks() {
        var headingsForAnchors = document.querySelectorAll('.blog-body h1, .blog-body h2, .blog-body h3, .blog-body h4');
        headingsForAnchors.forEach(function(h) {
            if(!h.id){
                h.id = h.textContent.toLowerCase().replace(/[^a-z0-9]+/g,'-').replace(/^-+|-+$/g,'');
            }
            h.style.position = 'relative';
            var anchor = document.createElement('a');
            anchor.href = '#' + h.id;
            anchor.className = 'heading-anchor';
            anchor.setAttribute('aria-label', 'Link to ' + h.textContent);
            anchor.innerHTML = '<svg class="w-4 h-4" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M13.828 10.172a4 4 0 00-5.656 0l-4 4a4 4 0 105.656 5.656l1.102-1.101m-.758-4.899a4 4 0 005.656 0l4-4a4 4 0 00-5.656-5.656l-1.1 1.1"/></svg>';
            h.appendChild(anchor);
        });
    }

    // Image lightbox
    function imageLightbox() {
        var overlay = document.getElementById('lightbox-overlay');
        var lightboxImg = document.getElementById('lightbox-img');
        if(overlay && lightboxImg) {
            var blogImages = document.querySelectorAll('.blog-body img');
            blogImages.forEach(function(img) {
                img.addEventListener('click', function() {
                    lightboxImg.src = img.src;
                    lightboxImg.alt = img.alt || '';
                    overlay.classList.add('active');
                    document.body.style.overflow = 'hidden';
                });
            });
            var closeLightbox = function() {
                overlay.classList.remove('active');
                document.body.style.overflow = '';
                lightboxImg.src = '';
            };
            overlay.addEventListener('click', function(e) {
                if(e.target === overlay || e.target.closest('.blog-lightbox-close')) {
                    closeLightbox();
                }
            });
            document.addEventListener('keydown', function(e) {
                if(e.key === 'Escape' && overlay.classList.contains('active')) {
                    closeLightbox();
                }
            });
        }
    }

    // Collapsible long code blocks (>100 lines)
    function longCodeFolding() {
        var allPres = document.querySelectorAll('.blog-body pre');
        allPres.forEach(function(pre) {
            var codeEl = pre.querySelector('code');
            if(!codeEl) return;
            var lineCount = (codeEl.textContent || '').split('\n').length;
            if(lineCount > 100) {
                pre.classList.add('collapsible-code');
                pre.classList.add('collapsed');
                var expandBtn = document.createElement('button');
                expandBtn.className = 'code-expand-btn';
                expandBtn.innerHTML = '<svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M19 9l-7 7-7-7"/></svg> Show all ' + lineCount + ' lines';
                expandBtn.addEventListener('click', function() {
                    if(pre.classList.contains('collapsed')) {
                        pre.classList.remove('collapsed');
                        expandBtn.innerHTML = '<svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M5 15l7-7 7 7"/></svg> Show less';
                    } else {
                        pre.classList.add('collapsed');
                        expandBtn.innerHTML = '<svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M19 9l-7 7-7-7"/></svg> Show all ' + lineCount + ' lines';
                        pre.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
                    }
                });
                pre.parentNode.insertBefore(expandBtn, pre.nextSibling);
            }
        });
    }

    // Time remaining indicator
    function timeRemaining() {
        var blogBody = document.querySelector('.blog-body');
        var timeRemainingEl = document.getElementById('time-remaining');
        var timeRemainingText = document.getElementById('time-remaining-text');
        if(blogBody && timeRemainingEl && timeRemainingText) {
            var totalWords = (blogBody.textContent || '').trim().split(/\s+/).filter(Boolean).length;
            var wpm = 200;
            var updateTimeRemaining = function() {
                var rect = blogBody.getBoundingClientRect();
                var scrollTop = window.scrollY || window.pageYOffset;
                var bodyTop = scrollTop + rect.top;
                var bodyHeight = blogBody.offsetHeight;
                var progress = Math.min(1, Math.max(0, (scrollTop - bodyTop + window.innerHeight * 0.5) / bodyHeight));
                var wordsRemaining = Math.max(0, Math.round(totalWords * (1 - progress)));
                var minsRemaining = Math.max(0, Math.ceil(wordsRemaining / wpm));

                if(progress > 0.02 && progress < 0.95) {
                    timeRemainingEl.classList.add('visible');
                    if(minsRemaining <= 1) {
                        timeRemainingText.textContent = 'Less than 1 min left';
                    } else {
                        timeRemainingText.textContent = minsRemaining + ' min remaining';
                    }
                } else {
                    timeRemainingEl.classList.remove('visible');
                }
            };
            window.addEventListener('scroll', updateTimeRemaining, { passive: true });
            updateTimeRemaining();
        }
    }

    // Copy link buttons
    function copyLinkButtons() {
        var copyLinkBtns = document.querySelectorAll('.copy-link-btn');
        copyLinkBtns.forEach(function(btn) {
            var resetTimer = null;
            btn.addEventListener('click', function() {
                var url = btn.dataset.url || window.location.href;
                copyText(url).then(function(copied) {
                    var icon = btn.querySelector('.copy-link-icon');
                    var check = btn.querySelector('.copy-link-check');
                    clearTimeout(resetTimer);
                    if(copied) {
                        if(icon) icon.classList.add('hidden');
                        if(check) check.classList.remove('hidden');
                    }
                    btn.classList.toggle('copy-failed', !copied);
                    btn.setAttribute('title', copied ? 'Link copied' : 'Copy failed');
                    resetTimer = setTimeout(function() {
                        if(icon) icon.classList.remove('hidden');
                        if(check) check.classList.add('hidden');
                        btn.classList.remove('copy-failed');
                        btn.setAttribute('title', 'Copy link');
                    }, copied ? 2000 : 4000);
                });
            });
        });
    }

    // Validation report modal: open from the footer badge, lazily load the report on first open.
    function validationReport() {
        var validationModal = document.getElementById('validation-modal');
        var validationOpenBtn = document.getElementById('validation-open');
        if (validationModal && validationOpenBtn) {
            var validationBackdrop = document.getElementById('validation-modal-backdrop');
            var validationPanelEl = document.getElementById('validation-modal-panel');
            var validationContent = document.getElementById('validation-modal-content');
            var validationLoaded = false;
            var lastFocused = null;

            var loadReport = function() {
                if (validationLoaded) { return; }
                validationLoaded = true;
                var file = validationModal.dataset.file;
                fetch('/blog/post/' + encodeURIComponent(file) + '/validation-summary')
                    .then(function(resp) {
                        if (!resp.ok) { throw new Error('Not available'); }
                        return resp.text();
                    })
                    .then(function(html) {
                        if (validationContent) { validationContent.innerHTML = html; }
                    })
                    .catch(function() {
                        validationLoaded = false;
                        if (validationContent) {
                            validationContent.innerHTML = '<div class="text-sm text-gray-500 py-6 text-center">The validation report is not available for this post.</div>';
                        }
                    });
            };

            var openModal = function() {
                lastFocused = document.activeElement;
                validationModal.classList.remove('hidden');
                document.body.style.overflow = 'hidden';
                // next frame so the transition runs
                requestAnimationFrame(function() {
                    if (validationBackdrop) { validationBackdrop.classList.remove('opacity-0'); }
                    if (validationPanelEl) { validationPanelEl.classList.remove('opacity-0', 'translate-y-4'); }
                });
                var closeBtn = validationModal.querySelector('.validation-close');
                if (closeBtn) { closeBtn.focus(); }
                loadReport();
            };

            var closeModal = function() {
                if (validationBackdrop) { validationBackdrop.classList.add('opacity-0'); }
                if (validationPanelEl) { validationPanelEl.classList.add('opacity-0', 'translate-y-4'); }
                document.body.style.overflow = '';
                setTimeout(function() { validationModal.classList.add('hidden'); }, 200);
                if (lastFocused && lastFocused.focus) { lastFocused.focus(); }
            };

            validationOpenBtn.addEventListener('click', openModal);
            validationModal.querySelectorAll('.validation-close').forEach(function(btn) {
                btn.addEventListener('click', closeModal);
            });
            if (validationBackdrop) { validationBackdrop.addEventListener('click', closeModal); }
            document.addEventListener('keydown', function(e) {
                if (e.key === 'Escape' && !validationModal.classList.contains('hidden')) {
                    closeModal();
                }
            });
        }
    }

    [
        codeBlockHeaders,
        readingTime,
        readingProgress,
        tableOfContents,
        backToTop,
        imageHints,
        headingLinks,
        imageLightbox,
        longCodeFolding,
        timeRemaining,
        copyLinkButtons,
        validationReport
    ].forEach(function(feature){
        try {
            feature();
        } catch (error) {
            console.error('Blog page: ' + feature.name + ' did not run', error);
        }
    });
})();
