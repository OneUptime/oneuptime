/*
 * The docs' diagrams, a module linked from Views/Partials/Head.ejs by an
 * address that names its content (#12600).
 */
/*
 * Mermaid is ~750KB before its first diagram, plus a chunk per diagram type
 * (and KaTeX for a $$...$$ label). Fetch it only on the handful of pages
 * that actually draw a diagram. The image builds it from mermaid's source
 * with the dependencies npm installed - see Common/Scripts/
 * build-mermaid-browser.js.
 *
 * A diagram that cannot be drawn - it does not parse, or this server has
 * no mermaid build - keeps its source, laid out as it was written, under
 * a short note saying so, and the rest of the page is drawn as usual.
 */
const diagrams = Array.prototype.slice.call(document.querySelectorAll('.mermaid'));
if (diagrams.length > 0) {
    /*
     * Keep the definitions: rendering replaces each node's contents with an
     * SVG, so re-theming after a light/dark switch needs the source back.
     */
    const definitions = diagrams.map((node) => {
        return node.textContent;
    });
    const noteMeta = document.querySelector('meta[name="oneuptime-docs-diagram-not-drawn"]');
    const notDrawnText = (noteMeta && noteMeta.getAttribute('content')) || 'This diagram could not be drawn.';

    // Its source, and the note above it - once, however often it is redrawn.
    const showSource = (index) => {
        const node = diagrams[index];
        node.textContent = definitions[index];
        node.setAttribute('data-diagram', 'source');
        const previous = node.previousElementSibling;
        if (!previous || !previous.classList.contains('docs-diagram__note')) {
            const note = document.createElement('p');
            note.className = 'docs-diagram__note';
            // The diagram's box is always left to right; the note reads the way its language does.
            note.setAttribute('dir', 'auto');
            note.textContent = notDrawnText;
            node.before(note);
        }
    };

    let mermaid = null;
    try {
        mermaid = (await import('/oneuptime-assets/mermaid/mermaid.mjs')).default;
    } catch (error) {
        console.error('Mermaid could not be loaded, so the diagrams on this page are shown as text', error);
        diagrams.forEach((node, index) => {
            showSource(index);
        });
    }

    /*
     * mermaid draws in a working element of its own and measures every
     * label with the page's layout, so that element must be in the page
     * while it draws. Given no container it appends it to the end of the
     * body - where, without suppressErrorRendering below, it left its
     * "Syntax error in text" graphic for a diagram that did not parse - and
     * first removes the diagram on the page that has the same id, which on
     * a theme switch is the one the reader is looking at. So each diagram
     * is drawn in a container of its own, laid out but never seen: the
     * diagram on the page stays until the new one replaces it, and the
     * container goes when the drawing is done, whatever happened.
     */
    const renderInOwnContainer = async (id, definition) => {
        const container = document.createElement('div');
        container.setAttribute('aria-hidden', 'true');
        container.style.cssText = 'position:absolute;top:0;width:100%;height:0;overflow:hidden;visibility:hidden;pointer-events:none;';
        document.body.appendChild(container);
        try {
            return await mermaid.render(id, definition, container);
        } finally {
            container.remove();
        }
    };

    /*
     * Each draw gives its diagrams ids of their own: mermaid finds the
     * diagram it is drawing by id, and on a redraw the one on the page
     * still has the last draw's. A draw that a newer one has overtaken (the
     * theme switched twice in a row) stops where it is.
     */
    let latestDraw = 0;

    /*
     * How much smaller than mermaid laid it out a diagram may be drawn
     * to fit the column: its 16px labels down to 12px, the size of a
     * callout's label and a code sample's file name. A diagram up to
     * 786px wide fits the 590px column whole.
     */
    const MIN_DIAGRAM_SCALE = 3 / 4;

    /*
     * Diagrams in the docs' own colours (Static/css/style.css), not
     * mermaid's stock yellow and lavender: boxes in the accent's soft
     * tint, lines and frames in the page's greys, and labels on the
     * diagram box's own background (--docs-bg-raised), so a label sits
     * on its line without a grey patch around it. Set in the page's
     * font, which mermaid measures every label in.
     */
    const DIAGRAM_FONT = 'Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
    const DIAGRAM_COLOURS = {
        light: {
            darkMode: false,
            fontFamily: DIAGRAM_FONT,
            background: '#ffffff',
            primaryColor: '#eef2ff',
            primaryBorderColor: '#a5b4fc',
            primaryTextColor: '#18181b',
            secondaryColor: '#f4f4f5',
            secondaryBorderColor: '#d4d4d8',
            secondaryTextColor: '#27272a',
            tertiaryColor: '#fafafa',
            tertiaryBorderColor: '#e4e4e7',
            tertiaryTextColor: '#27272a',
            mainBkg: '#eef2ff',
            nodeBorder: '#a5b4fc',
            clusterBkg: '#fafafa',
            clusterBorder: '#e4e4e7',
            lineColor: '#a1a1aa',
            textColor: '#3f3f46',
            titleColor: '#18181b',
            edgeLabelBackground: '#ffffff',
            noteBkgColor: '#fffbeb',
            noteBorderColor: '#fcd34d',
            noteTextColor: '#3f3f46',
            actorBkg: '#eef2ff',
            actorBorder: '#a5b4fc',
            actorTextColor: '#18181b',
            actorLineColor: '#d4d4d8',
            signalColor: '#71717a',
            signalTextColor: '#27272a',
            labelBoxBkgColor: '#f4f4f5',
            labelBoxBorderColor: '#d4d4d8',
            labelTextColor: '#27272a',
            loopTextColor: '#3f3f46',
            activationBkgColor: '#e0e7ff',
            activationBorderColor: '#818cf8',
            sequenceNumberColor: '#ffffff',
        },
        dark: {
            darkMode: true,
            fontFamily: DIAGRAM_FONT,
            background: '#111115',
            primaryColor: '#1e1b4b',
            primaryBorderColor: '#6366f1',
            primaryTextColor: '#f4f4f5',
            secondaryColor: '#18181b',
            secondaryBorderColor: '#3f3f46',
            secondaryTextColor: '#e4e4e7',
            tertiaryColor: '#16161b',
            tertiaryBorderColor: '#27272e',
            tertiaryTextColor: '#e4e4e7',
            mainBkg: '#1e1b4b',
            nodeBorder: '#6366f1',
            clusterBkg: '#16161b',
            clusterBorder: '#27272e',
            lineColor: '#71717a',
            textColor: '#d4d4d8',
            titleColor: '#fafafa',
            edgeLabelBackground: '#111115',
            noteBkgColor: '#292218',
            noteBorderColor: '#a16207',
            noteTextColor: '#e4e4e7',
            actorBkg: '#1e1b4b',
            actorBorder: '#6366f1',
            actorTextColor: '#f4f4f5',
            actorLineColor: '#3f3f46',
            signalColor: '#a1a1aa',
            signalTextColor: '#e4e4e7',
            labelBoxBkgColor: '#18181b',
            labelBoxBorderColor: '#3f3f46',
            labelTextColor: '#e4e4e7',
            loopTextColor: '#d4d4d8',
            activationBkgColor: '#312e81',
            activationBorderColor: '#6366f1',
            sequenceNumberColor: '#09090b',
        },
    };

    const draw = async () => {
        const thisDraw = ++latestDraw;
        /*
         * mermaid sizes each box to its label as the label measures when
         * it draws: measured in a fallback font while Inter is still on
         * its way, a label would not fit its box once Inter arrived.
         */
        if (document.fonts && document.fonts.ready) {
            await document.fonts.ready;
            if (thisDraw !== latestDraw) {
                return;
            }
        }
        const isDark = document.documentElement.classList.contains('dark');
        mermaid.initialize({
            startOnLoad: false,
            // The page says a diagram could not be drawn; mermaid draws no graphic for it.
            suppressErrorRendering: true,
            theme: 'base',
            themeVariables: Object.assign({}, isDark ? DIAGRAM_COLOURS.dark : DIAGRAM_COLOURS.light),
            /*
             * Sequence diagrams laid out to fit the article's 590px column.
             * mermaid's own spacing - a 50px margin on each side, 50px
             * between participants and boxes at least 150px wide - made
             * three participants 650px wide before a word of their
             * messages, so every such diagram scrolled sideways. With
             * these, four participants and their messages, broken into
             * short lines, fit; the margins match a flowchart's, and a
             * box still grows to fit its name.
             */
            sequence: {
                diagramMarginX: 8,
                actorMargin: 20,
                width: 100,
            },
        });
        for (let index = 0; index < diagrams.length; index++) {
            // One that did not parse will not on a redraw either; it stays as it is.
            if (diagrams[index].getAttribute('data-diagram') === 'source') {
                continue;
            }
            try {
                /*
                 * render() rather than run(): run() walks the DOM itself and
                 * quietly left an empty <svg> behind on definitions that
                 * parse perfectly well. Rendering to a string and placing it
                 * ourselves is the same work with a visible failure mode —
                 * and one bad diagram cannot take the others with it.
                 */
                const result = await renderInOwnContainer(
                    'docs-diagram-' + thisDraw + '-' + index,
                    definitions[index],
                );
                if (thisDraw !== latestDraw) {
                    return;
                }
                diagrams[index].innerHTML = result.svg;
                diagrams[index].setAttribute('data-diagram', 'drawn');

                /*
                 * The size mermaid laid the diagram out at, centred in its
                 * box. One wider than the column is drawn smaller to fit
                 * it, but never below MIN_DIAGRAM_SCALE of that size;
                 * wider still, it keeps that size and the box scrolls.
                 * Filling the column instead blew a narrow top-to-bottom
                 * diagram up to twice its size, and mermaid's own
                 * width="100%" shrinks a wide one until its labels cannot
                 * be read.
                 */
                const svg = diagrams[index].querySelector('svg');
                const naturalWidth = svg
                    ? Number((svg.getAttribute('viewBox') || '').split(/\s+/)[2])
                    : 0;
                if (svg && naturalWidth > 0) {
                    svg.style.width = Math.ceil(naturalWidth) + 'px';
                    svg.style.maxWidth = '100%';
                    svg.style.minWidth = Math.ceil(naturalWidth * MIN_DIAGRAM_SCALE) + 'px';
                }
            } catch (error) {
                if (thisDraw !== latestDraw) {
                    return;
                }
                // One already drawn keeps its last drawing; one never drawn shows its source.
                if (diagrams[index].getAttribute('data-diagram') !== 'drawn') {
                    showSource(index);
                }
                console.error('Mermaid could not render a diagram on this page', error);
            }
        }
    };

    if (mermaid) {
        /*
         * `startOnLoad` is no use here: the dynamic import above resolves
         * after DOMContentLoaded has already fired, so rendering is
         * triggered by hand.
         */
        await draw();
        window.addEventListener('docs:themechange', () => {
            draw();
        });
    }
}
