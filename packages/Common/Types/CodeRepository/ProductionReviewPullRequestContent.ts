/*
 * What a pull request's comment shows, a repository's choice
 * (CodeRepository.productionReviewPullRequestContent). Unset is Review.
 *
 * Apart from the review itself (ProductionReview): the repository's model
 * needs the choice alone, and every page of the Dashboard loads the model.
 */
enum ProductionReviewPullRequestContent {
  /*
   * The review, in the pull request - on a public repository, only a link
   * to it in OneUptime: anyone on the internet reads a public pull request.
   */
  Review = "Review",
  // Only a link to the review in OneUptime, whatever the repository.
  Link = "Link",
  /*
   * The review in the pull request, even on a public repository - an
   * explicit choice, for a project that is happy to show its error counts
   * and slow paths to everyone.
   */
  ReviewEvenIfPublic = "ReviewEvenIfPublic",
}

export default ProductionReviewPullRequestContent;
