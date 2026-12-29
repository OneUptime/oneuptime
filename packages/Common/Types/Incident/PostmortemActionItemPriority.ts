/*
 * HOW MUCH A POSTMORTEM'S ACTION ITEM MATTERS (issue #16786), once somebody
 * said so: High, Medium or Low, the words a postmortem's note has for it
 * (the detailed template's Priority column). An item nobody gave one has
 * none, which is not Medium.
 *
 * What the column holds, and what the API and workflows write
 * (IncidentPostmortemActionItem.priority): do not rename them.
 */
enum PostmortemActionItemPriority {
  High = "High",
  Medium = "Medium",
  Low = "Low",
}

export default PostmortemActionItemPriority;

// The most pressing first: the order a picker and a filter offer them in.
export const ALL_POSTMORTEM_ACTION_ITEM_PRIORITIES: ReadonlyArray<PostmortemActionItemPriority> =
  [
    PostmortemActionItemPriority.High,
    PostmortemActionItemPriority.Medium,
    PostmortemActionItemPriority.Low,
  ];
