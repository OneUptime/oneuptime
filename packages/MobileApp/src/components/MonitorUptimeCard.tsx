import React, { useMemo, useState } from "react";
import { Pressable, View, type ViewStyle } from "react-native";
import { useTheme, type Theme } from "../theme";
import { elevation, radius, spacing } from "../theme/tokens";
import { usePane } from "../layout/WindowLayoutProvider";
import { withAlpha } from "../utils/color";
import AppText from "./AppText";
import type {
  MonitorUptimeSummaryData,
  MonitorUptimeSummaryStatusData,
  MonitorUptimeWindowTotalData,
  UptimeDayBucketData,
  UptimeStatusDurationData,
} from "../api/monitors";

const TRAILING_ZEROS: RegExp = /0+$/;
const TRAILING_POINT: RegExp = /\.$/;

function toSafeSeconds(value: unknown): number {
  const num: number = typeof value === "number" ? value : Number(value);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

/**
 * Matches Common's `MonitorUptimeSummaryUtil.formatUptimePercent`:
 * "100%" is reserved for exactly zero downtime; anything else is floored to
 * three decimals and capped at 99.999% so real downtime never rounds to 100%.
 */
export function formatUptimePercentage(
  uptimePercent: number,
  downtimeSeconds: number,
): string {
  if (!(downtimeSeconds > 0)) {
    return "100%";
  }
  const clean: number =
    Math.round((Number.isFinite(uptimePercent) ? uptimePercent : 0) * 1e9) /
    1e9;
  let floored: number = Math.floor(clean * 1000) / 1000;
  if (floored >= 100) {
    floored = 99.999;
  }
  floored = Math.max(0, floored);
  const text: string = floored
    .toFixed(3)
    .replace(TRAILING_ZEROS, "")
    .replace(TRAILING_POINT, "");
  return `${text}%`;
}

function formatCompactDowntime(seconds: number): string {
  const rounded: number = Math.round(seconds);
  if (rounded < 60) {
    return `${Math.max(1, rounded)}s`;
  }
  const minutes: number = Math.floor(rounded / 60);
  if (minutes < 60) {
    return `${minutes}m`;
  }
  const hours: number = Math.floor(minutes / 60);
  const remMinutes: number = minutes % 60;
  if (hours < 24) {
    return remMinutes > 0 ? `${hours}h ${remMinutes}m` : `${hours}h`;
  }
  const days: number = Math.floor(hours / 24);
  const remHours: number = hours % 24;
  return remHours > 0 ? `${days}d ${remHours}h` : `${days}d`;
}

function formatBucketDate(iso: string, timezone: string): string {
  const date: Date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return iso;
  }
  try {
    return new Intl.DateTimeFormat(undefined, {
      month: "short",
      day: "numeric",
      timeZone: timezone || undefined,
    }).format(date);
  } catch {
    return new Intl.DateTimeFormat(undefined, {
      month: "short",
      day: "numeric",
    }).format(date);
  }
}

export interface ComputedUptimeMetrics {
  hasData: boolean;
  uptimePercent: number | null;
  valueText: string;
  downtimeSeconds: number;
  coveredSeconds: number;
}

export function computeDurationsUptime(
  coveredSecondsRaw: number,
  statusDurations: UptimeStatusDurationData[],
  downtimeStatusIds: ReadonlySet<string>,
): ComputedUptimeMetrics {
  const coveredSeconds: number = toSafeSeconds(coveredSecondsRaw);
  if (coveredSeconds < 1) {
    return {
      hasData: false,
      uptimePercent: null,
      valueText: "No data",
      downtimeSeconds: 0,
      coveredSeconds: 0,
    };
  }

  let downtimeSeconds: number = 0;
  for (const duration of statusDurations) {
    if (downtimeStatusIds.has(duration.monitorStatusId)) {
      downtimeSeconds += toSafeSeconds(duration.seconds);
    }
  }
  downtimeSeconds = Math.min(downtimeSeconds, coveredSeconds);
  const uptimePercent: number =
    ((coveredSeconds - downtimeSeconds) * 100) / coveredSeconds;

  return {
    hasData: true,
    uptimePercent,
    valueText: formatUptimePercentage(uptimePercent, downtimeSeconds),
    downtimeSeconds,
    coveredSeconds,
  };
}

type DayBarState = "operational" | "degraded" | "offline" | "off" | "nodata";

interface ClassifiedDayBucket {
  bucket: UptimeDayBucketData;
  state: DayBarState;
  uptimeText: string;
  detailSummary: string;
  dateLabel: string;
}

