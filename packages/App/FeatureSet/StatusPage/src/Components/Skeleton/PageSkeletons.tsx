import LoadingRegion from "./LoadingRegion";
import Skeleton from "./Skeleton";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Content-shaped placeholders for each status page view.
 *
 * These stand in for the real content while it loads. They exist for two
 * reasons beyond looking nicer than a spinner:
 *
 *   1. They reserve roughly the height the real content will occupy, so the
 *      page does not collapse to nothing and then jerk back open when the data
 *      lands — and so the footer is never dragged up into the middle of the
 *      viewport.
 *   2. They tell the reader what is coming (a status banner, a list of
 *      resources, a list of events) instead of a bare bar that says nothing.
 */

const UPTIME_BAR_COUNT: number = 60;
const RESOURCE_ROW_COUNT: number = 4;
const EVENT_CARD_COUNT: number = 3;

const ResourceRow: FunctionComponent = (): ReactElement => {
  return (
    <div className="flex flex-col gap-3 py-4">
      <div className="flex items-center justify-between gap-4">
        <Skeleton className="h-4 w-40 sm:w-56" />
        <Skeleton className="h-4 w-16" />
      </div>
      {/*
       * The uptime bar strip is the tallest, most recognisable part of a
       * resource row, so mirroring it keeps the pre/post-load heights close.
       */}
      <div className="flex items-end gap-[2px] overflow-hidden">
        {Array.from({ length: UPTIME_BAR_COUNT }).map(
          (_value: unknown, index: number) => {
            return (
              <Skeleton
                key={index}
                className="h-8 flex-1 min-w-[3px] rounded-sm"
              />
            );
          },
        )}
      </div>
    </div>
  );
};

const ResourceGroupCard: FunctionComponent = (): ReactElement => {
  return (
    <div className="rounded-xl border border-gray-200 bg-white px-5 py-2 shadow-sm">
      {Array.from({ length: RESOURCE_ROW_COUNT }).map(
        (_value: unknown, index: number) => {
          return (
            <div
              key={index}
              className={index > 0 ? "border-t border-gray-100" : ""}
            >
              <ResourceRow />
            </div>
          );
        },
      )}
    </div>
  );
};

export const OverviewSkeleton: FunctionComponent = (): ReactElement => {
  return (
    <LoadingRegion className="space-y-5">
      {/* Overall status banner */}
      <Skeleton className="h-[104px] w-full rounded-2xl" />
      <ResourceGroupCard />
    </LoadingRegion>
  );
};

export const EventListSkeleton: FunctionComponent = (): ReactElement => {
  return (
    <LoadingRegion className="space-y-5">
      {Array.from({ length: EVENT_CARD_COUNT }).map(
        (_value: unknown, index: number) => {
          return (
            <div
              key={index}
              className="space-y-4 rounded-xl border border-gray-200 bg-white p-5 shadow-sm"
            >
              <div className="flex items-center gap-3">
                <Skeleton className="h-5 w-24 rounded-full" />
                <Skeleton className="h-4 w-32" />
              </div>
              <Skeleton className="h-5 w-2/3" />
              <div className="space-y-2">
                <Skeleton className="h-3 w-full" />
                <Skeleton className="h-3 w-11/12" />
                <Skeleton className="h-3 w-4/6" />
              </div>
            </div>
          );
        },
      )}
    </LoadingRegion>
  );
};

export const EventDetailSkeleton: FunctionComponent = (): ReactElement => {
  return (
    <LoadingRegion className="space-y-5">
      <div className="space-y-4 rounded-xl border border-gray-200 bg-white p-5 shadow-sm">
        <div className="flex items-center gap-3">
          <Skeleton className="h-5 w-24 rounded-full" />
          <Skeleton className="h-4 w-32" />
        </div>
        <Skeleton className="h-6 w-3/5" />
        <div className="space-y-2">
          <Skeleton className="h-3 w-full" />
          <Skeleton className="h-3 w-10/12" />
          <Skeleton className="h-3 w-9/12" />
        </div>
      </div>
      <div className="space-y-4 rounded-xl border border-gray-200 bg-white p-5 shadow-sm">
        <Skeleton className="h-4 w-40" />
        <div className="space-y-3">
          <Skeleton className="h-3 w-full" />
          <Skeleton className="h-3 w-8/12" />
        </div>
      </div>
    </LoadingRegion>
  );
};

