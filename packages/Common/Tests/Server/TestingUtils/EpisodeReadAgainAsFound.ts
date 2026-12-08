import { EpisodeOpenState } from "../../../Server/Utils/Episode/EpisodeMembershipLock";
import { jest } from "@jest/globals";
import { Mock } from "jest-mock";

type AnyFunction = (...args: Array<unknown>) => unknown;

/*
 * A grouping engine's episode read again under its membership lock
 * (readEpisodeOpenState, #13294), as it was found a moment before: open
 * when the engine last looked for an open episode, resolved when it last
 * looked for a recently resolved one. For the tests of what the engine
 * does with the episode it finds, where nothing changes it in between
 * (GroupingEpisodeReopenRace.test.ts is the one that does).
 *
 * The engine's find methods are watched, not replaced: a test stubs them
 * before or after this, as it likes.
 */
export default function readEpisodesAgainAsFound(engine: unknown): void {
  const methods: Record<string, AnyFunction> = engine as Record<
    string,
    AnyFunction
  >;

  const findOpen: Mock<AnyFunction> = jest.spyOn(
    methods,
    "findMatchingActiveEpisode",
  ) as unknown as Mock<AnyFunction>;
  const findResolved: Mock<AnyFunction> = jest.spyOn(
    methods,
    "findRecentlyResolvedEpisode",
  ) as unknown as Mock<AnyFunction>;

  jest.spyOn(methods, "readEpisodeOpenState").mockImplementation((async () => {
    const lastOf: (mock: Mock<AnyFunction>) => number = (
      mock: Mock<AnyFunction>,
    ): number => {
      return Math.max(0, ...mock.mock.invocationCallOrder);
    };

    return lastOf(findResolved) > lastOf(findOpen)
      ? EpisodeOpenState.Resolved
      : EpisodeOpenState.Open;
  }) as never);
}
