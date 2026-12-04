import ObjectID from "../../../Types/ObjectID";
import SeriesLabelDisplay from "../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import { PerSeriesCriteriaMatch } from "../../../Types/Probe/ProbeApiIngestResponse";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import MetricSeriesFingerprint from "../../../Utils/Metrics/MetricSeriesFingerprint";
import {
  findTemplatePlaceholders,
  hasTemplatePlaceholder,
  TemplatePlaceholder,
} from "../../../Utils/TemplatePlaceholders";
import MonitorRecordText, { MaxRecordTitleLength } from "./MonitorRecordText";

/*
 * AT MOST SO MANY INCIDENTS OR ALERTS ONE EVALUATION OPENS FOR A CRITERIA'S
 * SERIES, AND ONE MORE THAT STANDS FOR THE REST (issue #12327).
 *
 * A grouped monitor - by pod, host, interface - opens an incident or an
 * alert for each series that meets its criteria. A node or a zone going
 * down, or a bad deploy, makes thousands of series meet it at once, and one
 * evaluation opened thousands of records one after the other under the
 * monitor's lock, each of which then paged, posted to chat and told its
 * owners: one problem became a storm of them.
 *
 * Now each template of a criteria opens records for the first
 * MAX_SERIES_RECORDS_PER_EVALUATION series of an evaluation that would open
 * one, in the order the evaluation matched them. The series past those are
 * held back, and once the others are open, one more record opens from the
 * same template for all of them: its title says how many series it stands
 * for, its description names them (the first ROLLED_UP_SERIES_NAMED), and it
 * keeps their fingerprints (rolledUpSeriesFingerprints), so that:
 *
 *   - each of them counts as having a record open, as if it had its own: a
 *     later evaluation opens nothing more for it, while a series that starts
 *     to breach later opens its own, within the same limit;
 *   - it resolves, on its criteria's auto-resolve, once none of them
 *     breaches any more - or, where series are resolved only when something
 *     says so (an incoming request, a log), once each of them has been said
 *     to recover: it stands for fewer as they do (seriesLeftAfterRecoveries);
 *   - what reads a monitor's open series - CriteriaInEffect, a PromQL
 *     monitor's series limit - reads each of them as one with a record open.
 *
 * Its own fingerprint is one no series has
 * (MetricSeriesFingerprint.RollupFingerprintPrefix and an id of its own), so
 * it is never taken for one series' record, nor for the whole monitor's, and
 * what it adds to an evaluation's events and keeps of its check is about the
 * whole monitor (EvaluationEventSeries, MonitorStoredCheck).
 */

// How many records each template of a criteria opens for series in one evaluation.
export const MAX_SERIES_RECORDS_PER_EVALUATION: number = 50;

// How many of the series it stands for a record's description names.
export const ROLLED_UP_SERIES_NAMED: number = 100;

// What a series' own title has before the series' name (SeriesLabelDisplay.formatTitleSuffix).
const TITLE_SEPARATOR: string = " - ";

/*
 * The renderings of one series a template can name, other than its title
 * suffix (MonitorTemplateUtil.setSeriesRenderings), and the series' labels
 * and context whole: none of them has anything to say for many series.
 */
const SERIES_RENDERINGS: ReadonlySet<string> = new Set<string>([
  "seriesResourceSummary",
  "seriesResourceBlock",
  "seriesDebugCommands",
  "seriesLabels",
  "seriesContext",
]);

// What is read of an incident or alert to know the series it stands for.
export interface SeriesRollupRecord {
  rolledUpSeriesFingerprints?: Array<string> | undefined;
}

export type SeriesRollupRecordKind = "incident" | "alert";

export default class MonitorSeriesRollup {
  private readonly maxRecords: number;

  // How many series of the pass have opened, or are opening, a record.
  private opened: number = 0;

  private readonly heldBack: Array<PerSeriesCriteriaMatch> = [];

