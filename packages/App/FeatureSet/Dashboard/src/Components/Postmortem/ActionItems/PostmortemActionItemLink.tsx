import {
  POSTMORTEM_ACTION_ITEMS_COPY,
  POSTMORTEM_ACTION_ITEMS_TEST_IDS,
} from "./PostmortemActionItemsCopy";
import {
  getActionItemLinkText,
  readActionItemLink,
} from "./PostmortemActionItemsModel";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import Link from "Common/UI/Components/Link/Link";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  // The item's link, as it was read.
  link: unknown;
}

/*
 * The way to where an action item's work is tracked - its issue in Jira, in
 * ServiceNow, wherever a team keeps them - in a tab of its own (#16786). One
 * line, cut short where there is no room for all of the address.
 */
const PostmortemActionItemLink: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const link: URL | null = readActionItemLink(props.link);

  if (!link) {
    return <></>;
  }

  const text: string = getActionItemLinkText(link);

  return (
    <Link
      to={link}
      openInNewTab={true}
      dataTestId={POSTMORTEM_ACTION_ITEMS_TEST_IDS.link}
      className="inline-flex min-w-0 max-w-full items-center gap-1 text-xs font-medium text-gray-700 hover:text-indigo-600 hover:underline"
    >
      <>
        <Icon
          icon={IconProp.ExternalLink}
          className="h-3.5 w-3.5 flex-shrink-0"
        />
        <span className="sr-only">
          {translator.translateText(POSTMORTEM_ACTION_ITEMS_COPY.linkField)}
        </span>
        <IsolatedText text={text} title={text} className="min-w-0 truncate" />
      </>
    </Link>
  );
};

export default PostmortemActionItemLink;
