import { Amber500, Green } from "Common/Types/BrandColors";
import Pill from "Common/UI/Components/Pill/Pill";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  MemoryBoundsState,
  checkMemoryBounds,
} from "Common/Utils/HostCollector/HostCollectorMemoryBounds";
import React, { FunctionComponent, ReactElement, useMemo } from "react";

/*
 * Whether a config limits what its hosts' collectors keep while OneUptime
 * is away, on the Collector Configs list (#12486): "No limit" for one
 * without a memory_limiter in every pipeline or with an exporter that
 * queues without a bound, whose page says what and adds OneUptime's limits
 * (HostCollectorMemoryBoundsNotice); "Limited" for one with both. A config
 * that does not read as YAML is a dash: its page says why.
 */

export const NO_LIMIT: string = translationKey("No limit");
export const LIMITED: string = translationKey("Limited");

export interface ComponentProps {
  configYaml: string | null | undefined;
  dataTestId: string;
}

const HostCollectorMemoryBoundsPill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const state: MemoryBoundsState = useMemo(() => {
    return checkMemoryBounds(props.configYaml).state;
  }, [props.configYaml]);

  if (state === MemoryBoundsState.Unreadable) {
    return (
      <span data-testid={`${props.dataTestId}-unknown`}>
        <TableEmptyValue />
      </span>
    );
  }

  const isUnbounded: boolean = state === MemoryBoundsState.Unbounded;

  return (
    <span
      className="inline-flex align-middle"
      data-testid={props.dataTestId}
      data-state={state}
    >
      <Pill
        text={isUnbounded ? NO_LIMIT : LIMITED}
        color={isUnbounded ? Amber500 : Green}
      />
    </span>
  );
};

export default HostCollectorMemoryBoundsPill;
