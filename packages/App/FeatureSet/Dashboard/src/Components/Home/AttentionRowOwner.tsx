import {
  ResourceOwnerEntry,
  toOwnerAvatarItem,
} from "../ResourceOwners/OwnerEntry";
import PeopleAvatar, {
  PeopleAvatarItem,
} from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export const NO_OWNER: string = translationKey("No owner");

const OWNED_BY: string = translationKey("Owned by {{owners}}");

export interface ComponentProps {
  owners: ReadonlyArray<ResourceOwnerEntry>;
}

/*
 * WHOSE A ROW OF "NEEDS ATTENTION" IS (#16255): its first owner by name, and
 * how many more there are. A name, not initials alone: which team has it is
 * the one thing a responder scans the rows for. A row nobody owns says so,
 * because it waits for somebody to take it.
 *
 * The row is a link, so nothing here is pressed on its own: the record it
 * opens lists every owner, and the pointer finds them all here.
 */
const AttentionRowOwner: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const owners: Array<PeopleAvatarItem> = props.owners.map(toOwnerAvatarItem);
  const first: PeopleAvatarItem | undefined = owners[0];

  if (!first) {
    return (
      <span
        data-testid="home-attention-row-owner"
        data-owners="0"
        className="whitespace-nowrap text-xs text-gray-500"
      >
        {translator.translateText(NO_OWNER)}
      </span>
    );
  }

  const names: string = owners
    .map((owner: PeopleAvatarItem): string => {
      return owner.name;
    })
    .join(", ");

  return (
    <span
      data-testid="home-attention-row-owner"
      data-owners={owners.length}
      title={names}
      className="inline-flex min-w-0 max-w-full items-center text-xs text-gray-600"
    >
      <span className="sr-only">
        {translator.translateTemplate(OWNED_BY, { owners: names })}
      </span>
      <span
        aria-hidden="true"
        className="inline-flex min-w-0 items-center gap-1.5"
      >
        <PeopleAvatar item={first} size="mini" />
        <span className="truncate">{first.name}</span>
        {owners.length > 1 ? (
          <span className="flex-none tabular-nums text-gray-500">
            +{translator.formatNumber(owners.length - 1)}
          </span>
        ) : (
          <></>
        )}
      </span>
    </span>
  );
};

export default AttentionRowOwner;
