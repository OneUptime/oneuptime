# Telemetrie-Nutzung

Sehen Sie, wie viel Telemetrie jedes Projekt und jeder Dienst oder jede Ressource darin sendet: Protokolle, Metriken, Traces, Ausnahmen, Profile, Sitzungswiedergaben und Sicherheitsereignisse. Die Nutzung wird auf jeder OneUptime-Installation gezählt, mit oder ohne Abrechnung, sodass Sie finden, was Ihren Speicher füllt, ohne ClickHouse abzufragen.

:::cards
- [Wie die Nutzung gezählt wird](#wie-die-nutzung-gezählt-wird): Einmal am Tag, für jede Ressource und jedes Signal.
- [Die Nutzung eines Projekts ansehen](#die-nutzung-eines-projekts-ansehen): Projekteinstellungen → Telemetrie & APM → Nutzung.
- [Die Nutzung darstellen, während sie eintrifft](#die-nutzung-darstellen-während-sie-eintrifft): Alle 5 Minuten, als Metrik.
- [Die Nutzung aller Projekte ansehen](#die-nutzung-aller-projekte-ansehen): Das Admin Dashboard, für den Instanzadministrator.
- [Wie lange die Nutzung aufbewahrt wird](#wie-lange-die-nutzung-aufbewahrt-wird): 120 Tage, sofern Sie das nicht ändern.
:::

## Wie die Nutzung gezählt wird

Einmal am Tag, nachdem ein Tag in UTC zu Ende ist, zählt OneUptime, was jede Ressource jedes Projekts an diesem Tag gesendet hat, für jedes Signal, und bewahrt die Zählung als eine Zeile pro Ressource, Signal und Tag auf.

```mermaid title="Von der Telemetrie zu den Nutzungsseiten"
flowchart TB
    telemetry["Telemetrie kommt an<br/>und wird gespeichert"] --> count["Der UTC-Tag endet:<br/>er wird gezählt"]
    count --> rows["Eine Zeile pro Ressource,<br/>Signal und Tag"]
    rows --> project["Projekteinstellungen:<br/>Nutzung"]
    rows --> admin["Admin Dashboard:<br/>Telemetrie-Nutzung"]
    rows --> cleanup["Gelöscht nach<br/>120 Tagen"]
```

- **Ein Tag wird gezählt, sobald er vorbei ist.** Jeder Tag ist bis etwa 08:00 UTC am nächsten Tag gezählt, die heutige Nutzung erscheint also morgen. Ein Tag, der nicht gezählt werden konnte, wird eine Woche lang erneut versucht.
- **Die Größe ist die gespeicherte Größe.** Jedes Signal wird als die Größe der Zeilen gezählt, in denen es gespeichert ist, vor der Komprimierung. Sitzungswiedergaben werden als die Bytes gezählt, die die Rekorder hochgeladen haben.
- **Ausnahmen werden separat angezeigt.** Die aus Spans und Protokollen erfassten Ausnahmen haben eine eigene Summe, eine eigene Spalte und einen eigenen Teil des Diagramms, **Traces** zählt die Spans und **Protokolle** die Protokolleinträge. Eine eigene Zeile haben sie nicht: Jede Traces- oder Protokollzeile gibt an, wie viel davon Ausnahmen waren. Ein Tag, der gezählt wurde, bevor Ausnahmen separat angezeigt wurden, führt sie weiterhin unter **Traces**, wie bisher.
- **Profile enthalten ihre Samples.**
- **Die eigene Telemetrie von OneUptime wird nicht gezählt.** Messwerte von Monitoren, Warnungen, Vorfällen und SLOs, Messwerte von Data Observability und die Budgetmetriken der Sitzungswiedergabe schreibt OneUptime selbst.
- **In OneUptime Cloud wird Telemetrie nach diesen Zeilen abgerechnet.** Auf einer Installation ohne Abrechnung wird die Nutzung kostenlos gezählt, und es wird nichts dafür berechnet, auch wenn die Abrechnung später eingeschaltet wird.
- **Ausnahmen werden mit dem abgerechnet, worin sie gefunden wurden.** In OneUptime Cloud wird eine in einem Span gefundene Ausnahme mit **Traces** abgerechnet und eine in einem Protokolleintrag gefundene mit **Protokolle**. Protokolle und Traces kosten pro GB dasselbe, daher wird jede Ausnahme einmal und zum selben Preis abgerechnet, und einem Projekt, das nur Protokolle sendet, werden nie Traces berechnet. Ein Tag, der gezählt wurde, bevor in Protokollen gefundene Ausnahmen zu **Protokolle** wechselten, führt sie weiterhin unter **Traces**.
- **Ein Budget zählt dieselben Bytes, noch am selben Tag.** Ein [Ingestion-Budget](/docs/telemetry/ingestion-budgets) zählt Telemetrie mit der Größe, in der sie gespeichert wird, sobald sie gespeichert ist, und kann daher die Telemetrie eines Tages noch am selben Tag stoppen. Solange eines festgelegt ist, öffnet diese Seite mit den heutigen Budgets. Ausnahmen haben kein eigenes Budget, sondern zählen zum Budget der Traces oder Protokolle, in denen sie eintreffen.

## Bevor Sie beginnen

- **Eine Rolle, die die Telemetrie des Projekts lesen darf.** Projektinhaber, Projektadministrator, Projektmitglied, Betrachter, Telemetrie-Administrator, Telemetrie-Mitglied oder Telemetrie-Betrachter, oder eine der Abrechnungsrollen. Die Rolle muss das ganze Projekt umfassen: Eine, die auf einige Labels beschränkt ist, zeigt keine Nutzung.
- **Telemetrie im Projekt.** Gezählt wird die Telemetrie, die die [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys) des Projekts senden.

## Die Nutzung eines Projekts ansehen

:::steps
### Nutzung öffnen

Gehen Sie zu **Projekteinstellungen → Telemetrie & APM → Nutzung**. **Telemetrie & APM** ist im Seitenmenü anfangs eingeklappt: Klicken Sie darauf, um es zu öffnen.

### Einen Zeitraum wählen

Die Seite öffnet mit **Letzte 30 Tage**. Wählen Sie **Letzte 7 Tage** oder **Letzte 90 Tage** im Feld oben rechts auf der Karte **Telemetrie-Nutzung**. Ein Zeitraum endet mit gestern, dem neuesten Tag, der gezählt wurde.

### Finden, was gewachsen ist

Die Karte **Nutzung nach Ressource** listet jeden Dienst und jede Ressource, die im Zeitraum etwas gesendet hat, die größten zuerst. Klicken Sie auf den Titel einer Spalte, um danach zu sortieren, und auf den Namen einer Ressource, um ihre Seite zu öffnen.
:::

Die Seite hat drei Karten:

| Karte | Was sie zeigt |
| --- | --- |
| **Telemetrie-Nutzung** | Den Wert **Gesamt** des Zeitraums, eine Summe für jedes Signal und ein Diagramm jedes Tages mit seinen Signalen gestapelt. |
| **Nutzung nach Ressource** | Jede **Ressource** mit ihrer Art, eine Spalte für jedes Signal, **Gesamt** und unter **Aufbewahrung**, wie lange ihre Telemetrie aufbewahrt wird. |
| **Telemetrie-Nutzungsverlauf** | Eine Zeile pro Produkt, Ressource und Tag, mit Filtern für **Produkt**, **Tag** und **Dienst**. Eine Zeile für **Traces** enthält die Spans und die darin gefundenen Ausnahmen, eine Zeile für **Protokolle** die Protokolleinträge und die darin gefundenen Ausnahmen, so wie sie abgerechnet werden. Jede gibt unter **Aufgenommene Daten (in GB)** an, wie viel davon Ausnahmen waren. |

Telemetrie, die keinen Dienst genannt hat, wird als **Unbekannter Dienst** aufgeführt. Eine Ressource, die inzwischen gelöscht wurde oder deren Art Ihre Rolle nicht liest, wird mit ihrer Art und dem Anfang ihrer ID aufgeführt.

## Wer was sieht

| Rolle | Sieht |
| --- | --- |
| Projektinhaber, Projektadministrator, Abrechnungs-Administrator, Abrechnungs-Mitglied, Abrechnungs-Betrachter, Manage Billing | Wie viel jede Ressource gesendet hat und wie lange das aufbewahrt wird, und in OneUptime Cloud, was es gekostet hat |
| Projektmitglied, Betrachter, Telemetrie-Administrator, Telemetrie-Mitglied, Telemetrie-Betrachter | Wie viel jede Ressource gesendet hat und wie lange das aufbewahrt wird |

Was die Nutzung gekostet hat, wird nur in OneUptime Cloud angezeigt: Eine Installation ohne Abrechnung berechnet nichts dafür. Die Preise finden Sie unter [Abrechnung & Nutzung](/docs/configuration/billing#nutzungsverlauf).

## Die Nutzung darstellen, während sie eintrifft

Die Nutzungszeilen kommen erst am nächsten Tag. Um innerhalb von Minuten in einem Diagramm zu sehen, was jeder Dienst sendet, und gewarnt zu werden, wenn er mehr sendet, kann ein Projektinhaber oder Projektadministrator die Nutzung des Projekts als Metrik veröffentlichen:

:::steps
### Einschalten

Gehen Sie zu **Projekteinstellungen → Telemetrie & APM → Nutzung**, öffnen Sie **Weitere Einstellungen** am Ende der Seite, und schalten Sie auf der Karte **Nutzung als Metriken** die Option **Nutzung als Metriken veröffentlichen** ein. Sie wird gespeichert, sobald Sie sie umschalten.

### Als Diagramm darstellen

Alle 5 Minuten schreibt OneUptime, was jeder Dienst und jede Ressource in diesen 5 Minuten von jedem Signal gesendet hat, als Metrik `oneuptime.telemetry.usage.bytes`, in Bytes (`By`). Stellen Sie ihre Summe im [Metrik-Explorer](/docs/telemetry/metrics-explorer) dar, oder lassen Sie sich mit einem [Metriken-Monitor](/docs/monitor/metrics-monitor) warnen.
:::

Jeder Punkt trägt diese Attribute:

| Attribut | Wert |
| --- | --- |
| `projectId` | Die ID des Projekts. |
| `signal` | `logs`, `traces`, `metrics` oder `profiles`. |
| `resourceType` | Die Art der Ressource: `OpenTelemetry` für einen Dienst, `Host` für einen Host und so weiter. |
| `resourceId` | Die ID des Dienstes oder der Ressource. |
| `resourceName` | Ihr Name, als der Punkt geschrieben wurde. |

- **Gezählt wird, was gespeichert wird.** Jeder Punkt ist die Größe der Zeilen, in denen die Telemetrie der Ressource gespeichert wurde, so wie Ingestion-Budgets und die Nutzungszeilen sie zählen.
- **Was gezählt wird.** Gezählt werden die Protokolle, Traces, Metriken und Profile, die über OTLP gesendet werden, und ebenso die Protokolle von Fluent Bit, Fluentd oder Syslog, einschließlich des Syslogs, das Netzwerkgeräte an eine Sonde senden. Sicherheitsereignisse und Sitzungswiedergaben nicht.
- **Jeder Punkt gehört seiner Ressource.** Wer die Telemetrie eines Dienstes oder einer Ressource lesen darf, liest ihre Punkte: Eine auf einige Beschriftungen beschränkte Rolle sieht nur deren Punkte.
- **Sie kosten nichts.** Diese Punkte werden auf kein Budget angerechnet und nicht als Nutzung gezählt, und sie werden so lange aufbewahrt wie Monitor-Metriken: 30 Tage, sofern der Instanzadministrator das nicht ändert. Metriknamen, die mit `oneuptime.telemetry.usage.` beginnen, sind ihnen vorbehalten: Metriken, die Ihre Anwendungen unter einem solchen Namen senden, werden verworfen.
- **Standardmäßig aus.** Solange die Option aus ist, wird nichts geschrieben, und bereits geschriebene Punkte bleiben, bis sie ablaufen.

## Die Nutzung aller Projekte ansehen

Auf einer selbst gehosteten Installation sieht der Instanzadministrator die Nutzung aller Projekte im Admin Dashboard:

:::steps
### Telemetrie-Nutzung öffnen

Öffnen Sie im Admin Dashboard das Menü und klicken Sie auf **Telemetrie-Nutzung**. Die Liste zeigt jedes Projekt, das im Zeitraum etwas gesendet hat, die größten zuerst, mit einer Spalte für jedes Signal und **Gesamt**.

### Die größten Projekte finden

Wählen Sie oben rechts auf der Karte einen Zeitraum und klicken Sie auf den Titel einer Spalte, um danach zu sortieren: **Gesamt**, ein Signal oder **Projekt** für den Namen.

### Ein Projekt öffnen

Klicken Sie auf den Namen eines Projekts. Seine Seite **Telemetrie-Nutzung**, unter **Projekte** im Admin Dashboard, zeigt seine Nutzung nach Tag, Signal und Ressource, so wie seine Mitglieder sie sehen.
:::

## Wie lange die Nutzung aufbewahrt wird

Die Nutzung wird 120 Tage aufbewahrt, sofern Sie das nicht ändern, mit oder ohne Abrechnung. So lange werden die Nutzungszählungen aufbewahrt, nicht die Telemetrie selbst: Dafür siehe [Datenaufbewahrung](/docs/telemetry/data-retention).

:::steps
### Datenaufbewahrung öffnen

Gehen Sie im Admin Dashboard zu **Einstellungen → Server → Datenaufbewahrung**.

### Die Anzahl der Tage festlegen

Klicken Sie auf der Karte **Aufbewahrung der Telemetrie-Nutzung** auf **Aufbewahrung der Telemetrie-Nutzung bearbeiten**, geben Sie **Aufbewahrung der Telemetrie-Nutzung (Tage)** von 30 bis 1095 ein und klicken Sie auf **Änderungen speichern**. Lassen Sie das Feld für 120 Tage leer.
:::

Ältere Nutzung wird einmal am Tag gelöscht. Die Aufbewahrung ist nie kürzer als 30 Tage: Ein gezählter Tag wird nie gelöscht und dann noch einmal gezählt.

## Die Nutzung über die API lesen

`GET /api/telemetry-usage/project` antwortet mit der Nutzung eines Projekts über einen Zeitraum von UTC-Tagen, so wie die Seite sie zeigt. Rufen Sie es mit einem [API-Schlüssel](/docs/permissions/index#api-schlüssel) auf, der eine der Rollen oben hat:

```bash
curl 'https://oneuptime.com/api/telemetry-usage/project?startDay=2026-10-01&endDay=2026-10-31' \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

`startDay` und `endDay` sind Tage im Format `YYYY-MM-DD`, beide eingeschlossen, und ein Zeitraum kann bis zu 1095 Tage lang sein. Die Antwort enthält die Summen, jeden Tag nach Signal und jede Ressource nach Signal, in GB, mit den Kosten nur dort, wo die Abrechnung aktiv ist und der Schlüssel die Abrechnung liest. Ausnahmen stehen unter `Exceptions`, getrennt von `Traces` und `Logs`, und bei einem Tag, der gezählt wurde, bevor Ausnahmen separat angezeigt wurden, sind sie in `Traces` enthalten.

## Fehlerbehebung

:::details Die Seite Nutzung zeigt „Noch keine Telemetrie-Nutzung“
Ein Tag wird gezählt, sobald er in UTC zu Ende ist, bis etwa 08:00 UTC am nächsten Tag: Ein Projekt, das heute zu senden begonnen hat, zeigt seinen ersten Tag morgen. Prüfen Sie, ob das Projekt in den Explorern Telemetrie empfängt.
:::

:::details Die Zahlen sind größer als meine ClickHouse-Festplatte
Die Nutzung ist die Größe der Zeilen vor der Komprimierung. ClickHouse komprimiert, was es speichert, sodass der belegte Speicherplatz um ein Mehrfaches kleiner ist.
:::

:::details Eine Ressource wird mit ihrer Art und einer ID aufgeführt
Die Ressource wurde gelöscht, nachdem sie die Telemetrie gesendet hat, oder Ihre Rolle liest diese Art von Ressource nicht. Ihre Nutzung wird trotzdem gezählt.
:::

:::details Traces sind an dem Tag gesunken, an dem Ausnahmen erschienen sind
Ausnahmen wurden früher in **Traces** mitgezählt. Ab dem ersten Tag, an dem Ausnahmen getrennt gezählt wurden, zählt **Traces** die Spans und **Ausnahmen** die Ausnahmen. Zusammen ergeben sie, was **Traces** vorher war, und das, wofür Traces abgerechnet werden.
:::

:::details Protokolle kosten ab einem Tag mehr und Traces weniger
In Protokolleinträgen gefundene Ausnahmen wurden früher mit **Traces** abgerechnet. Ab dem ersten Tag, der nach der Änderung gezählt wurde, werden sie mit **Protokolle** abgerechnet, dem Produkt, das sie gefunden hat. Protokolle und Traces kosten pro GB dasselbe, daher kosten beide zusammen so viel wie vorher.
:::

## Nächste Schritte

:::cards
- [Drop-Filter & Scrub-Regeln](/docs/telemetry/drop-filters-and-scrub-rules): Die Telemetrie, die Sie nicht brauchen, gar nicht erst speichern.
- [Datenaufbewahrung](/docs/telemetry/data-retention): Telemetrie so lange aufbewahren, wie Sie sie brauchen, und nicht länger.
- [Abrechnung & Nutzung](/docs/configuration/billing): Was Telemetrie in OneUptime Cloud kostet.
- [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys): Telemetrie in Ihr Projekt senden.
- [Ingestion-Budgets](/docs/telemetry/ingestion-budgets): Begrenzen, wie viel ein Projekt von jedem Signal an einem Tag sendet.
:::
