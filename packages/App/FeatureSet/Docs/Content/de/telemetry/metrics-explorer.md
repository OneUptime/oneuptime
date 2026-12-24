# Metrik-Explorer

Metriken sind die Zahlen, die Ihre Dienste und Ihre Infrastruktur über die Zeit melden: Anfragezahlen, Latenzen, CPU, Warteschlangentiefe. Der Metrik-Explorer listet jede Metrik, die Ihr Projekt empfängt, stellt jede davon in einem Diagramm dar, kombiniert sie mit Formeln und macht aus einem Diagramm einen Monitor oder ein Dashboard-Widget.

:::cards
- [Eine Metrik finden](#eine-metrik-finden): Die Liste der Metriknamen durchsuchen.
- [Eine Metrik darstellen](#eine-metrik-darstellen): Eine Abfrage aggregieren, filtern und gruppieren.
- [Abfragen mit einer Formel kombinieren](#abfragen-mit-einer-formel-kombinieren): Fehlerraten und andere Verhältnisse.
- [Das Dargestellte nutzen](#das-dargestellte-nutzen): Ein Monitor, ein Dashboard-Widget oder ein Link.
- [Metriken mit KI verbessern und fehlende ergänzen](#metriken-mit-ki-verbessern-und-fehlende-ergänzen): Pull Requests, die Ihre Metriken verbessern und die ergänzen, die einem Dienst fehlen.
:::

## Wie der Explorer funktioniert

Der Explorer hat zwei Ebenen. Der Tab **Betrachter** listet die Metriken, die Ihr Projekt empfängt. Klicken Sie auf eine, und der Metrik-Explorer öffnet sich mit einer Abfrage dafür: einer Metrik, der Art ihrer Aggregation und ihrer Filterung und Gruppierung. Jede Abfrage ist eine Variable, `a`, `b` und so weiter, die eine Formel verwenden kann.

```mermaid title="Von Metrikabfragen zu einem Diagramm, einem Monitor oder einem Dashboard"
flowchart TB
    a["Abfrage a: Anfragen,<br/>aggregiert mit Sum"] --> f["Formel:<br/>$b / $a * 100"]
    b["Abfrage b: Fehler,<br/>aggregiert mit Sum"] --> f
    f --> chart["Diagramm: Fehlerrate<br/>in Prozent"]
    chart --> monitor["Ein Metrik-Monitor"]
    chart --> dash["Ein Dashboard-Widget"]
```

Der Explorer hat sechs Tabs:

| Tab | Wofür er da ist |
| --- | --- |
| **Betrachter** | Die Liste der Metriken, jede mit einem kleinen Diagramm und ihrem letzten Wert. Er öffnet mit der letzten Stunde. |
| **Einblicke** | Welche Dienste Metriken melden, und wie viele. |
| **KI** | Die Probleme, die OneUptime in Ihren Metriken findet (zu viele Werte, Histogramm-Buckets, die nicht passen, fehlende Metriken), und was OneUptime AI dagegen getan hat. Siehe [Metriken mit KI verbessern und fehlende ergänzen](#metriken-mit-ki-verbessern-und-fehlende-ergänzen). |
| **PromQL** | Fragen Sie Ihre Metriken mit PromQL ab, der Abfragesprache von Prometheus, und verbinden Sie Grafana mit ihnen. Siehe [Metriken mit PromQL abfragen](/docs/telemetry/promql). |
| **Einrichtungsanleitung** | Wie Sie Metriken mit OpenTelemetry senden, mit einem Ihrer Ingestion-Schlüssel. |
| **Einstellungen** | **Pipeline-Regeln** und **Aufzeichnungsregeln**: was mit Metriken beim Eintreffen geschieht. |

## Bevor Sie beginnen

- **Eintreffende Metriken.** Senden Sie sie mit [OpenTelemetry](/docs/telemetry/open-telemetry) oder von einem Agenten wie dem [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector) oder dem [Kubernetes-Agenten](/docs/telemetry/kubernetes-agent). Bis die ersten Daten eintreffen, bietet diese Seite **Geführte Einrichtung** an, das Sie von Ihren ersten Protokollen, Metriken und Traces bis zu Warnungen dazu führt, neben **Ihre ersten Metriken senden**, der Einrichtungsanleitung allein.
- **Eine Rolle, die Telemetrie lesen darf.** Projektinhaber, Projektadministrator, Projektmitglied, Betrachter, Telemetrie-Administrator, Telemetrie-Mitglied oder Telemetrie-Betrachter, oder eine eigene Rolle mit der Berechtigung Read Metrics. Siehe [Telemetrie](/docs/permissions/index#telemetrie) dazu, welche Metriken sie liest.

## Eine Metrik finden

Öffnen Sie **Produkte → Observability → Metriken**. Der **Betrachter** listet jede Metrik, die Ihr Projekt empfangen hat, nach Namen, jede mit einem kleinen Diagramm des Zeitraums und ihrem letzten Wert.

- Suchen Sie Namen mit freien Wörtern oder `name:`, zum Beispiel findet `name:http.server` die Metrik `http.server.request.duration`. Siehe [Suchsyntax](/docs/telemetry/search-syntax#metriken).
- Filtern Sie in der Seitenleiste nach **Dienst**, um nur die Metriken eines Dienstes zu sehen. Klicken Sie stattdessen auf das Minuszeichen neben einem Dienst, um die Metriken auszublenden, die er meldet.
- Klicken Sie auf eine Metrik, um sie im Metrik-Explorer darzustellen.

## Eine Metrik darstellen

:::steps
### Die Metrik öffnen

Klicken Sie im **Betrachter** auf die Metrik. Der Explorer öffnet sich mit einer Abfrage, `a`, für den Zeitraum und die Filter der Liste.

### Die Aggregation wählen

Wählen Sie unter **Aggregieren nach**, wie die Werte jedes Punktes im Diagramm zusammengefasst werden: Avg, der Standard, Sum, Min, Max, Count oder ein Perzentil, P50, P75, P90, P95 oder P99. Ein Perzentil einer Histogramm-Metrik, etwa einer Anfragedauer, wird aus ihren Buckets berechnet.

### Filtern und gruppieren

Öffnen Sie **Filter & Gruppierung**. **Nach Attributen filtern** behält die Datenpunkte, deren Attribute passen, etwa eine bestimmte `http.route`, und **Gruppieren nach** zeichnet eine Linie pro Wert der gewählten Attribute, etwa eine Linie pro Host.

### Das Diagramm anpassen

Öffnen Sie **Anzeigeeinstellungen**, um den **Diagrammtyp** zu wählen (Linie, Fläche oder Balken), eine **Warnschwelle** und einen **Kritischer Schwellenwert** ins Diagramm einzuzeichnen oder **In Rate pro Sekunde umrechnen** einzuschalten.
:::

> [!TIP]
> Ein Zähler, der nur steigt, etwa `system.disk.io`, liest sich am besten als Rate. Schalten Sie **In Rate pro Sekunde umrechnen** ein, um zu zeigen, wie schnell er sich ändert, statt seiner laufenden Summe; der Explorer schlägt das vor, wenn er einen solchen Zähler erkennt.

Ein Histogramm, etwa eine Anfragedauer, wird nach dem gelesen, was in jedem Schritt des Diagramms gemessen wurde, auch wenn Ihr Dienst laufende Summen sendet, wie es OpenTelemetry-SDKs und Prometheus ohne andere Einstellung tun. Durchschnitt, Anzahl und Perzentile eines Schritts sind die seiner eigenen Anfragen, und ein Schritt ohne Anfrage hat weder Durchschnitt noch Perzentil. **Count** mit **In Rate pro Sekunde umrechnen** zeigt die Anfragen pro Sekunde. Eine laufende Summe enthält den niedrigsten und den höchsten Wert eines Schritts nicht, daher lesen **Min** und **Max** sie aus den Buckets, die sich in ihm gefüllt haben, so genau, wie die Buckets sind.

Jede Abfrage zeichnet ihr eigenes Diagramm. Um eine Abfrage in dasselbe Diagramm wie die vorherige zu zeichnen, schalten Sie in ihren **Anzeigeeinstellungen** **Mit vorheriger Abfrage überlagern** ein.

Ein überlagertes Diagramm liest seine linke Werteachse in der Einheit seiner ersten Abfrage und rechnet eine Abfrage in einer anderen Einheit derselben Art darin um, etwa Megabyte in einem Diagramm in Gigabyte. Eine Abfrage in einer Einheit anderer Art, etwa Bytes in einem Diagramm in Prozent, wird an einer zweiten Werteachse auf der rechten Seite des Diagramms gezeichnet, in ihrer eigenen Einheit, und die Legende unter dem Diagramm sagt, an welcher Achse jede Reihe gezeichnet wird. Nur eine dritte Art von Einheit passt auf keine der beiden Achsen: Sie wird auf einer eigenen Skala ohne Achse gezeichnet, und Diagramm und Schalter sagen das beide. Lesen Sie ihre Werte in der Legende und im Tooltip ab.

## Abfragen mit einer Formel kombinieren

:::steps
### Die Abfragen hinzufügen

Klicken Sie für jede benötigte Metrik auf **Metrik hinzufügen**. Die neuen Abfragen heißen `b`, `c` und so weiter.

### Eine Formel hinzufügen

Klicken Sie auf **Formel hinzufügen** und schreiben Sie die **Formel** mit den Variablen der Abfragen, den Operatoren `+`, `-`, `*`, `/`, `%` und `^` sowie Klammern. Für eine Fehlerrate in Prozent schreiben Sie `$b / $a * 100`.
:::

Eine Variable lässt sich mit oder ohne ihr `$` schreiben, in beliebiger Groß- und Kleinschreibung. Eine Formel, die eine nicht definierte Abfrage nennt, meldet das, statt etwas zu zeichnen.

Eine Abfrage, die zählt, was geschah, die Summe oder die Anzahl eines Zählers oder eines Histogramms, hat in einem Schritt, in dem nichts geschah, keinen Datenpunkt, also liest eine Formel sie dort als 0: `$b / $a * 100` zeichnet in einem Schritt ohne Fehlschlag 0. Ein Messwert, ein Durchschnitt oder ein Perzentil ohne Datenpunkt ist unbekannt, und die Formel lässt diesen Schritt aus. Sie lässt auch einen Schritt aus, in dem keine ihrer Abfragen einen Datenpunkt hat, und einen, der vor weniger als einer Minute endete und dessen letzte Datenpunkte noch unterwegs sein können.

Eine Reihe, die ein Collector als veraltet markiert hat, weil der Scrape fehlschlug oder die Reihe verschwunden ist, hat von diesem Moment an bis zu ihrem nächsten Wert keinen Datenpunkt. Ein Diagramm zeigt dort eine Lücke, nie eine 0, und ein Durchschnitt, ein Minimum oder eine Anzahl des Schritts liest nur die echten Werte.

## Rund um ein Diagramm erkunden

Die Schaltflächen über den Diagrammen arbeiten mit dem Zeitraum, den Sie gerade sehen:

| Schaltfläche | Was sie tut |
| --- | --- |
| **Protokolle** | Öffnet den [Protokoll-Explorer](/docs/telemetry/logs-explorer) für diesen Zeitraum und Ihre Filter. |
| **Traces** | Öffnet den [Trace-Explorer](/docs/telemetry/traces-explorer) für diesen Zeitraum und Ihre Filter. |
| **Untersuchen** | Öffnet ein Seitenfenster mit den Protokollen, Traces und Ausnahmen dieses Zeitraums. |
| **Ereignisse** | Markiert die Vorfälle und Warnungen dieses Zeitraums in den Diagrammen. |
| **Vergleichen** | Zeichnet den vorherigen Zeitraum als gestrichelte Linie in jedes Diagramm, damit Sie sehen, was sich geändert hat. |

Ziehen Sie über ein Diagramm, um in einen Moment hineinzuzoomen, und doppelklicken Sie, um wieder herauszuzoomen: siehe [In einen Zeitraum zoomen](/docs/telemetry/charts-and-time-ranges).

## Das Dargestellte nutzen

- **Aktionen → Monitor aus dieser Ansicht erstellen** öffnet einen neuen Metrik-Monitor, in dem diese Abfragen und Formeln schon eingetragen sind. Siehe [Metriken-Überwachung](/docs/monitor/metrics-monitor).
- **Aktionen → Zum Dashboard hinzufügen** fügt das Diagramm einem Dashboard Ihrer Wahl hinzu. Dafür brauchen Sie die Berechtigung, dieses Dashboard zu bearbeiten.
- **Link kopieren** kopiert einen Link genau zu dieser Ansicht: Abfragen, Formeln und Zeitraum.
- **Gespeicherte Ansichten** behält die Ansicht unter einem Namen für alle im Projekt. Der **Betrachter** hat eigene gespeicherte Ansichten für seine Suche und seine Filter. Gespeicherte Ansichten funktionieren wie im [Protokoll-Explorer](/docs/telemetry/logs-explorer#eine-ansicht-speichern).

## Metrik-Einblicke

Der Tab **Einblicke** zählt die Metriken eines Zeitraums: **Aktive Metriken**, **Meldende Dienste** und den Durchschnitt pro Dienst. Er ordnet die Metriken Kategorien zu und listet die Dienste, die sie melden. Enthält ein Zeitraum zu viel, um auf einmal gezählt zu werden, beschreibt der Tab seinen neuesten Teil und gibt an, ab wann.

## Metriken mit KI verbessern und fehlende ergänzen

Jede Stunde durchsucht OneUptime die Metriken, die Ihre Dienste in der letzten Stunde gesendet haben, nach solchen, die zu viele Werte erfassen, nach Histogrammen, deren Buckets nicht passen, und nach ausgelasteten Diensten, die keine Metriken für ihre Anfragen senden. Seine Befunde legt es mit den Belegen als KI-Einblicke an. OneUptime AI untersucht dann jeden Befund und öffnet einen Pull Request, der ihn behebt, wenn das Beheben eingeschaltet ist. Nichts wird je zusammengeführt: Ihr Team prüft jeden Pull Request.

Jede Stunde liest OneUptime bis zu 10 der Metriken genau, für die Ihre Dienste mindestens 1.000 Datenpunkte gesendet haben, und legt vier Arten von Befunden an:

| Befund | Wann OneUptime ihn anlegt | Der Pull Request |
| --- | --- | --- |
| **Hohe Kardinalität** | Ein Attribut, das der Code an eine dieser Metriken hängt, hatte in der Stunde 1.000 oder mehr Werte, etwa Benutzer-IDs oder vollständige URLs, sodass jeder Wert eine eigene Reihe ist. Oder 50 oder mehr Metriknamen eines Dienstes sind ein Name mit jeweils einer anderen ID darin. | Erfasst den Wert nicht mehr an der Metrik oder nimmt die IDs aus ihren Namen. |
| **Falsche Histogramm-Buckets** | Eine dieser Metriken ist ein Histogramm, das 1.000 oder mehr Werte erfasst hat, und 90 % oder mehr davon fielen in seinen kleinsten Bucket oder über seinen größten, oder es hat keine Buckets, sodass sich seine Perzentile nicht unterscheiden lassen. | Gibt dem Histogramm Buckets, die zu seinen Werten passen, oder korrigiert seine Einheit. |
| **Fehlende Metriken** | Ein Dienst hat in der Stunde 1.000 oder mehr Spans gesendet und noch nie eine Metrik. | Ergänzt die Anzahl der Anfragen, die Fehler und die Dauer seiner meistgenutzten Vorgänge als Metriken. |
| **Fehlende Anfragemetriken** | Ein Dienst hat in der Stunde 1.000 oder mehr Spans und auch Metriken gesendet, aber noch nie eine Anfragemetrik für die HTTP-Anfragen, RPC-Aufrufe oder Nachrichten, die er verarbeitet, etwa `http.server.request.duration`. | Ergänzt diese Anfragemetriken mit der OpenTelemetry-Instrumentierung seines Frameworks. |

Haben mehr Metriken so viele Datenpunkte, geht es in den nächsten Stunden mit denen weiter, die am längsten nicht gelesen wurden, und eine noch nicht gelesene Metrik kommt zuerst. Metriken, deren Namen sich nur in einer ID unterscheiden, werden als eine gelesen. **Fehlende Metriken** und **Fehlende Anfragemetriken** werden jeweils für bis zu drei Dienste pro Stunde angelegt, und in den nächsten Stunden geht es mit den übrigen weiter.

Ein Befund speichert nie die Werte eines Attributs: nur den Namen des Attributs, wie viele Werte es hatte und wie sie aussehen.

### Einschalten

**Metriken → KI → Einstellungen** enthält zwei Schalter: **Metrikprobleme und fehlende Metriken finden**, für jedes Projekt standardmäßig eingeschaltet (schreibgeschützt; ändert keinen Code), und **Metriken verbessern und fehlende mit Pull Requests ergänzen**, ausgeschaltet, bis Sie ihn einschalten. Ist **KI aktivieren** aus, werden Probleme in Ihren Metriken weiterhin gefunden, aber OneUptime AI tut nichts damit. Um Pull Requests zu öffnen, braucht OneUptime AI ein in [Code](/docs/ai/ai-agent) verbundenes Repository: Die Seite sagt, was zuerst fehlt. Der Code eines Repositorys wird auf dem Runner geändert, den das Repository in Code auswählt.

OneUptime AI öffnet von sich aus höchstens 5 Pull Requests pro Tag (UTC), für alle Telemetrie, die es behebt, zusammen, einen pro Befund, und nie mehr, als ein Repository an offenen KI-Pull-Requests zulässt.

### KI-Regeln

Ohne Regel untersucht OneUptime AI jedes Problem in Ihren Metriken sofort und öffnet für jedes, das es beheben kann, einen Pull Request, solange das Beheben eingeschaltet ist. Die **KI-Regeln** unter **Weitere Einstellungen** schränken das in drei Schritten ein:

| Schritt | Was er entscheidet |
| --- | --- |
| **Übereinstimmung** | Welche Dienste: die ausgewählten, die mit bestimmten Labels oder die, deren Namen zu einem Muster passen. |
| **Untersuchen** | **Sofort** oder **Nur falls nach einer Wartezeit noch gefunden**: Ein Problem, das während der Wartezeit verschwindet, wird nicht untersucht. |
| **Behebung** | **Nicht beheben**, **Vor dem Beheben fragen** oder **Ohne Nachfrage beheben**. Wer zuerst fragt, überlässt den Pull Request einer Person: Der Befund bietet **Mit KI beheben** an. |

Unter **Weitere Felder** wählt eine Regel die Code-Repositories, die MCP-Server und den LLM-Anbieter, die OneUptime AI für sie verwenden darf. Ist nichts ausgewählt, darf es alle verwenden, und den Standard-LLM-Anbieter des Projekts. Ihr **KI-Kontext** enthält [Notizen zu dem, was sie erfasst](/docs/ai/ai-context#die-eigenen-notizen-einer-ki-regel), die OneUptime AI nach denen des Projekts liest.

### Sehen, was es getan hat

- **Metriken → KI → Einblicke** listet, was OneUptime gefunden hat, jeden Befund mit seinen Belegen und **In Metriken öffnen**, das seine Metrik für seinen Dienst aus der Stunde öffnet, in der er gefunden wurde. Ein Dienst ohne Metriken, oder ohne Metriken für seine Anfragen, bietet stattdessen **In Traces öffnen** an: die Spans, die seine Metriken messen würden.
- **Metriken → KI → Aktivität** listet jede Untersuchung und jeden Pull Request, das Neueste zuerst, jeweils mit ihrem Stand und dem, was jede Untersuchung gefunden hat. Ein Pull Request sagt, wie seine Aufgabe in Code jetzt steht: Eine Korrektur, die nach einem Fehlschlag mit Erneut versuchen noch einmal angefragt wurde, gilt nicht mehr als fehlgeschlagen und nennt den Pull Request, den sie geöffnet hat.
- In Code sagt die Aufgabe, dass OneUptime sie gestartet hat, mit einem Link zu ihrem Befund, und der Pull Request sagt, warum er geöffnet wurde.

### Anfragemetriken ohne Codeänderung aufzeichnen

Ein Befund **Fehlende Metriken** oder **Fehlende Anfragemetriken** bietet neben **Mit KI beheben** auch **Ohne Codeänderung** an: Der OpenTelemetry Collector, durch den Ihre Traces laufen, zeichnet die Anfragemetriken aus ihnen auf. **Collector-Schritt anzeigen** zeigt die Zeilen, die Sie ergänzen, `spanmetrics` als Exporter der Traces-Pipeline und als Receiver der Metriken-Pipeline:

```yaml title="otel-collector-config.yaml"
connectors:
  spanmetrics:
    histogram:
      unit: s
    aggregation_temporality: AGGREGATION_TEMPORALITY_DELTA

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp, spanmetrics]
    metrics:
      receivers: [otlp, spanmetrics]
      processors: [batch]
      exporters: [otlphttp]
```

Starten Sie den Collector neu. Jeder Dienst, dessen Traces durch ihn laufen, sendet dann `traces.span.metrics.calls` und `traces.span.metrics.duration` (in Sekunden) für jeden Vorgang, jede Span-Art und jeden Status, und OneUptime findet das Problem nicht mehr: Beheben Sie dann den Befund. Der Connector zählt jeden Span, den der Collector empfängt, auch solche, die ein Sampler später verwirft. Ein Dienst, der direkt an OneUptime sendet, braucht zuerst einen Collector vor sich: siehe [Über einen OpenTelemetry Collector senden](/docs/telemetry/open-telemetry#über-einen-opentelemetry-collector-senden).

## Was mit Metriken beim Eintreffen geschieht

**Metriken → Einstellungen → Pipeline-Regeln** ändert Metriken beim Eintreffen, bevor sie gespeichert werden. Regeln laufen in der Reihenfolge der Liste, die Sie durch Ziehen ändern; eine Regel für einen Dienst läuft vor den Regeln für alle Dienste.

| Regeltyp | Was er tut |
| --- | --- |
| Filter (Zulassungsliste) | Behält nur die passenden Datenpunkte und verwirft den Rest. |
| Verwerfen | Verwirft die passenden Datenpunkte. |
| Metrik umbenennen | Benennt die Metrik um. |
| Attribut umbenennen | Benennt den Schlüssel eines Attributs auf passenden Datenpunkten um. |
| Attribut hinzufügen | Fügt passenden Datenpunkten ein Attribut hinzu. |
| Attribut entfernen | Entfernt ein Attribut, etwa eines mit zu vielen Werten, um nützlich zu sein. |
| Attribut schwärzen | Ersetzt den Wert eines Attributs durch einen Platzhalter. |
| Stichprobe | Behält einen Prozentsatz der passenden Datenpunkte. |

Eine Regel wirkt auf jeden Datenpunkt oder nur auf die, auf die ihre Filter passen. Ein Filter vergleicht den Namen der Metrik oder ein Attribut mit einem Wert oder einem regulären Ausdruck, oder er fragt mit **Entspricht Mustertyp**, ob er eine E-Mail-Adresse, eine Kreditkartennummer, eine Sozialversicherungsnummer, eine Telefonnummer, eine IP-Adresse, eine Postleitzahl oder eine Koordinate enthält, so gefunden, wie eine Bereinigungsregel für Logs oder Traces mit diesem **Mustertyp** sie findet, unter dem Schlüssel des Attributs: Eine nationale Telefonnummer allein unter `user.phone` ist eine solche, und ebenso ein US-ZIP-Code allein unter `address.zip`. Ein Attribut, das eine Liste oder eine Map enthält, wird als der JSON-Text gelesen, als der es gespeichert ist, von **Entspricht Mustertyp** und von einem regulären Ausdruck, sodass eine als Zahl gesendete Telefonnummer in `[{"system": "phone", "value": 2012345678}]` eine solche ist. Die Regel **Attribut schwärzen**, die [Datensicherheit](/docs/data-security/telemetry) für eine IP-Adresse, eine E-Mail-Adresse, eine Kartennummer, eine Telefonnummer, eine Sozialversicherungsnummer, eine Postleitzahl oder einen genauen Standort in einem Attribut erstellt, verwendet ihn. Eine Regel vom Typ Verwerfen, Attribut entfernen oder Attribut schwärzen, die Daten verbirgt, gleicht ihren regulären Ausdruck außerdem mit einem Wert ab, der so gelesen wird, wie Datensicherheit ihn liest: mit dekodierten Prozent-Escapes, so, wie ein Formular den Query-String einer URL schreibt, mit einem Pluszeichen für jedes Leerzeichen, mit den als ASCII-Ziffern gelesenen Ziffern jeder Schrift, mit den als ASCII-Zeichen gelesenen Vorzeichen und Trennzeichen voller Breite einer Nummer und den anderen Strichen zwischen ihren Ziffern und mit den als ASCII-Zeichen gelesenen Buchstaben voller Breite. Die anderen Regeln gleichen den Wert so ab, wie er geschrieben ist.

**Metriken → Einstellungen → Aufzeichnungsregeln** berechnet jede Minute neue Metriken aus anderen Metriken. Siehe [Aufzeichnungsregeln für Protokolle](/docs/telemetry/log-recording-rules) dazu, wie Aufzeichnungsregeln funktionieren. Eine Regel liest ein Histogramm, ein exponentielles Histogramm oder eine Summary nach den einzelnen Messungen, wie ein Diagramm derselben Metrik: **Anzahl** gibt an, wie viele es waren, **Durchschnitt** ist ihre Summe geteilt durch ihre Anzahl, und **Minimum** und **Maximum** sind die kleinste und die größte von ihnen, soweit die Datenpunkte sie nennen. Eine über die API erstellte Regel kann auch ein Perzentil aufzeichnen, `P50`, `P75`, `P90`, `P95` oder `P99`, das aus den Buckets oder aus den Quantilen einer Summary berechnet wird.

## Fehlerbehebung

:::details Das Diagramm eines Zählers steigt nur
Es ist ein kumulativer Zähler. Schalten Sie in den **Anzeigeeinstellungen** der Abfrage **In Rate pro Sekunde umrechnen** ein.
:::

:::details Die Liste meldet, dass keine Metriken gefunden wurden
Leeren Sie zuerst Ihre Suche und Ihre Filter-Chips. Ist die Liste weiterhin leer, hat OneUptime noch keine Metriken erreicht: Vergleichen Sie Ihre Einrichtung mit der **Einrichtungsanleitung**.
:::

:::details Die Metriken eines Dienstes fehlen
Filtern Sie den **Betrachter** nach diesem **Dienst** und vergrößern Sie den Zeitraum. Fehlen sie weiterhin, schließt der Bereich Ihrer Rolle diesen Dienst womöglich aus: siehe [Telemetrie](/docs/permissions/index#telemetrie).
:::

## Nächste Schritte

:::cards
- [Metriken-Überwachung](/docs/monitor/metrics-monitor): Benachrichtigt werden, wenn eine Metrik einen Schwellenwert überschreitet.
- [Ein Dashboard erstellen](/docs/dashboards/authoring): Ihre Diagramme nebeneinander stellen.
- [Suchsyntax](/docs/telemetry/search-syntax): Jeder Filter, den das Suchfeld versteht.
:::
