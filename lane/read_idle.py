"""The automatic services that did not run at some time, with the stretches of not running, in minutes since the first reading."""
import collections
import json
import sys

points = collections.defaultdict(list)
modes = collections.defaultdict(set)
for line in open(sys.argv[1], encoding="utf-8"):
    for resource in json.loads(line)["resourceMetrics"]:
        for scope in resource["scopeMetrics"]:
            for metric in scope["metrics"]:
                for point in metric["gauge"]["dataPoints"]:
                    attributes = {a["key"]: a["value"].get("stringValue") for a in point["attributes"]}
                    points[attributes["name"]].append((int(point["timeUnixNano"]) / 6e10, int(point.get("asInt", 0))))
                    modes[attributes["name"]].add(attributes.get("startup_mode"))
start = min(t for series in points.values() for t, _ in series)
end = max(t for series in points.values() for t, _ in series)
print(f"{len(points)} services, {sum('auto_start' in m for m in modes.values())} automatic, {end - start:.0f} minutes")
for name, series in sorted(points.items()):
    if "auto_start" not in modes[name]:
        continue
    stretches, since = [], None
    for t, value in sorted(series) + [(end + 0.5, 4)]:
        if value != 4 and since is None:
            since = t
        elif value == 4 and since is not None:
            stretches.append((round(since - start, 1), round(t - start, 1)))
            since = None
    if stretches:
        print(name, sorted(modes[name]), stretches)
print("changed their start mode:", {n: sorted(m) for n, m in modes.items() if len(m) > 1})