  // The series the record standing for the rest is opened as, once made.
  private summary: PerSeriesCriteriaMatch | null = null;

  // One for each pass over a template's series.
  public constructor(maxRecords: number = MAX_SERIES_RECORDS_PER_EVALUATION) {
    this.maxRecords = maxRecords;
  }

  /*
   * The series of the pass, in their order, then - when the pass held any
   * back - the one the record standing for them is opened as (summaryOf):
   * a fingerprint no series has, and no labels.
   */
  public *over(
    seriesToProcess: ReadonlyArray<PerSeriesCriteriaMatch | undefined>,
  ): Generator<PerSeriesCriteriaMatch | undefined, void, undefined> {
    yield* seriesToProcess;

    const first: PerSeriesCriteriaMatch | undefined = this.heldBack[0];

    if (!first) {
      return;
    }

    this.summary = {
      criteriaMetId: first.criteriaMetId,
      fingerprint: MonitorSeriesRollup.newFingerprint(),
      labels: {},
      rootCause: "",
    };

    yield this.summary;
  }

  /*
   * Whether a series about to open a record is past the limit: then it is
   * held back, for the record that stands for the rest. One that is not
   * counts toward it. Never a record of the whole monitor, nor the one that
   * stands for the rest.
   */
  public holdsBack(series: PerSeriesCriteriaMatch | undefined): boolean {
    if (!series || series === this.summary) {
      return false;
    }

    if (this.opened < this.maxRecords) {
      this.opened++;
      return false;
    }

    this.heldBack.push(series);
    return true;
  }

  // The series held back, when `series` is the one that stands for them; null for any other.
  public summaryOf(
    series: PerSeriesCriteriaMatch | undefined,
  ): ReadonlyArray<PerSeriesCriteriaMatch> | null {
    return series && series === this.summary ? this.heldBack : null;
  }

  public static newFingerprint(): string {
    return `${MetricSeriesFingerprint.RollupFingerprintPrefix}${ObjectID.generate().toString()}`;
  }

  /*
   * The fingerprints of the series a record stands for: none for one about
   * one series or the whole monitor. Read with care - a JSON column holds
   * whatever was written to it.
   */
  public static getRolledUpFingerprints(
    record: SeriesRollupRecord,
  ): Array<string> {
    const value: unknown = record.rolledUpSeriesFingerprints;

    if (!Array.isArray(value)) {
      return [];
    }

    return value.filter((fingerprint: unknown): fingerprint is string => {
      return typeof fingerprint === "string" && fingerprint.length > 0;
    });
  }

  /*
   * What a report that some series recovered leaves a record standing for
   * many to stand for, where series are resolved only when something says
   * so: null when none of its series is among them, so nothing changes, and
   * otherwise those of its series not reported, in their order - when none
   * is left, it resolves.
   */
  public static seriesLeftAfterRecoveries(input: {
    rolledUpFingerprints: ReadonlyArray<string>;
    isRecovered: (fingerprint: string) => boolean;
  }): Array<string> | null {
    const left: Array<string> = input.rolledUpFingerprints.filter(
      (fingerprint: string): boolean => {
        return !input.isRecovered(fingerprint);
      },
    );

    return left.length === input.rolledUpFingerprints.length ? null : left;
  }