function classifyDayBucket(
  bucket: UptimeDayBucketData,
  summary: MonitorUptimeSummaryData,
  downtimeStatusIds: ReadonlySet<string>,
  offlineStatusIds: ReadonlySet<string>,
  completeFromMs: number | null,
): ClassifiedDayBucket {
  const dateLabel: string = formatBucketDate(
    bucket.bucketStart,
    summary.timezone,
  );
  const bucketEndMs: number = new Date(bucket.bucketEnd).getTime();
  const isBeforeComplete: boolean =
    !summary.isComplete &&
    completeFromMs !== null &&
    Number.isFinite(bucketEndMs) &&
    bucketEndMs <= completeFromMs;

  if (isBeforeComplete) {
    return {
      bucket,
      state: "nodata",
      uptimeText: "No data",
      detailSummary: "Incomplete history",
      dateLabel,
    };
  }

  const covered: number = toSafeSeconds(bucket.coveredSeconds);
  const offSeconds: number = toSafeSeconds(bucket.monitoringOffSeconds);
  const pausedSeconds: number = toSafeSeconds(bucket.pausedSeconds);

  if (covered < 1) {
    if (offSeconds > 0) {
      const label: string =
        pausedSeconds > 0 ? "Monitoring paused" : "Monitoring off";
      return {
        bucket,
        state: "off",
        uptimeText: label,
        detailSummary: `${label} (${formatCompactDowntime(offSeconds)})`,
        dateLabel,
      };
    }
    return {
      bucket,
      state: "nodata",
      uptimeText: "No data",
      detailSummary: "Nothing recorded",
      dateLabel,
    };
  }

  const metrics: ComputedUptimeMetrics = computeDurationsUptime(
    covered,
    bucket.statusDurations ?? [],
    downtimeStatusIds,
  );

  if (metrics.downtimeSeconds <= 0) {
    return {
      bucket,
      state: "operational",
      uptimeText: "100%",
      detailSummary:
        offSeconds > 0
          ? `100% · Monitoring off ${formatCompactDowntime(offSeconds)}`
          : "100% · No downtime",
      dateLabel,
    };
  }

  let hasOffline: boolean = false;
  for (const duration of bucket.statusDurations ?? []) {
    if (
      offlineStatusIds.has(duration.monitorStatusId) &&
      toSafeSeconds(duration.seconds) > 0
    ) {
      hasOffline = true;
      break;
    }
  }

  return {
    bucket,
    state: hasOffline ? "offline" : "degraded",
    uptimeText: metrics.valueText,
    detailSummary: `${metrics.valueText} · Down ${formatCompactDowntime(metrics.downtimeSeconds)}`,
    dateLabel,
  };
}

function getUptimeTextColor(
  metrics: ComputedUptimeMetrics,
  theme: Theme,
): string {
  if (!metrics.hasData || metrics.uptimePercent === null) {
    return theme.colors.textTertiary;
  }
  if (metrics.downtimeSeconds === 0 || metrics.uptimePercent >= 99.9) {
    return theme.colors.statusSuccess;
  }
  if (metrics.uptimePercent >= 99) {
    return theme.colors.statusWarning;
  }
  return theme.colors.statusError;
}

function getBarColor(state: DayBarState, theme: Theme): string {
  switch (state) {
    case "operational":
      return theme.colors.statusSuccess;
    case "degraded":
      return theme.colors.statusWarning;
    case "offline":
      return theme.colors.statusError;
    case "off":
      return theme.colors.textTertiary;
    case "nodata":
    default:
      return theme.colors.borderDefault;
  }
}

const WINDOW_LABELS: Readonly<Record<string, string>> = {
  "24h": "Last 24h",
  "7d": "Last 7d",
  "30d": "Last 30d",
};

interface MonitorUptimeCardProps {
  summary: MonitorUptimeSummaryData;
}

/**
 * Rolling 24h / 7d / 30d uptime percentages paired with an interactive daily
 * uptime bar strip backed by the server's 90-day uptime-summary aggregate.
 */
