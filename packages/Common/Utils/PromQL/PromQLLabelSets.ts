import { PromQLExpression } from "./PromQLAst";
import { PromQLLabels, dropMetricName, promQLLabelsKey } from "./PromQLLabels";

/*
 * WHAT ONE QUERY WORKS OUT FROM A LABEL SET, WORKED OUT ONCE (#12708).
 *
 * A range query evaluates its expression at every step, and each step
 * worked out again what the step before had worked out from the same label
 * sets. Each step:
 *
 *  - rate() copied each series' labels without the metric name;
 *  - the duplicate check keyed each sample's labels;
 *  - the aggregation made each sample's group and keyed it;
 *  - the answer keyed each series.
 *
 * For sum by (service_name) (rate(...[5m])) over 768 series at 361 steps,
 * that was 277,248 of each: about 0.7 s of the evaluation's 1.1 s.
 *
 * A series' labels are one object at every step: the source made them once
 * (PromQLSeries). So is everything made from them here, kept by the object
 * it was made from for one evaluation (PromQLEvaluation): a group's labels,
 * a match's labels, and each one's key. A label set is never changed once
 * it is made - every label set is written as a copy before it is handed on
 * (PromQLLabels) - and that is what lets what was made from it be kept.
 * Kept weakly: a label set made for one step only, such as count_values'
 * value label, is let go with that step.
 */
export default class PromQLLabelSets {
  private readonly keys: WeakMap<PromQLLabels, string> = new WeakMap();
  private readonly withoutNames: WeakMap<PromQLLabels, PromQLLabels> =
    new WeakMap();
  // By query node, then by what the node makes: the function that makes it once a label set.
  private readonly made: Map<
    PromQLExpression,
    Map<string, (labels: PromQLLabels) => unknown>
  > = new Map();

  // A label set's key (promQLLabelsKey).
  public keyOf(labels: PromQLLabels): string {
    let key: string | undefined = this.keys.get(labels);

    if (key === undefined) {
      key = promQLLabelsKey(labels);
      this.keys.set(labels, key);
    }

    return key;
  }

  // A label set without its metric name (dropMetricName): one object for each label set.
  public withoutMetricName(labels: PromQLLabels): PromQLLabels {
    let without: PromQLLabels | undefined = this.withoutNames.get(labels);

    if (!without) {
      without = dropMetricName(labels);
      this.withoutNames.set(labels, without);
    }

    return without;
  }

  /*
   * What one node of the query makes from a label set for one use, such as
   * an aggregation's group or a vector match's signature. It is returned as
   * a function that makes each label set's once. The first `make` given for
   * a node and use is the one used, so it must give the same for the same
   * labels whenever it is asked: it reads only the node's own operands
   * (grouping labels, matching, string arguments), never anything that
   * changes from step to step. A `make` that throws keeps nothing, so a
   * later step throws again. Whatever it makes is never undefined.
   */
  public madeBy<T>(
    node: PromQLExpression,
    use: string,
    make: (labels: PromQLLabels) => T,
  ): (labels: PromQLLabels) => T {
    let uses: Map<string, (labels: PromQLLabels) => unknown> | undefined =
      this.made.get(node);

    if (!uses) {
      uses = new Map();
      this.made.set(node, uses);
    }

    let madeOnce: ((labels: PromQLLabels) => unknown) | undefined =
      uses.get(use);

    if (!madeOnce) {
      const kept: WeakMap<PromQLLabels, T> = new WeakMap();

      madeOnce = (labels: PromQLLabels): T => {
        let value: T | undefined = kept.get(labels);

        if (value === undefined) {
          value = make(labels);
          kept.set(labels, value);
        }

        return value;
      };
      uses.set(use, madeOnce);
    }

    return madeOnce as (labels: PromQLLabels) => T;
  }
}
