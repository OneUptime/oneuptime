import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import Icon, { ThickProp } from "Common/UI/Components/Icon/Icon";
import React, { CSSProperties, FunctionComponent, ReactElement } from "react";

export enum StatusHeroBannerKind {
  Operational = "operational",
  Degraded = "degraded",
  Maintenance = "maintenance",
  NotMonitored = "not-monitored",
}

export interface ComponentProps {
  id?: string | undefined;
  dataTestId?: string | undefined;
  title: string;
  subtitle?: string | undefined;
  uptimeLabel?: string | undefined;
  uptimeCaption?: string | undefined;
  badgeText?: string | undefined;
  /*
   * Optional in-page anchor (e.g. "#incidents-list" or
   * "#scheduled-events-list") turning the hero status badge into a keyboard-
   * accessible jump link that scrolls straight to the active event list.
   */
  badgeHref?: string | undefined;
  color?: Color | undefined;
  kind: StatusHeroBannerKind;
}

const DEFAULT_HERO_COLOR: string = "#10b981";
const HEX_COLOR_THREE: RegExp = /^#[0-9a-fA-F]{3}$/;
const HEX_COLOR_SIX: RegExp = /^#[0-9a-fA-F]{6}$/;

type HeroStyle = CSSProperties & {
  "--ou-hero-accent"?: string;
};

const toLinearChannel: (channel: number) => number = (
  channel: number,
): number => {
  const srgb: number = channel / 255;

  return srgb <= 0.03928 ? srgb / 12.92 : Math.pow((srgb + 0.055) / 1.055, 2.4);
};

/*
 * WCAG 2.1 relative luminance (0 = black, 1 = white) for a #rgb / #rrggbb hex.
 * Returns null if the color string cannot be parsed.
 */
export const getRelativeLuminance: (hex: string) => number | null = (
  hex: string,
): number | null => {
  const trimmed: string = hex.trim();
  let r: number;
  let g: number;
  let b: number;

  if (HEX_COLOR_THREE.test(trimmed)) {
    r = parseInt(trimmed[1]! + trimmed[1]!, 16);
    g = parseInt(trimmed[2]! + trimmed[2]!, 16);
    b = parseInt(trimmed[3]! + trimmed[3]!, 16);
  } else if (HEX_COLOR_SIX.test(trimmed)) {
    r = parseInt(trimmed.slice(1, 3), 16);
    g = parseInt(trimmed.slice(3, 5), 16);
    b = parseInt(trimmed.slice(5, 7), 16);
  } else {
    return null;
  }

  return (
    0.2126 * toLinearChannel(r) +
    0.7152 * toLinearChannel(g) +
    0.0722 * toLinearChannel(b)
  );
};

/*
 * Choose high-contrast icon ink on solid semantic surfaces so bright custom
 * colors like amber (#f59e0b) or yellow (#facc15) get dark ink instead of
 * washed-out white, while emerald/red/blue/gray keep crisp white ink.
 */
export const getStatusBadgeInk: (hex: string) => "light" | "dark" = (
  hex: string,
): "light" | "dark" => {
  const luminance: number | null = getRelativeLuminance(hex);

  if (luminance === null) {
    return "light";
  }

  return luminance > 0.4 ? "dark" : "light";
};

const getIconForKind: (kind: StatusHeroBannerKind) => IconProp = (
  kind: StatusHeroBannerKind,
): IconProp => {
  switch (kind) {
    case StatusHeroBannerKind.Operational:
      return IconProp.Check;
    case StatusHeroBannerKind.Maintenance:
      return IconProp.Clock;
    case StatusHeroBannerKind.NotMonitored:
      return IconProp.Minus;
    case StatusHeroBannerKind.Degraded:
    default:
      return IconProp.Alert;
  }
};

