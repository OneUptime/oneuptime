import GenericObject from "Common/Types/GenericObject";
import React, {
  ComponentType,
  FunctionComponent,
  lazy,
  ReactElement,
  ReactNode,
  Suspense,
} from "react";

/*
 * A COMPONENT LOADED THE FIRST TIME IT IS DRAWN (#12704).
 *
 * The recommended alerts are built from the recommendation catalog, and the
 * catalog imports every monitor type's alert templates: 1.65 MB of source,
 * about 146 KB of a page's first load as a browser is sent it. Every list
 * page of an infrastructure section brought them with its Add dialog, and
 * every resource's page brought them with its side menu's Recommendations
 * count, to draw one type's offer or one number.
 *
 * What builds them is loaded when it is first drawn now. The stand-in has
 * the name and the props of the component it stands for, so a page draws it
 * as it drew the component: a dialog's baseline alerts, a list's banner, a
 * Recommendations tab. Until the code arrives, the stand-in draws its
 * fallback, which is nothing unless the caller asks for a skeleton. Their
 * words come with the pages that draw them, since the build reads an area's
 * lazy imports as part of it (Utils/LocaleAreas.ts).
 */
export default function loadedWhenDrawn<P extends GenericObject>(data: {
  load: () => Promise<{ default: ComponentType<P> }>;
  fallback?: ReactNode | undefined;
}): FunctionComponent<P> {
  /*
   * Read as the component's own type: React.lazy's type, a
   * LazyExoticComponent, reads its props through conditional types
   * TypeScript cannot follow for a P it does not know yet.
   */
  const Loaded: ComponentType<P> = lazy(
    data.load,
  ) as unknown as ComponentType<P>;

  const Drawn: FunctionComponent<P> = (props: P): ReactElement => {
    return (
      <Suspense fallback={data.fallback ?? <></>}>
        <Loaded {...props} />
      </Suspense>
    );
  };

  return Drawn;
}