/*
 * Shown while the status page's own branding is still being fetched, when we do
 * not yet know the logo, the navigation items or the footer links. It stands in
 * for the entire shell so the first paint has the same overall geometry as the
 * loaded page.
 */
export const ShellSkeleton: FunctionComponent = (): ReactElement => {
  return (
    <LoadingRegion className="status-page-shell flex min-h-screen flex-col">
      <div className="status-page-masthead w-full border-b border-gray-200 bg-white">
        <div className="mx-auto w-full max-w-5xl px-4 sm:px-6">
          <div className="flex items-center justify-between gap-4 pb-2.5 pt-4 sm:pb-3 sm:pt-5">
            <div className="flex min-h-[2.5rem] items-center gap-3">
              <Skeleton className="h-8 w-8 rounded-[9px] sm:h-9 sm:w-9 sm:rounded-[10px]" />
              <Skeleton className="h-7 w-36 sm:h-8 sm:w-44" />
            </div>
            <div className="flex min-h-[2.75rem] items-center gap-2 sm:gap-3">
              <div className="max-md:hidden md:flex md:items-center md:gap-4">
                <Skeleton className="h-4 w-14" />
                <Skeleton className="h-4 w-16" />
              </div>
              <Skeleton className="h-8 w-24 rounded-full" />
            </div>
          </div>
          <div className="-mb-px mt-0.5 flex items-center gap-5 py-2.5">
            <Skeleton className="h-4 w-20" />
            <Skeleton className="h-4 w-20" />
            <Skeleton className="h-4 w-24" />
            <Skeleton className="h-4 w-20" />
          </div>
        </div>
      </div>
      <div className="mx-auto flex w-full max-w-5xl grow flex-col px-4 sm:px-6">
        <div className="mt-4 grow space-y-5 sm:mt-6">
          <Skeleton className="h-[104px] w-full rounded-2xl" />
          <ResourceGroupCard />
        </div>
      </div>
      <div className="status-page-footer-band mt-auto w-full border-t border-gray-200 bg-white">
        <div className="mx-auto w-full max-w-5xl px-4 py-7 sm:px-6 sm:py-8">
          <div className="flex flex-col items-center gap-4 md:flex-row md:justify-between">
            <div className="flex items-center gap-5">
              <Skeleton className="h-4 w-14" />
              <Skeleton className="h-4 w-14" />
              <Skeleton className="h-4 w-16" />
            </div>
            <Skeleton className="h-7 w-36 rounded-md" />
          </div>
          <div className="status-page-footer-divider mt-5 flex flex-col items-center gap-3 border-t border-gray-200/80 pt-5 md:flex-row md:justify-between">
            <Skeleton className="h-3.5 w-40" />
            <Skeleton className="h-6 w-36 rounded-full" />
          </div>
        </div>
      </div>
    </LoadingRegion>
  );
};

/*
 * Suspense fallback for a lazily-loaded route. At this point we do not know
 * which page is coming, so this stays deliberately generic — it only has to
 * hold the page's shape and padding steady while the chunk downloads.
 */
export const RouteFallbackSkeleton: FunctionComponent = (): ReactElement => {
  return (
    <div className="mt-3 w-full sm:mt-5">
      <LoadingRegion className="space-y-5">
        <Skeleton className="h-20 w-full rounded-xl" />
        <ResourceGroupCard />
      </LoadingRegion>
    </div>
  );
};

/*
 * Stands in for a settings card and its fields — the subscribe and manage
 * subscription pages.
 */
export const FormSkeleton: FunctionComponent = (): ReactElement => {
  return (
    <LoadingRegion className="rounded-xl border border-gray-200 bg-white p-6 shadow-sm">
      <div className="space-y-2">
        <Skeleton className="h-5 w-48" />
        <Skeleton className="h-3 w-72 max-w-full" />
      </div>
      <div className="mt-6 space-y-5">
        {Array.from({ length: 3 }).map((_value: unknown, index: number) => {
          return (
            <div key={index} className="space-y-2">
              <Skeleton className="h-3 w-28" />
              <Skeleton className="h-9 w-full rounded-md" />
            </div>
          );
        })}
      </div>
      <div className="mt-6 flex justify-end">
        <Skeleton className="h-9 w-28 rounded-md" />
      </div>
    </LoadingRegion>
  );
};