  /*
   * Whether a template, rendered for the record standing for many series,
   * would say what only one series has (#12730). That record is rendered as
   * if for the whole monitor - the series it opens as has no labels - so:
   *
   *   - a series' label ({{resource.host.name}}) has no value there, and is
   *     left as written: braces and all, into every notification;
   *   - one of a series' own renderings - {{seriesResourceSummary}},
   *     {{seriesResourceBlock}}, {{seriesLabels}} - reads as nothing, and
   *     leaves the words around it without their subject ("is down").
   *
   * {{seriesResourceSuffix}} is not among them: it ends a title, and reads
   * as nothing when there is no one series, as it does on a monitor that is
   * not grouped. A placeholder left as written for any other reason - one no
   * check fills - is not sent either.
   */
  public static namesSeries(input: {
    template: string | undefined;
    rendered: string;
  }): boolean {
    if (!input.template) {
      return false;
    }

    if (hasTemplatePlaceholder(input.rendered)) {
      return true;
    }

    return findTemplatePlaceholders(input.template).some(
      (placeholder: TemplatePlaceholder): boolean => {
        return placeholder.inner
          .split(/[\s.#/]+/)
          .some((word: string): boolean => {
            return SERIES_RENDERINGS.has(word);
          });
      },
    );
  }

  /*
   * The title of the record standing for the rest: its template's, as it
   * reads for the whole monitor, and how many series it stands for, after
   * the separator a series' own title has before the series' name - the
   * count kept whole, the template's cut first when the two are too long
   * for a title. A title is plain text: placed into Markdown, it is placed
   * as text.
   *
   * When its template names what only a series has (namesSeries), the
   * criteria's name stands for the template, saying what every one of the
   * series met - "Container holds too many tasks - 100 more series" - or the
   * monitor's, when the criteria has none (#12730).
   */
  public static buildTitle(input: {
    title: string;
    seriesCount: number;
    // The template the title was rendered from, to tell whether it names a series.
    titleTemplate?: string | undefined;
    criteriaName?: string | undefined;
    monitorName?: string | undefined;
  }): string {
    const count: string = `${input.seriesCount} more series`;

    const base: string = MonitorSeriesRollup.namesSeries({
      template: input.titleTemplate,
      rendered: input.title,
    })
      ? input.criteriaName?.trim() ||
        input.monitorName?.trim() ||
        MonitorSeriesRollup.withoutPlaceholders(input.title)
      : input.title;

    if (!base.trim()) {
      return count;
    }

    const title: string = MonitorRecordText.toKeptTitle(
      base,
      MaxRecordTitleLength - TITLE_SEPARATOR.length - count.length,
    );

    return `${title}${TITLE_SEPARATOR}${count}`;
  }

  // Text with every placeholder left in it taken out, on one line.
  private static withoutPlaceholders(text: string): string {
    let result: string = "";
    let from: number = 0;

    for (const placeholder of findTemplatePlaceholders(text)) {
      result = `${result}${text.slice(from, placeholder.start)} `;
      from = placeholder.end;
    }

    return `${result}${text.slice(from)}`.replace(/\s+/g, " ").trim();
  }

  /*
   * What a template that names a series says of the first of the series a
   * record stands for, under a line that says which one it is: Markdown,
   * the series' name placed as text. "" when it says nothing.
   */
  private static forTheFirstOfThem(input: {
    text: string;
    rolledUpSeries: ReadonlyArray<PerSeriesCriteriaMatch>;
  }): string {
    const first: PerSeriesCriteriaMatch | undefined = input.rolledUpSeries[0];

    if (!first || !input.text.trim()) {
      return "";
    }

    const name: string = SeriesLabelDisplay.buildInlineSummary(first.labels, {
      context: first.context,
    });

    return mdText`The first of them, ${name ? mdText`${name}` : FeedMarkdown.code(first.fingerprint)}:

${FeedMarkdown.asMarkdown(input.text)}`.toString();
  }

  /*
   * Its description: its template's, as it reads for the whole monitor,
   * then how many series it stands for and why, and the first
   * ROLLED_UP_SERIES_NAMED of them by name. A name comes from the
   * telemetry, so it is placed as text.
   *
   * When its template names what only a series has (namesSeries), it is
   * not said of the whole monitor: the series are named first, then what
   * the template says of the first of them (#12730).
   */
  public static buildDescription(input: {
    description: string;
    rolledUpSeries: ReadonlyArray<PerSeriesCriteriaMatch>;
    recordKind: SeriesRollupRecordKind;
    maxRecords?: number | undefined;
    // The template the description was rendered from, to tell whether it names a series.
    descriptionTemplate?: string | undefined;
    // The template, rendered for the first of the series instead.
    descriptionForFirstSeries?: string | undefined;
  }): string {
    const count: number = input.rolledUpSeries.length;
    const maxRecords: number =
      input.maxRecords ?? MAX_SERIES_RECORDS_PER_EVALUATION;

    const names: Array<MarkdownText> = input.rolledUpSeries
      .slice(0, ROLLED_UP_SERIES_NAMED)
      .map((series: PerSeriesCriteriaMatch): MarkdownText => {
        const name: string = SeriesLabelDisplay.buildInlineSummary(
          series.labels,
          { context: series.context },
        );

        return name ? mdText`${name}` : FeedMarkdown.code(series.fingerprint);
      });

    if (count > names.length) {
      names.push(mdText`and ${count - names.length} more`);
    }

    const explanation: MarkdownText =
      input.recordKind === "incident"
        ? mdText`An evaluation opens at most ${maxRecords} incidents of this criteria at once, one for each series that meets it. This incident stands for the ${count} more series that met it, and resolves once none of them meets it any more.`
        : mdText`An evaluation opens at most ${maxRecords} alerts of this criteria at once, one for each series that meets it. This alert stands for the ${count} more series that met it, and resolves once none of them meets it any more.`;

    const block: MarkdownText = mdText`**${count} more series**

${explanation}

${FeedMarkdown.bulletList(names)}`;

    if (
      MonitorSeriesRollup.namesSeries({
        template: input.descriptionTemplate,
        rendered: input.description,
      })
    ) {
      const forTheFirst: string = MonitorSeriesRollup.forTheFirstOfThem({
        text: input.descriptionForFirstSeries || "",
        rolledUpSeries: input.rolledUpSeries,
      });

      return forTheFirst
        ? `${block.toString()}\n\n${forTheFirst}`
        : block.toString();
    }

    if (!input.description.trim()) {
      return block.toString();
    }

    return `${input.description}\n\n${block.toString()}`;
  }

  /*
   * Its remediation notes: its template's, as they read for the whole
   * monitor - or, when the template names what only a series has
   * (namesSeries), what it says of the first of the series, under a line
   * saying which one (#12730). The steps are the same for each of them.
   */
  public static buildRemediationNotes(input: {
    notes: string;
    notesTemplate: string | undefined;
    notesForFirstSeries: string;
    rolledUpSeries: ReadonlyArray<PerSeriesCriteriaMatch>;
  }): string {
    if (
      !MonitorSeriesRollup.namesSeries({
        template: input.notesTemplate,
        rendered: input.notes,
      })
    ) {
      return input.notes;
    }

    return MonitorSeriesRollup.forTheFirstOfThem({
      text: input.notesForFirstSeries,
      rolledUpSeries: input.rolledUpSeries,
    });
  }

  /*
   * Its root cause: how many series it stands for, and the first of them,
   * by name, with its own root cause - or the evaluation's, when it has
   * none.
   */
  public static buildRootCause(input: {
    rolledUpSeries: ReadonlyArray<PerSeriesCriteriaMatch>;
    rootCause: string;
  }): string {
    const first: PerSeriesCriteriaMatch | undefined = input.rolledUpSeries[0];
    const heading: MarkdownText = mdText`${input.rolledUpSeries.length} more series met this criteria.`;

    if (!first?.rootCause) {
      return input.rootCause
        ? mdText`${heading}

${FeedMarkdown.asMarkdown(input.rootCause)}`.toString()
        : heading.toString();
    }

    const name: string = SeriesLabelDisplay.buildInlineSummary(first.labels, {
      context: first.context,
    });

    return mdText`${heading} The first of them${name ? mdText`, ${name}` : FeedMarkdown.empty()}:

${FeedMarkdown.asMarkdown(first.rootCause)}`.toString();
  }
}
