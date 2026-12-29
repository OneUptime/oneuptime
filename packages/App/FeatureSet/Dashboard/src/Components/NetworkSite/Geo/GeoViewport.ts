import {
  ROBINSON_VIEW_BOX_HEIGHT,
  ROBINSON_VIEW_BOX_WIDTH,
} from "./GeoProjection";

/*
 * Pure, react-free viewport math for the NetworkSite map: which rectangle of
 * the world the map is currently showing, and how fitting, zooming and
 * panning move it.
 *
 * Kept out of the map component so the math can be imported (and unit-tested)
 * in a plain Node/TypeScript environment — see GeoProjection.ts for why.
 * Everything here is deterministic: same input, same output, no randomness
 * and no clock access.
 *
 * WHY THIS EXISTS
 *
 * The map used to offer a "United States / World" toggle. That is a hardcoded
 * geography preference in a product sold everywhere: half the control is dead
 * weight for a customer in Berlin or Bengaluru, and extending it country by
 * country only moves the arbitrariness. Dropping it and always drawing the
 * whole world is worse, though — a network that lives in one country becomes
 * a smudge, which is exactly why the US view existed.
 *
 * So the map keeps ONE projection and frames itself to wherever the sites
 * actually are. A US-only network gets a US-filling view, a UK-only network
 * gets the UK, a global one gets the globe — and no country is named
 * anywhere in the code or the UI.
 */

/*
 * The rectangle of the Robinson viewBox currently on screen, in viewBox
 * units. Maps directly onto an SVG viewBox attribute.
 */
export interface MapViewport {
  x: number;
  y: number;
  width: number;
  height: number;
}

// The whole world: the full Robinson viewBox, and the zoom-1 reference.
export const WORLD_VIEWPORT: MapViewport = {
  x: 0,
  y: 0,
  width: ROBINSON_VIEW_BOX_WIDTH,
  height: ROBINSON_VIEW_BOX_HEIGHT,
};

/*
 * The box a map is drawn in, in CSS pixels.
 *
 * A frame has the shape of its box, so the map fills it and one length is the
 * same number of pixels either way. The page's map is as wide as the world on
 * a desktop and taller on a phone; a dashboard's widget is any shape its owner
 * drags it to.
 */
export interface MapBox {
  width: number;
  height: number;
}

const isDrawnBox: (box: MapBox | null | undefined) => box is MapBox = (
  box: MapBox | null | undefined,
): box is MapBox => {
  return Boolean(
    box &&
      Number.isFinite(box.width) &&
      Number.isFinite(box.height) &&
      box.width > 0 &&
      box.height > 0,
  );
};

/*
 * A box this close to the world's own shape is a map drawn at that shape and
 * measured in whole pixels.
 */
const SHAPE_ROUNDING: number = 0.01;

/**
 * The whole world in a box of this shape: the full Robinson viewBox, in the
 * middle of what is over beside it where the box is wider or taller.
 */
export const wholeWorldViewport: (
  box?: MapBox | null | undefined,
) => MapViewport = (box?: MapBox | null | undefined): MapViewport => {
  if (!isDrawnBox(box)) {
    return { ...WORLD_VIEWPORT };
  }

  const shape: number =
    (box.width * WORLD_VIEWPORT.height) / (box.height * WORLD_VIEWPORT.width);
  if (Math.abs(shape - 1) < SHAPE_ROUNDING) {
    return { ...WORLD_VIEWPORT };
  }

  const width: number = WORLD_VIEWPORT.width * Math.max(1, shape);
  const height: number = WORLD_VIEWPORT.height * Math.max(1, 1 / shape);
  return {
    x: (WORLD_VIEWPORT.width - width) / 2,
    y: (WORLD_VIEWPORT.height - height) / 2,
    width: width,
    height: height,
  };
};

const isDrawnViewport: (viewport: MapViewport) => boolean = (
  viewport: MapViewport,
): boolean => {
  return isDrawnBox(viewport);
};

