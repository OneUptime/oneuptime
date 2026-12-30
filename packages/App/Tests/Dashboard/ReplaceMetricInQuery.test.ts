import { describe, expect, test } from "@jest/globals";
import { replaceMetricInQuery } from "../../FeatureSet/Dashboard/src/Components/Dashboard/Utils/PromQLQueryHelper";

/*
 * Issue #22007: a metric that is suggested for one that is not there is put in
 * its place in the query, and nothing else of the query changes.
 */
describe("replaceMetricInQuery", () => {
  const replace: (query: string, metric?: string) => string = (
    query: string,
    metric: string = "http_requsts",
  ): string => {
    return replaceMetricInQuery({
      query,
      metric,
      replacement: "http_requests_total",
    });
  };

  test.each([
    ["http_requsts", "http_requests_total"],
    ["  http_requsts\n", "  http_requests_total\n"],
    ["rate(http_requsts[5m])", "rate(http_requests_total[5m])"],
    [
      'sum by (job) (rate(http_requsts{job="api"}[5m]))',
      'sum by (job) (rate(http_requests_total{job="api"}[5m]))',
    ],
    // Wherever it is asked for.
    [
      "http_requsts / (http_requsts offset 1w)",
      "http_requests_total / (http_requests_total offset 1w)",
    ],
    // A longer name holds it, and is another metric.
    [
      "http_requsts_total + my_http_requsts + http_requsts:rate5m + http_requsts",
      "http_requsts_total + my_http_requsts + http_requsts:rate5m + http_requests_total",
    ],
  ])("%s", (query: string, replaced: string) => {
    expect(replace(query)).toBe(replaced);
  });

  test("a label, its value and any other text stay as they are", () => {
    for (const query of [
      'up{http_requsts="a"}',
      'up{job="http_requsts"}',
      "up{job='say \"http_requsts\"'}",
      'up{job="\\"http_requsts"}',
      'label_replace(up, "a", "http_requsts", "b", "c")',
      "up{job=`http_requsts`}",
      // A backslash is a letter between backticks, and ends nothing.
      "up{job=`\\`, path=`http_requsts`}",
      "",
    ]) {
      expect(replace(query)).toBe(query);
    }

    // Behind such a text it is a metric again.
    expect(
      replace('up{job="\\"", path="}"} / http_requsts{job="http_requsts"}'),
    ).toBe('up{job="\\"", path="}"} / http_requests_total{job="http_requsts"}');
  });

  test("a metric that is asked for by its __name__", () => {
    for (const [query, replaced] of [
      ['{__name__="http_requsts"}', '{__name__="http_requests_total"}'],
      [
        "{job=\"a\", __name__ = 'http_requsts'}",
        "{job=\"a\", __name__ = 'http_requests_total'}",
      ],
      // A name with a part of it, a pattern, and a label that ends alike.
      ['{__name__="http_requsts_x"}', '{__name__="http_requsts_x"}'],
      ['{__name__="x_http_requsts"}', '{__name__="x_http_requsts"}'],
      ['{__name__=~"http_requsts"}', '{__name__=~"http_requsts"}'],
      ['{my__name__="http_requsts"}', '{my__name__="http_requsts"}'],
    ]) {
      expect(replace(query!)).toBe(replaced);
    }

    // As OpenTelemetry writes a name, which only stands there.
    expect(replace('rate({__name__="http.requsts"}[5m])', "http.requsts")).toBe(
      'rate({__name__="http_requests_total"}[5m])',
    );
  });

  test("a query that names the metric by a variable has nothing to change", () => {
    for (const query of ["rate({{metric}}[5m])", '{__name__="{{metric}}"}']) {
      expect(replace(query)).toBe(query);
    }

    expect(replace("up", "")).toBe("up");
  });
});
