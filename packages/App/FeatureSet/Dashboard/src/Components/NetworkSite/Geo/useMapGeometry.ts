import { useEffect, useMemo, useState } from "react";
import {
  MapViewport,
  shouldUseDetailGeometry,
  shouldUseSubdivisionGeometry,
} from "./GeoViewport";
import {
  GeometryFeature,
  GeometryTier,
  getCachedGeometryFeatures,
  loadGeometryFeatures,
} from "./WorldGeometry";

// What a map draws under its markers, for the frame it shows.
export interface MapGeometry {
  // Null while they are on their way; empty when they could not be loaded.
  outlines: ReadonlyArray<GeometryFeature> | null;
  subdivisions: ReadonlyArray<GeometryFeature>;
  lakes: ReadonlyArray<GeometryFeature>;
}

const NO_FEATURES: ReadonlyArray<GeometryFeature> = [];

/*
 * One tier's outlines, fetched the first time the map wants them and then
 * kept: zooming out and in again must not download them twice.
 */
const useGeometryTier: (
  tier: GeometryTier,
  isWanted: boolean,
) => ReadonlyArray<GeometryFeature> | null = (
  tier: GeometryTier,
  isWanted: boolean,
): ReadonlyArray<GeometryFeature> | null => {
  const [features, setFeatures] =
    useState<ReadonlyArray<GeometryFeature> | null>(
      getCachedGeometryFeatures(tier),
    );

  useEffect(() => {
    if (!isWanted || features) {
      return undefined;
    }
    let isCurrent: boolean = true;

    loadGeometryFeatures(tier)
      .then((loaded: Array<GeometryFeature>) => {
        if (isCurrent) {
          setFeatures(loaded);
        }
      })
      .catch(() => {
        /*
         * The outlines are backdrop, not data: if they fail to load (offline,
         * a stale deploy), the map draws its markers without them.
         */
        if (isCurrent) {
          setFeatures(NO_FEATURES);
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [tier, isWanted, features]);

  return features;
};

/**
 * The outlines a frame of the map calls for: the small ones of the whole
 * world first, and the detailed ones in their place, with the state lines
 * inside them, once the frame is close enough to show the difference.
 *
 * Until the detailed outlines are there the small ones stay, so there is
 * nothing to wait for. State lines are drawn over the detailed outlines only:
 * both come from the same source and agree along every coast, and over the
 * small outlines they would cross the coast they end on.
 */
const useMapGeometry: (viewport: MapViewport) => MapGeometry = (
  viewport: MapViewport,
): MapGeometry => {
  const needsDetail: boolean = shouldUseDetailGeometry(viewport);
  const needsSubdivisions: boolean = shouldUseSubdivisionGeometry(viewport);

  const overview: ReadonlyArray<GeometryFeature> | null = useGeometryTier(
    "overview",
    true,
  );
  const overviewLakes: ReadonlyArray<GeometryFeature> | null = useGeometryTier(
    "overviewLakes",
    true,
  );
  const detail: ReadonlyArray<GeometryFeature> | null = useGeometryTier(
    "detail",
    needsDetail,
  );
  const detailLakes: ReadonlyArray<GeometryFeature> | null = useGeometryTier(
    "detailLakes",
    needsDetail,
  );
  const subdivisions: ReadonlyArray<GeometryFeature> | null = useGeometryTier(
    "subdivisions",
    needsSubdivisions,
  );

  const isDetailed: boolean = needsDetail && Boolean(detail?.length);

  // The same object until something changes, which the backdrop is memoized by.
  return useMemo((): MapGeometry => {
    return {
      outlines: isDetailed ? detail : overview,
      subdivisions: (needsSubdivisions && isDetailed && subdivisions) || [],
      lakes:
        (isDetailed && detailLakes?.length ? detailLakes : overviewLakes) || [],
    };
  }, [
    isDetailed,
    needsSubdivisions,
    overview,
    overviewLakes,
    detail,
    detailLakes,
    subdivisions,
  ]);
};

export default useMapGeometry;