/*
 * Zoom is expressed as magnification relative to the whole-world view, so
 * zoom 1 is the world and zoom 8 shows an eighth of its width.
 *
 * MAX_ZOOM is a trade against the geometry we ship. The detail tier is
 * simplified to 0.04 viewBox units of error (see
 * Scripts/Geo/GenerateMapGeometry.js) — about one screen pixel at zoom 20,
 * and a couple of pixels here. That softening is worth paying for, because
 * the alternative is worse: sites in one metro area are a fraction of a
 * pixel apart at zoom 20, so a reader who zooms in to tell two of them apart
 * hits the stop with the two still on top of each other and no way further
 * in. Country outlines are the BACKDROP; the markers are the subject, and
 * this is the range in which a busy corner of an estate actually comes
 * apart.
 *
 * Beyond that the collision layout is what guarantees markers stay legible
 * (Geo/MarkerLayout.ts) — zoom separates them for real, and the layout holds
 * the picture together until it does.
 */
export const MIN_ZOOM: number = 1;
export const MAX_ZOOM: number = 64;

/*
 * The deepest the map will FRAME ITSELF, as opposed to the deepest a reader
 * may zoom. An estate that sits in one town has a near-zero bounding box, and
 * opening on a single street with no town around it tells nobody anything —
 * the opening view has to carry enough context to be recognisable. Manual
 * zoom goes all the way to MAX_ZOOM from there.
 */
export const FIT_MAX_ZOOM: number = 20;

/*
 * Below this zoom the map draws the small overview outlines; at or above it
 * the larger detail tier is fetched and swapped in. Roughly continent scale —
 * the point where the overview's ~40 km generalization starts to read as
 * chunky rather than as a map.
 */
export const DETAIL_GEOMETRY_MIN_ZOOM: number = 3;

/*
 * Below this zoom the map draws country outlines only; at or above it the
 * state, province and territory lines are fetched and drawn inside them.
 *
 * Deeper than DETAIL_GEOMETRY_MIN_ZOOM, and it has to be. Two reasons, and
 * they point the same way:
 *
 *   - At continent scale the country is still the thing being read. India's
 *     36 subdivisions and Russia's 85 inside outlines that small are
 *     hatching, not borders, and they compete with the markers that are the
 *     actual subject of the map.
 *   - The subdivision lines are generated from the same 1:50m source as the
 *     detail outlines. Drawing them over the coarse overview outlines would
 *     put a precise border inside an approximate coastline, and the two
 *     would visibly disagree along every shore.
 *
 * At this zoom one country fills a good part of the frame, which is exactly
 * when "which state is that pin in?" becomes the question the map is being
 * asked.
 */
export const SUBDIVISION_GEOMETRY_MIN_ZOOM: number = 4;

/*
 * How much breathing room a fitted viewport leaves around the sites, as a
 * fraction of the fitted span. Without it, the outermost pins sit exactly on
 * the frame edge with half a marker clipped, or under the controls in the
 * corner of the page's map.
 */
const FIT_PADDING_FRACTION: number = 0.24;

/*
 * And at least this many pixels of a box on each side, which a marker with
 * its name under it needs: the fraction of a small widget is less than that.
 */
const FIT_MARGIN_PX: number = 30;

// The sites keep at least half of a box, however small it is.
const MAX_FIT_MARGIN_FRACTION: number = 0.25;

/**
 * How much longer than the span of the sites a frame is, along one side of a
 * box that long.
 */
const fitStretch: (boxLength: number | undefined) => number = (
  boxLength: number | undefined,
): number => {
  const byFraction: number = 1 + FIT_PADDING_FRACTION;
  if (!boxLength) {
    return byFraction;
  }
  const margin: number = Math.min(
    FIT_MARGIN_PX / boxLength,
    MAX_FIT_MARGIN_FRACTION,
  );
  return Math.max(byFraction, 1 / (1 - 2 * margin));
};

export interface ViewportPoint {
  x: number;
  y: number;
}

