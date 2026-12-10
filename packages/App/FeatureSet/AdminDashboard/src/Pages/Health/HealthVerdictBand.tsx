import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";

/*
 * THE ANSWER TO "IS ONEUPTIME OK?", AT THE TOP OF ONEUPTIME HEALTH (#13559).
 *
 * Drawn the way the Dashboard's Home says whether a project is OK
 * (ProjectHealthCard): a band in the verdict's colour, a disc with its icon
 * and a headline - red while something needs fixing, amber while something
 * is to watch or a check could not run, green when all is well, and grey
 * before the first answer or when none came. Red is for what is broken
 * only. Under the headline, what else to know about it; at the band's end,
 * when it was checked and the way to check again.
 *
 * What it says is the summary's (InstallationHealthSummary): this draws it.
 */

export enum HealthVerdictTone {
  NeedsFixing = "fix",
  ToWatch = "warn",
  AllRight = "all-right",
  // Before the first answer, and when none came.
  Unknown = "unknown",
}

interface ToneLook {
  // The band behind the headline.
  band: string;
  // The disc behind the icon.
  disc: string;
  icon: IconProp;
}

// ProjectHealthCard's colours and icons, so both verdicts read alike.
export const HEALTH_VERDICT_TONE_LOOKS: Readonly<
  Record<HealthVerdictTone, ToneLook>
> = {
  [HealthVerdictTone.NeedsFixing]: {
    band: "bg-red-50",
    disc: "bg-red-600",
    icon: IconProp.Alert,
  },
  [HealthVerdictTone.ToWatch]: {
    band: "bg-amber-50",
    disc: "bg-amber-500",
    icon: IconProp.ExclaimationCircle,
  },
  [HealthVerdictTone.AllRight]: {
    band: "bg-emerald-50",
    disc: "bg-emerald-500",
    icon: IconProp.CheckCircle,
  },
  [HealthVerdictTone.Unknown]: {
    band: "bg-gray-50",
    disc: "bg-gray-500",
    icon: IconProp.Error,
  },
};

export interface ComponentProps {
  tone: HealthVerdictTone;
  /*
   * The verdict, in the reader's words. Left out while the first answer is
   * on its way: the band then draws the shape of one.
   */
  headline?: ReactNode | undefined;
  // Under the headline: since when, or why no answer came.
  children?: ReactNode | undefined;
  // At the band's end: when it was checked, and Re-check.
  aside?: ReactNode | undefined;
  dataTestId?: string | undefined;
  // The worst level it says, for the verdict's readers (fix or warn).
  dataLevel?: string | undefined;
}

const HealthVerdictBand: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const look: ToneLook = HEALTH_VERDICT_TONE_LOOKS[props.tone];
  const isWaiting: boolean = props.headline === undefined;

  return (
    <div
      className={`flex flex-col gap-4 px-5 py-5 transition-colors duration-300 ease-out motion-reduce:transition-none sm:flex-row sm:items-start sm:justify-between md:px-6 ${look.band}`}
      data-testid={props.dataTestId}
      data-level={props.dataLevel}
      data-tone={props.tone}
    >
      <div className="flex min-w-0 items-start gap-4">
        {isWaiting ? (
          <span
            className="h-11 w-11 flex-none rounded-full bg-gray-200 motion-safe:animate-pulse"
            aria-hidden="true"
          ></span>
        ) : (
          <span
            className={`flex h-11 w-11 flex-none items-center justify-center rounded-full ${look.disc}`}
            aria-hidden="true"
          >
            <Icon icon={look.icon} className="h-6 w-6 text-white" />
          </span>
        )}
        <div className="min-w-0">
          {isWaiting ? (
            <div className="space-y-2 pt-1" aria-hidden="true">
              <div className="h-6 w-56 max-w-full rounded bg-gray-200 motion-safe:animate-pulse"></div>
              <div className="h-4 w-80 max-w-full rounded bg-gray-200 motion-safe:animate-pulse"></div>
            </div>
          ) : (
            <>
              <h2 className="break-words text-lg font-semibold text-gray-900 sm:text-xl">
                {props.headline}
              </h2>
              {props.children ? (
                <div className="mt-1 max-w-2xl break-words text-sm text-gray-600">
                  {props.children}
                </div>
              ) : (
                <></>
              )}
            </>
          )}
        </div>
      </div>
      {props.aside ? (
        <div className="flex flex-none flex-wrap items-center gap-3 text-xs text-gray-500 sm:pt-1">
          {props.aside}
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default HealthVerdictBand;
