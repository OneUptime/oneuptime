# Metriken mit PromQL abfragen

PromQL ist die Abfragesprache von Prometheus, und die meisten, die Metriken in Diagrammen darstellen, kennen sie bereits. OneUptime liest die Metriken Ihres Projekts damit: im Tab **PromQL** der Seite Metriken und über eine Prometheus-kompatible API, die Grafana oder jedes andere Tool mit einer Prometheus-Datenquelle ansprechen kann.

:::cards
- [Eine Abfrage schreiben](#eine-abfrage-schreiben): PromQL auf der Seite Metriken ausführen und ein Diagramm oder eine Tabelle sehen.
- [Wie Metriken benannt werden](#wie-metriken-benannt-werden): Wie OpenTelemetry-Namen und -Attribute in PromQL lauten.
- [Grafana verbinden](#grafana-verbinden): OneUptime als Prometheus-Datenquelle hinzufügen.
- [Grenzen](#grenzen): Was eine Abfrage lesen darf, und wie lange.
:::

## So funktioniert es

Der Tab PromQL und Grafana fragen dieselbe API ab. OneUptime prüft, ob der Aufrufer die Metriken des Projekts lesen darf, liest nur die Dienste, die er lesen darf, und wertet die Abfrage so aus, wie Prometheus es tut.

```mermaid title="Von einer PromQL-Abfrage zu Ihren Metriken und zurück"
flowchart TB
    T["Der Tab PromQL,<br/>Grafana oder curl"] --> A["/api/prometheus:<br/>prüft, wer fragt"]
    A --> E["Wertet die Abfrage aus,<br/>wie Prometheus es tut"]
    E --> M["Liest die Metriken des<br/>Projekts, nur Dienste, die<br/>der Aufrufer lesen darf"]
    M --> R["Antwortet im<br/>Prometheus-Format"]
```

## Bevor Sie beginnen

- **Eintreffende Metriken.** Senden Sie sie mit [OpenTelemetry](/docs/telemetry/open-telemetry) oder von einem Agenten wie dem [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector).
- **Eine Rolle, die Metriken lesen darf.** Projektinhaber, Projektadministrator, Projektmitglied, Betrachter, Telemetrie-Administrator, Telemetrie-Mitglied oder Telemetrie-Betrachter, oder eine eigene Rolle mit der Berechtigung Read Metrics. Eine Rolle, die auf einige Dienste beschränkt ist, liest nur deren Metriken.
- **Für Grafana oder ein Skript: ein API-Schlüssel des Projekts** mit einer dieser Rollen oder der Berechtigung Read Metrics. Siehe [Einen API-Schlüssel erstellen](/docs/api-reference/api-reference#einen-api-schlüssel-erstellen). In OneUptime Cloud brauchen API-Schlüssel den Tarif **Growth**.

## Eine Abfrage schreiben

:::steps
### PromQL öffnen

Öffnen Sie **Metriken** und klicken Sie auf den Tab **PromQL**.

### Die Abfrage schreiben

Geben Sie sie im Editor ein, wählen Sie unter **Beispiele** ein Beispiel, oder beginnen Sie mit **Metriknamen einfügen**, das die Metriken Ihres Projekts so auflistet, wie PromQL sie benennt.

### Ausführen

Klicken Sie auf **Abfrage ausführen** oder drücken Sie Strg+Enter (⌘+Enter auf einem Mac). **Diagramm** zeichnet die Abfrage über den Zeitraum; **Tabelle** zeigt den Wert jeder Reihe am Ende des Zeitraums.
:::

Ein paar Abfragen für den Anfang:

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

Bei einer Abfrage, die nicht läuft, zeigt der Editor, was schiefgegangen ist und wo: `rate(http_requests_total)` meldet zum Beispiel, dass die Funktion einen Bereich wie `[5m]` braucht.

## Wenn eine Abfrage nichts findet

Prometheus antwortet auf einen falsch geschriebenen Metriknamen genauso wie auf eine ruhige Stunde: mit nichts. OneUptime sagt, was von beidem zutrifft. Der Grund steht unter der Abfrage im Tab **PromQL**, in den Einstellungen eines [Dashboard-Widgets](/docs/dashboards/data-sources) und in einer [Metriken-Überwachung](/docs/monitor/metrics-monitor), und im Widget selbst unter der Zeile, die sagt, dass es keine Daten gibt.

| Meldung | Was zu tun ist |
| --- | --- |
| Es gibt keine Metrik namens `http_requsts_total`. Meinten Sie `http_requests_total`? | Klicken Sie auf den vorgeschlagenen Namen, und er ersetzt Ihren in der Abfrage. Wird keiner vorgeschlagen, prüfen Sie, ob die Metrik gesendet wird. |
| `http_requests_total` hat kein Label `staus_code`. Diese Metrik hat `status_code`, `method`. | Verwenden Sie ein Label, das die Metrik hat. Die ähnlichsten stehen zuerst. |
| `http_requests_total` hat in diesem Zeitraum Daten, aber keine mit `method="PUT"`. | Prüfen Sie den Wert: Die Metrik hat das Label, aber nie mit diesem Wert. |
| `http_requests_total` existiert, hat aber in diesem Zeitraum keine Daten. | Sehen Sie sich einen längeren Zeitraum an, oder prüfen Sie, was die Metrik sendet. |
| `rate()` braucht mindestens zwei Datenpunkte in seinem Bereich, und `http_requests_total` hat in `[1m]` weniger. Versuchen Sie es mit `[5m]`. | Verwenden Sie den längeren Bereich. OpenTelemetry sendet eine Metrik einmal pro Minute, sofern nichts anderes eingestellt ist; `[1m]` enthält deshalb oft nur einen einzigen Punkt. |
| `histogram_quantile()` braucht das Label `le`, und diese Abfrage lässt es weg. | Behalten Sie das Label, wenn Sie die Buckets aggregieren: `sum by (le) (...)`. |
| Die Metriken und Labels dieser Abfrage gibt es, aber in diesem Zeitraum liefert sie kein Ergebnis. | Die Namen stimmen. Sehen Sie sich den Rest der Abfrage an: Ein Vergleich wie `> 0.5` trifft vielleicht auf keine Reihe zu. |

- **Gesagt wird nur, was Sie lesen dürfen.** Eine Metrik eines Dienstes, den Sie nicht lesen dürfen, gibt es für Sie nicht.
- **Ein [öffentliches Dashboard](/docs/dashboards/sharing) sagt nur, dass es keine Daten gibt.** Welche Metriken und Labels Ihr Projekt hat, erfahren seine Besucher nicht.
- **Grafana zeigt den Grund nicht an.** Die API beantwortet ein leeres Ergebnis wie Prometheus. Führen Sie die Abfrage im Tab **PromQL** aus, um den Grund zu lesen.

## Wie Metriken benannt werden

OneUptime speichert Metriken im Stil von OpenTelemetry. PromQL liest sie mit den Namen, die ihnen die in Prometheus eingebaute OpenTelemetry-Unterstützung gibt, sodass eine für Prometheus geschriebene Abfrage hier funktioniert:

| In OneUptime | In PromQL |
| --- | --- |
| Ein Gauge `system.cpu.utilization`, in `1` | `system_cpu_utilization_ratio` oder `system_cpu_utilization` |
| Ein Gauge `system.memory.usage`, in `By` | `system_memory_usage_bytes` oder `system_memory_usage` |
| Ein Zähler `http.requests` | `http_requests_total` oder `http_requests` |
| Ein Histogramm `http.server.request.duration`, in `s` | `http_server_request_duration_seconds_bucket` (mit `le`), `_count` und `_sum`, oder dieselben ohne `_seconds` |
| Eine Summary `rpc.latency` | `rpc_latency` (mit `quantile`), `_count` und `_sum` |
| Ein Attribut `http.route` | Das Label `http_route` |
| Ein Ressourcenattribut `service.name` | Das Label `resource_service_name` und `job` |
| Ein Ressourcenattribut `service.instance.id` | Das Label `resource_service_instance_id` und `instance` |

- **Punkte und Bindestriche werden zu Unterstrichen**, in Metrik- wie in Label-Namen. Um den Namen einer Metrik oder eines Labels genau so zu schreiben, wie er gespeichert ist, setzen Sie ihn in Anführungszeichen, wie Prometheus 3 es tut: `{"http.requests", "http.route"="/checkout"}`.
- **Die Einheit gehört zum Namen**, so wie Prometheus 3 und der OpenTelemetry Collector sie schreiben: `s` fügt `_seconds` an, `By` `_bytes`, `By/s` `_bytes_per_second` und `%` `_percent`; ein Gauge in `1` endet auf `_ratio` und ein Zähler auf `_total`, und eine Einheit in geschweiften Klammern wie `{request}` fügt nichts an. Der Name ohne seine Einheit findet die Metrik ebenfalls, und **Metriknamen einfügen** listet jede Metrik mit ihr auf.
- **Delta-Zähler werden aufaddiert**, ab dem Beginn des Zeitraums der Abfrage, sodass `rate()` und `increase()` sie wie jeden anderen Zähler lesen.
- **Exponentielle Histogramme** haben `_count` und `_sum`, aber keine Buckets.
- **Eine Reihe endet dort, wo sie als veraltet markiert wird**, wie in Prometheus. Sendet der Prometheus-Receiver eines Collectors einen Staleness-Marker, weil ein Scrape fehlschlug oder die Reihe verschwunden ist, findet ein Selektor von diesem Moment an nichts mehr von der Reihe, bis zu ihrem nächsten Sample. Ihr letzter Wert gilt nicht für die fünf Minuten, die ein Selektor zurückschaut. Bereiche, `rate()` und die `_over_time`-Funktionen lesen nur die Samples.

## Grafana verbinden

:::steps
### Einen API-Schlüssel erstellen

Öffnen Sie in OneUptime **Projekteinstellungen → Erweitert → API-Schlüssel** und klicken Sie auf **API-Schlüssel erstellen**. Geben Sie dem Schlüssel eine Rolle, die Telemetrie lesen darf, oder die Berechtigung Read Metrics.

### Eine Prometheus-Datenquelle hinzufügen

Öffnen Sie in Grafana **Connections → Data sources → Add data source** und wählen Sie **Prometheus**.

### Die Server-URL eingeben

Setzen Sie **Prometheus server URL** auf Ihre OneUptime-Adresse, gefolgt von `/api/prometheus`. In OneUptime Cloud ist das `https://oneuptime.com/api/prometheus`. Der Tab **PromQL** zeigt die Adresse Ihres eigenen Servers, mit einer Schaltfläche zum Kopieren.

### Den API-Schlüssel senden

Fügen Sie unter **HTTP headers** den Header `Authorization` hinzu, mit dem Wert `Bearer`, gefolgt von einem Leerzeichen und Ihrem API-Schlüssel. Basic-Authentifizierung funktioniert auch: ein beliebiger Benutzername, mit dem API-Schlüssel als Passwort.

### Scrape-Intervall einstellen

Stellen Sie unter **Interval behavior** bei **Scrape interval** ein, wie oft Ihre Metriken gesendet werden: `60s` bei den SDKs von OpenTelemetry, sofern Sie nichts anderes eingestellt haben. Grafana geht von 15 Sekunden aus. Dort ist `$__rate_interval` deshalb eine Minute lang, und `rate()` findet darin zu wenige Punkte einer Metrik, die einmal pro Minute gesendet wird.

### Speichern und testen

Klicken Sie auf **Save & test**. Grafana führt eine Abfrage aus und meldet, dass die Datenquelle funktioniert.
:::

Jeder andere Prometheus-Client funktioniert genauso. Mit curl:

```bash title="Die Prometheus-API von OneUptime abfragen"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## Die API

Die API beantwortet die Routen der Prometheus-HTTP-API, mit `GET` oder `POST`, unter `/api/prometheus`:

| Route | Was sie beantwortet |
| --- | --- |
| `/api/v1/query` | Eine Abfrage zu einem Zeitpunkt (`time`, standardmäßig jetzt). |
| `/api/v1/query_range` | Eine Abfrage bei jedem `step` von `start` bis `end`. |
| `/api/v1/series` | Die Reihen, die `match[]` auswählt. |
| `/api/v1/labels` | Label-Namen, der Reihen, die `match[]` auswählt, oder aller Metriken. |
| `/api/v1/label/<name>/values` | Die Werte eines Labels. `__name__` listet die Metriknamen. |
| `/api/v1/metadata` | Typ, Hilfetext und Einheit jeder Metrik. |

Zeitpunkte sind Unix-Sekunden oder RFC 3339, Zeitspannen sind Sekunden oder eine Dauer wie `15s`, und die Antworten haben das Format von Prometheus. `/api/v1/status/buildinfo` antwortet wie ein Prometheus-3-Server; Regeln und Warnungen sind leer, weil OneUptime mit [Monitoren](/docs/monitor/metrics-monitor) warnt.

Antworten werden einige Sekunden lang aufbewahrt. Eine Abfrage, deren Zeitpunkt jetzt ist oder deren Bereich jetzt endet, wird höchstens alle 15 Sekunden einmal ausgewertet und mit allen geteilt, die sie stellen und dieselben Dienste lesen dürfen; ein Bereich von mehr als einer Stunde wird höchstens alle 30 Sekunden ausgewertet, einer von mehr als einem Tag alle 45 und einer von einer Woche oder mehr alle 60. So teilen sich die Betrachter eines Dashboards eine Antwort, und deren neuester Punkt kann so viele Sekunden alt sein. Eine Abfrage eines früheren Zeitpunkts oder Bereichs antwortet für genau den Zeitpunkt, nach dem sie fragt. Eine Abfrage, die mit einer aufbewahrten Antwort beantwortet wird, zählt zu den 12.000 Anfragen pro Minute, nicht aber zu den 1.200.

## Was PromQL abdeckt

- **Selektoren** mit jedem Matcher (`=`, `!=`, `=~`, `!~`), Bereiche, `offset`, `@` (mit `start()` und `end()`) und Unterabfragen.
- **Operatoren**: Arithmetik, Vergleiche (mit `bool`), `and`, `or`, `unless` sowie Vektorabgleich mit `on`, `ignoring`, `group_left` und `group_right`.
- **Aggregationen**: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile` und `count_values`, mit `by` oder `without`.
- **Funktionen**: `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, jede `*_over_time`-Funktion, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, die Mathematik- und Datumsfunktionen und mehr.

Die Funktionen für native Histogramme von Prometheus, etwa `histogram_count()`, sind nicht verfügbar: OneUptime speichert Histogramme mit Buckets; gelesen werden sie mit `histogram_quantile()` und über die Reihen `_count` und `_sum`.

## Grenzen

Jede Abfrage ist begrenzt, damit ein Dashboard mit vielen Panels OneUptime nicht überlasten kann:

| Grenze | Wert |
| --- | --- |
| Punkte in einer Reihe einer Bereichsabfrage | 11.000 |
| Samples, die eine Abfrage lesen und im Speicher halten darf | 5.000.000 |
| Metrikpunkte, die ein Selektor lesen darf | 1.000.000 |
| Metriken, Labels oder Werte, die eine Liste enthalten kann | 10.000 |
| Metrikpunkte, aus denen eine Liste von Labels oder Werten entsteht, die neuesten zuerst | 10.000.000 oder 2 GB |
| Zeit, die ein Lesevorgang dauern darf | 30 Sekunden |
| Zeit, die die Auswertung dauern darf | 30 Sekunden |
| Wie weit ein Selektor nach dem letzten Sample einer Reihe zurückschaut | 5 Minuten |
| Die Schrittweite einer Unterabfrage, wenn die Abfrage sie weglässt | 1 Minute |
| Anfragen, die ein Projekt pro Minute senden darf | 12.000 |
| Anfragen pro Minute, die nicht mit einer aufbewahrten Antwort beantwortet werden | 1.200 |

## Fehlerbehebung

:::details Grafana meldet, dass die Datenquelle nicht funktioniert
Prüfen Sie, ob die URL auf `/api/prometheus` endet und ob der Header `Authorization` `Bearer`, ein Leerzeichen und den API-Schlüssel enthält. Ein Schlüssel ohne Rolle, die Metriken lesen darf, wird abgelehnt: Geben Sie ihm eine unter **Projekteinstellungen → Erweitert → API-Schlüssel**.
:::

:::details Eine Metrik aus dem Explorer liefert nichts
Ihr PromQL-Name hat Unterstriche, wo der gespeicherte Name Punkte hat, und ein Histogramm wird über `_bucket`, `_count` oder `_sum` gelesen. **Metriknamen einfügen** im Tab PromQL listet jeden Namen so auf, wie PromQL ihn schreibt.
:::

:::details "The query reads more than 1,000,000 metric points"
Die Abfrage verlangt mehr, als ein Lesevorgang fassen darf. Fügen Sie Label-Matcher hinzu, verkürzen Sie den Zeitraum oder verwenden Sie eine größere Schrittweite.
:::

:::details "This project sent more queries this minute than OneUptime answers."
Die Dashboards, Grafana und Skripte des Projekts haben in dieser Minute zusammen mehr als 1.200 Anfragen gesendet, die nicht mit einer aufbewahrten Antwort beantwortet wurden, oder mehr als 12.000 insgesamt. Die Panels laden in der nächsten Minute wieder; aktualisieren Sie Dashboards seltener, um darunter zu bleiben.
:::

## Nächste Schritte

:::cards
- [Metrik-Explorer](/docs/telemetry/metrics-explorer): Metriken in Diagrammen darstellen, ohne eine Abfrage zu schreiben.
- [Metriken-Überwachung](/docs/monitor/metrics-monitor): Bei einer Metrik oder einem PromQL-Ausdruck warnen, mit einem Vorfall pro Reihe.
- [Externe Datenquellen](/docs/dashboards/data-sources): PromQL in Ihren Dashboards darstellen, über die Metriken dieses Projekts oder ein externes Prometheus.
- [LogQL](/docs/telemetry/logql): Logs mit LogQL abfragen, auch aus der Loki-Datenquelle von Grafana.
:::