const isFinitePoint: (point: ViewportPoint) => boolean = (
  point: ViewportPoint,
): boolean => {
  return Number.isFinite(point.x) && Number.isFinite(point.y);
};

/**
 * Magnification of a viewport relative to the whole world in the same box: 1
 * is the world, 8 shows an eighth of its width. Degenerate viewports read as
 * 1.
 */
export const zoomOfViewport: (viewport: MapViewport) => number = (
  viewport: MapViewport,
): number => {
  if (!isDrawnViewport(viewport)) {
    return 1;
  }
  return wholeWorldViewport(viewport).width / viewport.width;
};

/*
 * Markers, their names and the lines of a map are sized in screen units, not
 * in the units of the world, so that zooming in tells two sites apart instead
 * of drawing both larger.
 *
 * A screen unit is this many pixels in every box: a name is 12px on the page,
 * on a phone and in the smallest widget. It used to be a 960th of the map's
 * width, which left a widget's names at 5px (#22004).
 */
export const SCREEN_UNIT_PX: number = 1.2;

/**
 * How many screen units one unit of the world takes: what the layout of the
 * markers and their names (MarkerLayout, SiteMapViewModel) calls the zoom.
 * A map that is not measured yet is as wide as one of 960 screen units.
 */
export const mapScale: (
  viewport: MapViewport,
  box?: MapBox | null | undefined,
) => number = (
  viewport: MapViewport,
  box?: MapBox | null | undefined,
): number => {
  if (!isDrawnBox(box) || !isDrawnViewport(viewport)) {
    return zoomOfViewport(viewport);
  }
  return (
    Math.min(box.width / viewport.width, box.height / viewport.height) /
    SCREEN_UNIT_PX
  );
};

// Inside the world, or in the middle of it where the frame is larger.
const clampPosition: (
  position: number,
  length: number,
  worldLength: number,
) => number = (
  position: number,
  length: number,
  worldLength: number,
): number => {
  if (length >= worldLength) {
    return (worldLength - length) / 2;
  }
  return Math.min(
    worldLength - length,
    Math.max(0, Number.isFinite(position) ? position : 0),
  );
};

/**
 * Force a viewport to be something the map can actually draw: a width within
 * the zoom limits and a position fully inside the world. It keeps its shape,
 * which is its box's. Anything without a size collapses to the whole world.
 *
 * Width is authoritative and height follows it, so a frame that is zoomed or
 * panned never changes its shape.
 */
export const clampViewport: (viewport: MapViewport) => MapViewport = (
  viewport: MapViewport,
): MapViewport => {
  if (!isDrawnViewport(viewport)) {
    return { ...WORLD_VIEWPORT };
  }

  const wholeWorld: MapViewport = wholeWorldViewport(viewport);
  const width: number = Math.min(
    wholeWorld.width / MIN_ZOOM,
    Math.max(wholeWorld.width / MAX_ZOOM, viewport.width),
  );
  const height: number = (width * wholeWorld.height) / wholeWorld.width;

  return {
    x: clampPosition(viewport.x, width, WORLD_VIEWPORT.width),
    y: clampPosition(viewport.y, height, WORLD_VIEWPORT.height),
    width: width,
    height: height,
  };
};

/**
 * The frame that shows every one of these points with a margin around them in
 * a box of this shape — the map's opening view, and what the "Fit to sites"
 * control returns to.
 *
 * No points (or no finite ones) means there is nothing to frame, so the whole
 * world is the honest answer. A cluster too tight to fill the frame is
 * widened to the zoom limit rather than magnified past what the outlines can
 * support: a single site — or several in one city — has a bounding box of no
 * size, which would otherwise fit to infinite zoom.
 */
