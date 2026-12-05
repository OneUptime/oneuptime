import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useContext,
} from "react";

/*
 * Whether the reader has opened the tab a panel belongs to: true from the
 * first time its tab is shown. Tabs gives it around each panel it keeps
 * mounted (keepPanelsMounted); outside such a panel it is null.
 */
export const TabPanelOpenedContext: React.Context<boolean | null> =
  React.createContext<boolean | null>(null);

export interface ComponentProps {
  children: ReactNode;
}

/*
 * A part of a kept-mounted tab panel that waits for the reader: drawn the
 * first time its tab is shown and kept mounted after, hidden with its
 * panel. So it reads nothing for a tab nobody opened, and does not read
 * again each time its tab comes back. The rest of the panel mounts with the
 * page, as keepPanelsMounted mounts it, for what has to run while its tab
 * is hidden: an incident's header reads its AI investigation's status
 * there, until the AI card on that tab is drawn and reads it instead
 * (#12429, #12512).
 *
 * Outside a kept-mounted panel it draws its children at once.
 */
const MountWhenTabOpened: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isOpened: boolean | null = useContext(TabPanelOpenedContext);

  if (isOpened === false) {
    return <></>;
  }

  return <>{props.children}</>;
};

export default MountWhenTabOpened;
