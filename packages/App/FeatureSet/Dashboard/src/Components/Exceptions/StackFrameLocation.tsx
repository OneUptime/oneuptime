import React, { FunctionComponent, ReactElement } from "react";
import { FrameDisplayLocation } from "../../Utils/SourceMapFrames";
import {
  formatFrameLocation,
  FrameLocationParts,
  splitFrameLocation,
} from "../../Utils/StackTracePresentation";

export type StackFrameLocationVariant = "crash" | "default" | "muted";

export interface ComponentProps {
  location: FrameDisplayLocation;
  // Show the last three path segments when true (default); full path when false.
  shorten?: boolean | undefined;
  variant?: StackFrameLocationVariant | undefined;
  className?: string | undefined;
  dataTestId?: string | undefined;
}

const VARIANT_STYLES: Record<
  StackFrameLocationVariant,
  { directory: string; fileName: string; coordinates: string }
> = {
  crash: {
    directory: "text-gray-600",
    fileName: "font-semibold text-gray-900",
    coordinates: "font-semibold text-red-700",
  },
  default: {
    directory: "text-gray-500",
    fileName: "font-medium text-gray-800",
    coordinates: "font-medium text-indigo-700",
  },
  muted: {
    directory: "text-gray-500",
    fileName: "text-gray-600",
    coordinates: "text-gray-500",
  },
};

/*
 * Lossless, RTL-safe frame location renderer shared by ExceptionCrashPoint and
 * StackFrameViewer: distinguishes the muted directory prefix, crisp file name,
 * and highlighted :line:col while keeping the exact textContent identical to
 * formatFrameLocation(location, { shorten }).
 */
const StackFrameLocation: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const shorten: boolean = props.shorten !== false;
  const parts: FrameLocationParts = splitFrameLocation(props.location, {
    shorten,
  });

  if (!parts.directory && !parts.fileName && !parts.coordinates) {
    return <></>;
  }

  const fullLocation: string = formatFrameLocation(props.location, {
    shorten: false,
  });
  const styles: { directory: string; fileName: string; coordinates: string } =
    VARIANT_STYLES[props.variant || "default"];

  return (
    <bdi
      dir="ltr"
      title={fullLocation}
      data-testid={props.dataTestId}
      className={`font-mono ${props.className || ""}`}
    >
      {parts.directory ? (
        <span className={styles.directory}>{parts.directory}</span>
      ) : (
        <></>
      )}
      {parts.fileName ? (
        <span className={styles.fileName}>{parts.fileName}</span>
      ) : (
        <></>
      )}
      {parts.coordinates ? (
        <span className={styles.coordinates}>{parts.coordinates}</span>
      ) : (
        <></>
      )}
    </bdi>
  );
};

export default StackFrameLocation;