export const fitViewportToPoints: (
  points: Array<ViewportPoint>,
  box?: MapBox | null | undefined,
) => MapViewport = (
  points: Array<ViewportPoint>,
  box?: MapBox | null | undefined,
): MapViewport => {
  const wholeWorld: MapViewport = wholeWorldViewport(box);
  const finite: Array<ViewportPoint> = points.filter(isFinitePoint);
  if (finite.length === 0) {
    return wholeWorld;
  }

  let minX: number = Infinity;
  let maxX: number = -Infinity;
  let minY: number = Infinity;
  let maxY: number = -Infinity;
  for (const point of finite) {
    minX = Math.min(minX, point.x);
    maxX = Math.max(maxX, point.x);
    minY = Math.min(minY, point.y);
    maxY = Math.max(maxY, point.y);
  }

  const centerX: number = (minX + maxX) / 2;
  const centerY: number = (minY + maxY) / 2;

  /*
   * Grow the tighter dimension until the frame has the shape of its box: any
   * other shape would be letterboxed, and the fit would be looser than it
   * looks in one axis.
   */
  const measured: MapBox | undefined = isDrawnBox(box) ? box : undefined;
  const width: number = Math.max(
    wholeWorld.width / FIT_MAX_ZOOM,
    (maxX - minX) * fitStretch(measured?.width),
    ((maxY - minY) * fitStretch(measured?.height) * wholeWorld.width) /
      wholeWorld.height,
  );
  const height: number = (width * wholeWorld.height) / wholeWorld.width;

  return clampViewport({
    x: centerX - width / 2,
    y: centerY - height / 2,
    width: width,
    height: height,
  });
};

/**
 * The same part of the world in a box of another shape: the frame keeps its
 * middle and grows on one side, so nothing on it leaves it when a phone is
 * turned or a window resized.
 */
export const reshapeViewport: (
  viewport: MapViewport,
  box: MapBox,
) => MapViewport = (viewport: MapViewport, box: MapBox): MapViewport => {
  const current: MapViewport = clampViewport(viewport);
  const wholeWorld: MapViewport = wholeWorldViewport(box);
  const width: number = Math.max(
    current.width,
    (current.height * wholeWorld.width) / wholeWorld.height,
  );
  const height: number = (width * wholeWorld.height) / wholeWorld.width;

  return clampViewport({
    x: current.x + (current.width - width) / 2,
    y: current.y + (current.height - height) / 2,
    width: width,
    height: height,
  });
};

/**
 * Zoom by `factor` (>1 zooms in) about a focal point in viewBox coordinates,
 * defaulting to the viewport's centre.
 *
 * The focus is held still: whatever is under the pointer stays under the
 * pointer. Once the result hits the world edge the clamp slides it back
 * inside, so a focus near the edge zooms as far as it can and then simply
 * stops moving rather than refusing to zoom.
 */
export const zoomViewport: (
  viewport: MapViewport,
  factor: number,
  focus?: ViewportPoint | undefined,
) => MapViewport = (
  viewport: MapViewport,
  factor: number,
  focus?: ViewportPoint | undefined,
): MapViewport => {
  const current: MapViewport = clampViewport(viewport);
  if (!Number.isFinite(factor) || factor <= 0) {
    return current;
  }

  const width: number = current.width / factor;
  const height: number = current.height / factor;

  const focusPoint: ViewportPoint =
    focus && isFinitePoint(focus)
      ? focus
      : {
          x: current.x + current.width / 2,
          y: current.y + current.height / 2,
        };

  /*
   * Where the focus sits inside the current frame, as a fraction — keeping
   * that fraction constant is what pins it under the pointer.
   */
  const fractionX: number = (focusPoint.x - current.x) / current.width;
  const fractionY: number = (focusPoint.y - current.y) / current.height;

  return clampViewport({
    x: focusPoint.x - fractionX * width,
    y: focusPoint.y - fractionY * height,
    width: width,
    height: height,
  });
};

/**
 * Slide the viewport by a delta in viewBox units, clamped to the world.
 * Zoom is untouched.
 */