const StatusHeroBanner: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const accentColor: string = props.color
    ? props.color.toString()
    : DEFAULT_HERO_COLOR;
  const ink: "light" | "dark" = getStatusBadgeInk(accentColor);
  const inkClassName: string =
    ink === "dark" ? "status-hero-ink-dark" : "status-hero-ink-light";
  const heroStyle: HeroStyle = {
    "--ou-hero-accent": accentColor,
  };
  const shouldPulse: boolean =
    props.kind === StatusHeroBannerKind.Operational ||
    props.kind === StatusHeroBannerKind.Degraded;

  return (
    <div
      id={props.id}
      data-testid={props.dataTestId || "status-hero-banner"}
      data-status-kind={props.kind}
      data-badge-ink={ink}
      style={heroStyle}
      className="status-hero-banner relative overflow-hidden rounded-2xl border border-gray-200 bg-white shadow-sm"
    >
      {/* Precision semantic top accent rail */}
      <span
        aria-hidden="true"
        className="status-hero-accent-rail pointer-events-none absolute inset-x-0 top-0 h-[3px]"
      />
      {/* Subtle architectural dot-matrix sheen overlay */}
      <span
        aria-hidden="true"
        className="status-hero-mesh pointer-events-none absolute inset-0"
      />
      <div className="status-hero-inner relative flex flex-col gap-4 px-5 py-5 sm:flex-row sm:items-center sm:justify-between sm:gap-6 sm:px-7 sm:py-6">
        <div className="flex min-w-0 items-center gap-4 sm:gap-5">
          <div
            aria-hidden="true"
            className="status-hero-emblem relative flex h-12 w-12 flex-none items-center justify-center rounded-full sm:h-14 sm:w-14"
          >
            {shouldPulse ? (
              <span className="status-hero-pulse absolute inset-0 rounded-full" />
            ) : null}
            <span
              className={`status-hero-core relative flex h-9 w-9 items-center justify-center rounded-full sm:h-10 sm:w-10 ${inkClassName}`}
              style={{ backgroundColor: accentColor }}
            >
              <Icon
                icon={getIconForKind(props.kind)}
                className="h-4 w-4 sm:h-5 sm:w-5"
                thick={ThickProp.Thick}
              />
            </span>
          </div>

          <div className="min-w-0 flex-1">
            <h2 className="status-hero-title min-w-0 break-words text-xl font-semibold leading-snug tracking-[-0.025em] text-gray-900 sm:text-[26px] sm:leading-[1.2]">
              {props.title}
            </h2>
            {props.subtitle ? (
              <p
                data-testid="status-hero-subtitle"
                className="status-hero-subtitle mt-1 text-xs font-medium text-gray-600 sm:text-sm"
              >
                {props.subtitle}
              </p>
            ) : null}
          </div>
        </div>

        {props.uptimeLabel ? (
          <div className="status-hero-stat flex w-full flex-none items-center justify-between gap-3 rounded-xl border border-gray-200 bg-white px-4 py-2.5 sm:w-auto sm:flex-col sm:items-end sm:justify-center sm:gap-1 sm:px-5 sm:py-3">
            {props.uptimeCaption ? (
              <span className="status-hero-stat-label text-[11px] font-semibold uppercase tracking-[0.06em] text-gray-500">
                {props.uptimeCaption}
              </span>
            ) : null}
            <span className="inline-flex items-center gap-2">
              <span
                aria-hidden="true"
                className="status-hero-stat-dot h-2 w-2 flex-none rounded-full"
                style={{ backgroundColor: accentColor }}
              />
              <span
                data-testid="status-hero-uptime"
                className="status-hero-stat-value text-base font-bold tracking-[-0.015em] tabular-nums text-gray-900 sm:text-lg"
              >
                {props.uptimeLabel}
              </span>
            </span>
          </div>
        ) : props.badgeText ? (
          props.badgeHref ? (
            <a
              href={props.badgeHref}
              data-testid="status-hero-badge"
              onClick={(event: React.MouseEvent<HTMLAnchorElement>) => {
                if (props.badgeHref?.startsWith("#")) {
                  const targetElement: HTMLElement | null =
                    document.getElementById(props.badgeHref.slice(1));
                  if (
                    targetElement &&
                    typeof targetElement.scrollIntoView === "function"
                  ) {
                    event.preventDefault();
                    targetElement.scrollIntoView({
                      behavior: "smooth",
                      block: "start",
                    });
                  }
                }
              }}
              className="status-hero-badge group inline-flex flex-none items-center gap-2 self-start rounded-full border border-gray-200 bg-white px-4 py-2 text-xs font-semibold tabular-nums text-gray-900 transition-all duration-150 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-gray-500 focus-visible:ring-offset-2 sm:self-center sm:text-sm"
            >
              <span
                aria-hidden="true"
                className="status-hero-badge-dot h-2 w-2 flex-none rounded-full"
                style={{ backgroundColor: accentColor }}
              />
              <span>{props.badgeText}</span>
              <Icon
                icon={IconProp.ChevronDown}
                className="status-hero-badge-chevron h-3.5 w-3.5 flex-none text-gray-500 transition-transform duration-150 group-hover:translate-y-0.5"
              />
            </a>
          ) : (
            <div
              data-testid="status-hero-badge"
              className="status-hero-badge inline-flex flex-none items-center gap-2 self-start rounded-full border border-gray-200 bg-white px-4 py-2 text-xs font-semibold tabular-nums text-gray-900 sm:self-center sm:text-sm"
            >
              <span
                aria-hidden="true"
                className="status-hero-badge-dot h-2 w-2 flex-none rounded-full"
                style={{ backgroundColor: accentColor }}
              />
              <span>{props.badgeText}</span>
            </div>
          )
        ) : null}
      </div>
    </div>
  );
};

export default StatusHeroBanner;
