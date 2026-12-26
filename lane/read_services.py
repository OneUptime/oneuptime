"""What the collector sent of the services: which automatic ones do not run, and the states of Spooler in time."""
import collections
import json
import sys

points = collections.defaultdict(list)
modes = {}
for line in open(sys.argv[1], encoding="utf-8"):
    for resource in json.loads(line)["resourceMetrics"]:
        for scope in resource["scopeMetrics"]:
            for metric in scope["metrics"]:
                for point in metric["gauge"]["dataPoints"]:
                    attributes = {a["key"]: a["value"].get("stringValue") for a in point["attributes"]}
                    points[attributes["name"]].append((int(point["timeUnixNano"]) // 10**9, int(point.get("asInt", 0))))
                    modes[attributes["name"]] = attributes.get("startup_mode")
print("services sent:", len(points), "start modes:", dict(collections.Counter(modes.values())))
print("states seen:", dict(collections.Counter(value for series in points.values() for _, value in series)))
stopped = {name: sorted({v for _, v in series}) for name, series in points.items() if modes[name] == "auto_start" and any(v != 4 for _, v in series)}
print("auto_start and not always running:", json.dumps(stopped, sort_keys=True))
start = min(t for series in points.values() for t, _ in series)
print("Spooler:", modes.get("Spooler"), [(t - start, v) for t, v in points.get("Spooler", [])])