export const panViewport: (
  viewport: MapViewport,
  deltaX: number,
  deltaY: number,
) => MapViewport = (
  viewport: MapViewport,
  deltaX: number,
  deltaY: number,
): MapViewport => {
  const current: MapViewport = clampViewport(viewport);
  return clampViewport({
    ...current,
    x: current.x + (Number.isFinite(deltaX) ? deltaX : 0),
    y: current.y + (Number.isFinite(deltaY) ? deltaY : 0),
  });
};

/** The viewport as an SVG `viewBox` attribute value. */
export const viewBoxOfViewport: (viewport: MapViewport) => string = (
  viewport: MapViewport,
): string => {
  const clamped: MapViewport = clampViewport(viewport);
  return `${clamped.x} ${clamped.y} ${clamped.width} ${clamped.height}`;
};

// Rounding: a frame's width is worked out anew with every move.
const SAME_ZOOM_TOLERANCE: number = 1e-6;

/**
 * Whether two viewports are the same frame, to within a hair of a viewBox
 * unit. Used to decide whether a control is already at its destination (so
 * "Fit to sites" can disable itself when the map is already fitted) without
 * floating-point noise from repeated zoom steps counting as a difference.
 */
export const viewportsMatch: (a: MapViewport, b: MapViewport) => boolean = (
  a: MapViewport,
  b: MapViewport,
): boolean => {
  const epsilon: number = 0.01;
  return (
    Math.abs(a.x - b.x) < epsilon &&
    Math.abs(a.y - b.y) < epsilon &&
    Math.abs(a.width - b.width) < epsilon &&
    Math.abs(a.height - b.height) < epsilon
  );
};

/**
 * Whether two frames show the world equally large, whichever part of it: a
 * drag keeps this, a zoom does not.
 */
export const isSameZoom: (a: MapViewport, b: MapViewport) => boolean = (
  a: MapViewport,
  b: MapViewport,
): boolean => {
  return Math.abs(a.width - b.width) <= SAME_ZOOM_TOLERANCE * b.width;
};

/**
 * Whether a projected point is inside the frame. Edges count as inside, so a
 * pin exactly on the boundary is reported where it is drawn.
 */
export const viewportContainsPoint: (
  viewport: MapViewport,
  point: ViewportPoint,
) => boolean = (viewport: MapViewport, point: ViewportPoint): boolean => {
  if (!isFinitePoint(point)) {
    return false;
  }
  const frame: MapViewport = clampViewport(viewport);
  return (
    point.x >= frame.x &&
    point.x <= frame.x + frame.width &&
    point.y >= frame.y &&
    point.y <= frame.y + frame.height
  );
};

/**
 * How many of these points the frame currently shows.
 *
 * The map says this out loud whenever it is zoomed in. Zooming past a site
 * silently drops it off the map, and a count that no longer matches the
 * network is how somebody concludes a site has disappeared.
 */
export const countPointsInViewport: (
  points: Array<ViewportPoint>,
  viewport: MapViewport,
) => number = (points: Array<ViewportPoint>, viewport: MapViewport): number => {
  const frame: MapViewport = clampViewport(viewport);
  return points.filter((point: ViewportPoint): boolean => {
    return viewportContainsPoint(frame, point);
  }).length;
};

/**
 * Whether the viewport is zoomed far enough in to be worth fetching the
 * detail outlines for.
 */
export const shouldUseDetailGeometry: (viewport: MapViewport) => boolean = (
  viewport: MapViewport,
): boolean => {
  return zoomOfViewport(clampViewport(viewport)) >= DETAIL_GEOMETRY_MIN_ZOOM;
};

/**
 * Whether the viewport is zoomed far enough in for state and province lines
 * to be worth fetching and drawing.
 *
 * Never true while shouldUseDetailGeometry is false — see
 * SUBDIVISION_GEOMETRY_MIN_ZOOM for why the finer lines may not go inside the
 * coarser outlines.
 */
export const shouldUseSubdivisionGeometry: (
  viewport: MapViewport,
) => boolean = (viewport: MapViewport): boolean => {
  return (
    zoomOfViewport(clampViewport(viewport)) >= SUBDIVISION_GEOMETRY_MIN_ZOOM
  );
};
