import { getCloudEndpointsHolding } from "Common/Types/Cloud/CloudEndpointMatch";
import BreakableName from "Common/UI/Components/BreakableName/BreakableName";
import { MATCHED_TEXT_MARK_CLASS_NAME } from "Common/UI/Components/CommandPalette/MatchedText";
import { useTableSearchedText } from "Common/UI/Components/Table/TableCellContext";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  name: string;
  // The row's cloudEndpoints: the host names and addresses it answers on.
  endpoints: unknown;
}

/*
 * The host name or address a search found a cloud resource by, under its
 * name, with what was typed marked in it. A list searched for "52.16" shows
 * a load balancer whose name says nothing of the address; a name that holds
 * the words itself needs no more.
 */
const CloudResourceFoundAddress: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const searchedText: string = useTableSearchedText().toLowerCase();

  const addresses: Array<string> = props.name
    .toLowerCase()
    .includes(searchedText)
    ? []
    : getCloudEndpointsHolding(props.endpoints, searchedText);
  const address: string | undefined = addresses[0];

  if (!address) {
    return <></>;
  }

  const start: number = address.indexOf(searchedText);
  const end: number = start + searchedText.length;
  const before: string = address.slice(0, start);

  /*
   * A table's cell does not wrap: a long host name does, after its dots, so
   * what matched shows, and in one piece where a line can hold it. On a page
   * that reads from right to left, a row's name ends at its column's edge and
   * so does every line of the address; a phone's card starts both on the left.
   */
  return (
    <div
      className="max-w-[18rem] whitespace-normal text-xs text-gray-500 [td_&]:rtl:[margin-left:auto] [td_&]:rtl:[text-align:right]"
      title={addresses.join("\n")}
      data-testid="cloud-resource-found-address"
    >
      <span dir="ltr" className="font-mono [overflow-wrap:anywhere]">
        <BreakableName text={before} breaksFromLength={0} />
        {before.endsWith(".") ? <wbr /> : <></>}
        <mark className={`${MATCHED_TEXT_MARK_CLASS_NAME} font-mono`}>
          <BreakableName
            text={address.slice(start, end)}
            breaksFromLength={0}
          />
        </mark>
        <BreakableName text={address.slice(end)} breaksFromLength={0} />
      </span>
      {addresses.length > 1 ? ` +${addresses.length - 1}` : ""}
    </div>
  );
};

export default CloudResourceFoundAddress;
