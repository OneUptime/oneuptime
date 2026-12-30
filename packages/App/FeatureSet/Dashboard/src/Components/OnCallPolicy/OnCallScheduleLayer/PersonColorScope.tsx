import PersonColors, { PersonColorRequest } from "./LayerUserColors";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useContext,
  useMemo,
} from "react";

/*
 * The people's colours of the page a card is on (LayerUserColors).
 *
 * A page that shows on-call people - a schedule's Layers page and its
 * overview, the Schedule Timeline - colours them together, and everything on
 * it reads that one colouring: the avatars, every calendar, the legend. A
 * card drawn where no page coloured anyone (the on-call policy's summary)
 * reads PersonColors.NOBODY, where everyone wears their own colour.
 */
const PersonColorsContext: React.Context<PersonColors> =
  React.createContext<PersonColors>(PersonColors.NOBODY);

// The colours of the page this card is on.
export function usePersonColors(): PersonColors {
  return useContext(PersonColorsContext);
}

/**
 * The page's colours with these people on it too: the people the page has
 * coloured already keep their colours, then each request's people come in
 * turn (a schedule's, then the substitutes its overrides bring). Give it
 * memoized requests, always as many, so the colours are worked out only when
 * the people change.
 */
export function useExtendedPersonColors(
  ...requests: Array<PersonColorRequest | null>
): PersonColors {
  const page: PersonColors = usePersonColors();

  return useMemo((): PersonColors => {
    let colors: PersonColors = page;

    for (const request of requests) {
      if (request) {
        colors = colors.extend(request);
      }
    }

    return colors;
    // The requests themselves are the dependencies, one by one.
  }, [page, ...requests]);
}

export interface ComponentProps {
  colors: PersonColors;
  children: ReactNode;
}

// Hands these colours to everything drawn inside it.
const PersonColorScope: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <PersonColorsContext.Provider value={props.colors}>
      {props.children}
    </PersonColorsContext.Provider>
  );
};

export default PersonColorScope;
