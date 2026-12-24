/*
 * How a rule's key names an attribute: the same for a metric pipeline rule,
 * a scrub rule and a pipeline's processor, so the guides on their pages say
 * it in one sentence.
 */
const NAMED_ATTRIBUTE_GUIDE: string =
  "Name an attribute as it is sent, also one that the resource sends, such as `deployment.environment`. With `resource.` in front, as in `resource.deployment.environment`, only the resource's is meant.";

export default NAMED_ATTRIBUTE_GUIDE;
