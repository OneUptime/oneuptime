// Type-only on purpose: the one place the card is loaded is the import() below.
import type { ComponentProps } from "./ServerSetupCard";
import { BILLING_ENABLED } from "Common/UI/Config";
import UserUtil from "Common/UI/Utils/User";
import React, {
  ComponentType,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
} from "react";

/*
 * THE SERVER SETUP CARD, LOADED FOR THE READERS IT DRAWS FOR (#13475).
 *
 * ServerSetupCard draws for a master admin of a self-hosted server alone,
 * and only while a required check is open; and the checklist it reads
 * (Common/Types/ServerSetup/ServerSetupChecklist and every check's rules)
 * came with Home, in the Dashboard's entry, which every page of the
 * Dashboard loads before it draws: about 13 KiB of brotli that everybody
 * else downloaded for nothing (packages/Common/Scripts/first-load-budgets.js).
 *
 * The card is a file of its own now, which Home loads only for a reader it
 * may draw for: not on OneUptime Cloud, and a master admin, as
 * ServerSetupChecklistLoader.isShownToReader() says. Anybody else
 * downloads none of it, and their page asks the server nothing - nor does
 * a master admin's on OneUptime Cloud any more, which asked for a
 * checklist the card never drew there. Until it arrives, nothing stands in
 * its place, as nothing does while the card asks the server for the
 * checklist. Its words come with every language's core: the build loads
 * the words of a lazily loaded file that is not an area of src/App.tsx
 * with the core (Common/UI/esbuild-locale-areas.js).
 */
const ServerSetupCard: React.LazyExoticComponent<
  ComponentType<ComponentProps>
> = lazy(() => {
  return import("./ServerSetupCard");
});

const LazyServerSetupCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  if (BILLING_ENABLED || !UserUtil.isMasterAdmin()) {
    return <></>;
  }

  return (
    <Suspense fallback={<></>}>
      <ServerSetupCard {...props} />
    </Suspense>
  );
};

export default LazyServerSetupCard;
