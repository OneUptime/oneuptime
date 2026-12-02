import { useEffect, useState } from "react";

const REDUCED_MOTION_QUERY: string = "(prefers-reduced-motion: reduce)";

export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || !window.matchMedia) {
    return false;
  }

  return window.matchMedia(REDUCED_MOTION_QUERY).matches;
}

export function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState<boolean>(() => {
    return prefersReducedMotion();
  });

  useEffect(() => {
    if (typeof window === "undefined" || !window.matchMedia) {
      return undefined;
    }

    const mediaQuery: MediaQueryList = window.matchMedia(REDUCED_MOTION_QUERY);
    const update: () => void = (): void => {
      setReduced(mediaQuery.matches);
    };

    update();

    if (typeof mediaQuery.addEventListener === "function") {
      mediaQuery.addEventListener("change", update);

      return () => {
        mediaQuery.removeEventListener("change", update);
      };
    }

    if (typeof mediaQuery.addListener === "function") {
      mediaQuery.addListener(update);

      return () => {
        mediaQuery.removeListener(update);
      };
    }

    return undefined;
  }, []);

  return reduced;
}
