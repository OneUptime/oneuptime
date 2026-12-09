import ObjectID from "Common/Types/ObjectID";

/*
 * Episode membership locks (EpisodeMembershipLock) held in memory, as
 * Valkey holds them: one holder per episode at a time, the others waiting
 * in turn. A test holds one as the grouping engine does - while it reopens
 * an episode and adds a member to it - to run the episode jobs against it.
 *
 * Every take and give-back is recorded in `events`: "lock <id>",
 * "unlock <id>".
 */
export default class InMemoryEpisodeLocks {
  public events: Array<string> = [];
  private held: Set<string> = new Set();
  private tails: Map<string, Promise<void>> = new Map();

  public isHeld(episodeId: ObjectID | string): boolean {
    return this.held.has(episodeId.toString());
  }

  public async withLock<T>(
    episodeId: ObjectID | string,
    work: () => Promise<T>,
  ): Promise<T> {
    const key: string = episodeId.toString();
    const before: Promise<void> = this.tails.get(key) || Promise.resolve();

    let giveBack: () => void = (): void => {};
    const mine: Promise<void> = new Promise<void>((resolve: () => void) => {
      giveBack = resolve;
    });

    this.tails.set(
      key,
      before.then((): Promise<void> => {
        return mine;
      }),
    );

    await before;
    this.held.add(key);
    this.events.push(`lock ${key}`);

    try {
      return await work();
    } finally {
      this.held.delete(key);
      this.events.push(`unlock ${key}`);
      giveBack();
    }
  }
}
