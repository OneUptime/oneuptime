"""What the collector sent of the directory's counters and of the logs, a line each."""
import collections
import json
import os
import sys

name = sys.argv[1]


def text(value):
    if not isinstance(value, dict):
        return value
    if "kvlistValue" in value:
        return {e["key"]: text(e["value"]) for e in value["kvlistValue"].get("values", [])}
    if "arrayValue" in value:
        return [text(v) for v in value["arrayValue"].get("values", [])]
    return next(iter(value.values()), None)


metrics = collections.defaultdict(list)
if os.path.exists(name + ".metrics.json"):
    for line in open(name + ".metrics.json", encoding="utf-8"):
        for resource in json.loads(line).get("resourceMetrics", []):
            for scope in resource["scopeMetrics"]:
                for metric in scope.get("metrics", []):
                    for point in metric.get("gauge", metric.get("sum", {})).get("dataPoints", []):
                        labels = {a["key"]: text(a["value"]) for a in point.get("attributes", [])}
                        metrics[(metric["name"], json.dumps(labels))].append(point.get("asDouble", point.get("asInt")))
for (metric, labels), values in sorted(metrics.items()):
    print("metric", metric, labels, len(values), values[:8])
if os.path.exists(name + ".logs.json"):
    first = True
    for line in open(name + ".logs.json", encoding="utf-8"):
        for resource in json.loads(line).get("resourceLogs", []):
            for scope in resource["scopeLogs"]:
                for record in scope["logRecords"]:
                    body = text(record["body"])
                    if first:
                        print("whole record:", json.dumps(record)[:1800])
                        first = False
                    print("log", record.get("severityText"), body.get("channel") if isinstance(body, dict) else body, body.get("event_id") if isinstance(body, dict) else "")
