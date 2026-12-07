/*
 * Takes a feed entry's Slack and Microsoft Teams post, to send later instead
 * of before the entry's write returns (#12325). The entry is written at
 * once, in its place in the feed; the post is sent when whoever wrote it
 * calls it. A grouping rule writes "alert added" or "incident added" while
 * it holds its group's lock, and posts once it has given the lock back. A
 * slow workspace used to keep every other record of the group waiting
 * behind each post, and those still waiting after a minute were left out of
 * the episode. The post never throws: a failure is logged, as one sent at
 * once is.
 */
type FeedPostLater = (post: () => Promise<void>) => void;

export default FeedPostLater;