export default function MonitorUptimeCard({
  summary,
}: MonitorUptimeCardProps): React.JSX.Element | null {
  const { theme } = useTheme();
  const pane: ReturnType<typeof usePane> = usePane();
  const [selectedDayIndex, setSelectedDayIndex] = useState<number | null>(null);

  const { downtimeStatusIds, offlineStatusIds } = useMemo(() => {
    const downtime: Set<string> = new Set();
    const offline: Set<string> = new Set();
    for (const status of summary.statuses ?? []) {
      const s: MonitorUptimeSummaryStatusData = status;
      if (!s.isOperationalState) {
        downtime.add(s.id);
      }
      if (s.isOfflineState) {
        offline.add(s.id);
      }
    }
    return { downtimeStatusIds: downtime, offlineStatusIds: offline };
  }, [summary.statuses]);

  const rollingWindows: Array<{
    key: string;
    label: string;
    metrics: ComputedUptimeMetrics;
  }> = useMemo(() => {
    const orderedKeys: Array<"24h" | "7d" | "30d"> = ["24h", "7d", "30d"];
    return orderedKeys.map((key: "24h" | "7d" | "30d") => {
      const win: MonitorUptimeWindowTotalData | undefined = (
        summary.windows ?? []
      ).find((w: MonitorUptimeWindowTotalData) => {
        return w.key === key;
      });
      const metrics: ComputedUptimeMetrics = win
        ? computeDurationsUptime(
            win.coveredSeconds,
            win.statusDurations ?? [],
            downtimeStatusIds,
          )
        : {
            hasData: false,
            uptimePercent: null,
            valueText: "No data",
            downtimeSeconds: 0,
            coveredSeconds: 0,
          };
      return {
        key,
        label: WINDOW_LABELS[key] ?? key,
        metrics,
      };
    });
  }, [summary.windows, downtimeStatusIds]);

  const completeFromMs: number | null = useMemo(() => {
    if (!summary.completeFrom) {
      return null;
    }
    const parsed: number = new Date(summary.completeFrom).getTime();
    return Number.isNaN(parsed) ? null : parsed;
  }, [summary.completeFrom]);

  const allClassifiedDays: ClassifiedDayBucket[] = useMemo(() => {
    return (summary.buckets ?? []).map((bucket: UptimeDayBucketData) => {
      return classifyDayBucket(
        bucket,
        summary,
        downtimeStatusIds,
        offlineStatusIds,
        completeFromMs,
      );
    });
  }, [summary, downtimeStatusIds, offlineStatusIds, completeFromMs]);

  const ninetyDayMetrics: ComputedUptimeMetrics = useMemo(() => {
    let covered: number = 0;
    const byStatus: Map<string, number> = new Map();
    for (const bucket of summary.buckets ?? []) {
      covered += toSafeSeconds(bucket.coveredSeconds);
      for (const d of bucket.statusDurations ?? []) {
        byStatus.set(
          d.monitorStatusId,
          (byStatus.get(d.monitorStatusId) ?? 0) + toSafeSeconds(d.seconds),
        );
      }
    }
    const merged: UptimeStatusDurationData[] = Array.from(
      byStatus.entries(),
    ).map(([monitorStatusId, seconds]: [string, number]) => {
      return { monitorStatusId, seconds };
    });
    return computeDurationsUptime(covered, merged, downtimeStatusIds);
  }, [summary.buckets, downtimeStatusIds]);

  const visibleBarCount: number =
    pane.width >= 600 ? 90 : pane.width >= 380 ? 60 : 45;
  const visibleDays: ClassifiedDayBucket[] = useMemo(() => {
    if (allClassifiedDays.length <= visibleBarCount) {
      return allClassifiedDays;
    }
    return allClassifiedDays.slice(allClassifiedDays.length - visibleBarCount);
  }, [allClassifiedDays, visibleBarCount]);

  if (allClassifiedDays.length === 0 && (summary.windows ?? []).length === 0) {
    return null;
  }

  const selectedDay: ClassifiedDayBucket | null =
    selectedDayIndex !== null &&
    selectedDayIndex >= 0 &&
    selectedDayIndex < visibleDays.length
      ? visibleDays[selectedDayIndex] ?? null
      : null;

  return (
    <View
      testID="monitor-uptime-card"
      style={{
        borderRadius: radius.lg,
        backgroundColor: theme.colors.backgroundElevated,
        borderWidth: 1,
        borderColor: theme.colors.borderSubtle,
        padding: spacing.lg,
        gap: spacing.lg,
        ...elevation("card", theme.dark),
      }}
    >
      <View
        testID="monitor-uptime-windows"
        style={{
          flexDirection: "row",
          gap: spacing.sm,
        }}
      >
        {rollingWindows.map(
          (win: {
            key: string;
            label: string;
            metrics: ComputedUptimeMetrics;
          }) => {
            const caption: string = !win.metrics.hasData
              ? "No checks"
              : win.metrics.downtimeSeconds > 0
                ? `Down ${formatCompactDowntime(win.metrics.downtimeSeconds)}`
                : "No downtime";

            const windowToneColor: string = getUptimeTextColor(
              win.metrics,
              theme,
            );
            const hasHealthTint: boolean =
              win.metrics.hasData &&
              windowToneColor !== theme.colors.textTertiary;

            return (
              <View
                key={win.key}
                testID={`monitor-uptime-window-${win.key}`}
                accessible
                accessibilityLabel={`${win.label} uptime: ${win.metrics.valueText}, ${caption}`}
                style={{
                  flex: 1,
                  padding: spacing.sm + 2,
                  borderRadius: radius.md,
                  backgroundColor: hasHealthTint
                    ? withAlpha(windowToneColor, theme.dark ? 0.12 : 0.06)
                    : theme.colors.backgroundPrimary,
                  borderWidth: 1,
                  borderColor: hasHealthTint
                    ? withAlpha(windowToneColor, theme.dark ? 0.28 : 0.18)
                    : theme.colors.borderSubtle,
                  gap: 2,
                }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: spacing.xs,
                  }}
                >
                  <AppText variant="caption" tone="secondary" weight="600">
                    {win.label}
                  </AppText>
                  <View
                    style={{
                      width: 6,
                      height: 6,
                      borderRadius: 3,
                      backgroundColor: windowToneColor,
                    }}
                  />
                </View>
                <AppText
                  variant="headline"
                  weight="800"
                  color={windowToneColor}
                  style={{
                    fontVariant: ["tabular-nums"],
                    letterSpacing: -0.3,
                  }}
                >
                  {win.metrics.valueText}
                </AppText>
                <AppText variant="caption" tone="tertiary" numberOfLines={1}>
                  {caption}
                </AppText>
              </View>
            );
          },
        )}
      </View>

      {visibleDays.length > 0 ? (
        <View style={{ gap: spacing.xs + 2 }}>
          <View
            testID="monitor-uptime-bars"
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 2,
              height: 30,
            }}
          >
            {visibleDays.map((day: ClassifiedDayBucket, index: number) => {
              const isSelected: boolean = selectedDayIndex === index;
              const barColor: string = getBarColor(day.state, theme);

              return (
                <Pressable
                  key={day.bucket.bucketStart}
                  testID={`monitor-uptime-bar-${index}`}
                  accessibilityRole="button"
                  accessibilityLabel={`${day.dateLabel}: ${day.detailSummary}`}
                  accessibilityState={{ selected: isSelected }}
                  hitSlop={{ top: 8, bottom: 8, left: 1, right: 1 }}
                  onPress={() => {
                    setSelectedDayIndex((prev: number | null) => {
                      return prev === index ? null : index;
                    });
                  }}
                  style={({ pressed }: { pressed: boolean }): ViewStyle => {
                    return {
                      flex: 1,
                      height: isSelected ? 30 : 26,
                      borderRadius: 3,
                      backgroundColor: barColor,
                      opacity:
                        pressed || (selectedDayIndex !== null && !isSelected)
                          ? 0.55
                          : 1,
                      borderWidth: isSelected ? 1 : 0,
                      borderColor: theme.colors.textPrimary,
                    };
                  }}
                />
              );
            })}
          </View>

          {selectedDay ? (
            <View
              testID="monitor-uptime-day-detail"
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                gap: spacing.sm,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.xs + 2,
                borderRadius: radius.md,
                backgroundColor: withAlpha(
                  getBarColor(selectedDay.state, theme),
                  theme.dark ? 0.2 : 0.1,
                ),
                borderWidth: 1,
                borderColor: withAlpha(
                  getBarColor(selectedDay.state, theme),
                  theme.dark ? 0.34 : 0.22,
                ),
              }}
            >
              <AppText variant="footnote" weight="700">
                {selectedDay.dateLabel}
              </AppText>
              <AppText
                variant="footnote"
                tone="secondary"
                style={{ fontVariant: ["tabular-nums"] }}
              >
                {selectedDay.detailSummary}
              </AppText>
            </View>
          ) : null}

          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
            }}
          >
            <AppText variant="caption" tone="tertiary">
              {visibleDays.length === 1
                ? "Today"
                : `${visibleDays.length} days ago`}
            </AppText>
            <AppText
              testID="monitor-uptime-90d-summary"
              variant="caption"
              weight="600"
              tone="secondary"
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {`${allClassifiedDays.length}d: ${ninetyDayMetrics.valueText}`}
            </AppText>
            <AppText variant="caption" tone="tertiary">
              Today
            </AppText>
          </View>
        </View>
      ) : null}
    </View>
  );
}
