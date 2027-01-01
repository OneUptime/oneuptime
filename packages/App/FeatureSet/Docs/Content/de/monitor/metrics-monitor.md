# Metriken-Überwachung

Ein Metriken-Monitor fragt die Metriken ab, die Ihre Anwendungen und Ihre Infrastruktur an OneUptime senden, verknüpft sie mit Formeln, wenn Sie ein Verhältnis oder eine Summe brauchen, und prüft das Ergebnis über einen gleitenden Zeitbereich gegen Ihre Kriterien. Nutzen Sie ihn für Anfrageraten, Fehlerquoten, Warteschlangentiefen, CPU, Speicher und Festplatten – jede numerische Reihe –, mit einer Warnung pro Host oder Container, wenn Sie ihn gruppieren.

:::cards
- [Den Monitor erstellen](#einen-metriken-monitor-erstellen): Abfragen, Formeln, ein Zeitbereich und Kriterien.
- [Wie er ausgewertet wird](#wie-er-ausgewertet-wird): Datenpunkte, Formeln und die Aggregation der Kriterien.
- [Ein Beispiel](#ein-beispiel-eine-wachsende-warteschlange): Dieselben Daten unter jeder Aggregation.
- [Warnungen pro Reihe](#warnungen-pro-reihe-group-by): Eine Warnung pro Host, Container oder Einhängepunkt.
:::

## So funktioniert es

```mermaid title="Von Metrikabfragen zu einem Status, jede Minute"
flowchart TB
    Src["Anwendungen und Hosts"] -->|OpenTelemetry| Store[("Metriken in OneUptime")]
    Store --> Query["Abfragen a, b<br/>ein Datenpunkt pro Intervall"]
    Query --> Formula["Formeln, etwa a / b * 100"]
    Formula --> Reduce["Aggregation des Kriteriums<br/>Durchschnitt, Maximum, Any Value"]
    Reduce --> Check{"Bedingung erfüllt?"}
    Check -->|Ja| Act["Status ändern,<br/>Warnung oder Vorfall"]
```

Jede Minute führt OneUptime jede Metrikabfrage des Monitors über seinen Zeitbereich aus. Eine Abfrage liefert einen Datenpunkt pro Zeitintervall, und Formeln verknüpfen die Abfragen Intervall für Intervall. Jedes Kriterium reduziert dann die Datenpunkte der Abfrage oder Formel, die es prüft – auf ihren Durchschnitt, ihr Maximum oder eine Prüfung jedes Punkts – und vergleicht das Ergebnis mit seinem Schwellenwert.

## Bevor Sie beginnen

- Ihre Anwendungen oder Ihre Infrastruktur senden Metriken über OpenTelemetry an OneUptime. Siehe [OpenTelemetry](/docs/telemetry/open-telemetry).
- Kennen Sie den Namen der Metrik und die Attribute, nach denen Sie filtern oder gruppieren wollen. Die Listen **Metrik** und **Gruppieren nach** bieten nur Namen und Attribute an, die OneUptime empfangen hat.

## Einen Metriken-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**. Oder bauen Sie im Metrik-Explorer das Diagramm, das Sie überwachen wollen, und klicken Sie auf **Monitor aus dieser Ansicht erstellen**: Der neue Monitor beginnt mit seinen Abfragen.

### Metrics wählen

Klicken Sie unter **Monitortyp** auf **Weitere Monitortypen** und wählen Sie **Metriken** unter **Telemetrie**, oder tippen Sie `metrics` in das Suchfeld. Geben Sie einen **Name** ein und klicken Sie dann auf **Weiter**.

### Die Metrikabfragen hinzufügen

Wählen Sie in **Zu überwachende Metrik** eine **Metrik** und wie sie per **Aggregieren nach** zusammengefasst wird. Öffnen Sie **Filter & Gruppierung**, um nach Attributen zu filtern oder nach einem davon zu **Gruppieren nach**. Klicken Sie auf **Metrik hinzufügen** für eine weitere Abfrage oder auf **Formel hinzufügen**, um sie zu verknüpfen. Das Diagramm unter den Abfragen zeigt die letzten Stunden mit dem Wert der Regel als rote Linie, sodass Sie die Werte sehen, die die Regel prüfen wird.

### Festlegen, wann alarmiert wird

Wählen Sie in **Wann alarmieren**, wie die Metrik **Gemessen als** wird, ein **Zeitfenster**, eine **Bedingung** und einen **Wert**. Hat der Schritt mehr als eine Abfrage oder Formel, wählen Sie auch die **Metrik**, die die Regel liest. Der Satz darunter gibt die Regel in einfachen Worten wieder.

### Wählen, was passiert

Wählen Sie in **Was passiert** **Warnung erstellen**, **Vorfall melden** oder **Beide**, und geben Sie ihr einen Titel und einen Schweregrad. Solange die Regel zutrifft, zeigt der Monitor den Status unter **Weitere Felder**; trifft sie nicht mehr zu, kehrt der Monitor zu seinem Standardstatus zurück, und die Warnung oder der Vorfall behebt sich selbst.

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. Der Monitor öffnet sich auf seiner Seite **Übersicht**, und seine erste Auswertung läuft innerhalb einer Minute. Die Karte oben auf der Seite zeigt, was der Monitor prüft, so wie er es liest, über die letzten drei Stunden: Der Wert jedes Kriteriums ist eine Linie über der Abfrage oder Formel, die es vergleicht, die Seite, auf der es alarmiert, ist schattiert, und die Statusänderungen des Monitors sowie die Vorfälle und Warnungen, die er eröffnet, sind auf der Zeitachse markiert, sodass Sie sehen, wie nah die Metrik an einer Alarmierung ist. Wählen Sie einen anderen Zeitraum, ziehen Sie über ein Diagramm, um hineinzuzoomen, oder ändern und ergänzen Sie Metriken direkt dort; ein Wert zu einer Summe oder Anzahl wird bei Zeiträumen gezeichnet, deren Punkte eine Minute lang sind, so wie der Monitor sie zählt.
:::

## Was er abfragt

### Metrikabfragen

| Feld | Was es tut | Standard |
| --- | --- | --- |
| **Metrik** | Die abzufragende Metrik. | Pflichtfeld |
| **Aggregieren nach** | Wie die Werte in jedem Zeitintervall zu einem Datenpunkt zusammengefasst werden: Durchschn., Summe, Min, Max, Anzahl oder ein Perzentil – P50, P75, P90, P95 oder P99. | Durchschn. |
| **Nach Attributen filtern** (unter **Filter & Gruppierung**) | Nur Reihen, deren Attribute zu diesen Bedingungen passen. | Kein Filter |
| **Gruppieren nach** (unter **Filter & Gruppierung**) | Eine Reihe pro eindeutigem Wert dieser Attribute – siehe [Warnungen pro Reihe](#warnungen-pro-reihe-group-by). | Eine Reihe |

Jede Abfrage und jede Formel erhält eine Variable – `a`, `b`, `c` und so weiter – in der Reihenfolge, in der Sie sie hinzufügen. Ein Kriterium nennt die Abfrage oder Formel, die es vergleicht, mit dieser Variablen und wird nicht gespeichert, wenn der Monitor keine mit diesem Namen hat. Ein Monitor, der gespeichert wurde, bevor OneUptime das prüfte, kann noch ein solches Kriterium haben: Es wird stattdessen nach der ersten Abfrage beurteilt, und die Seite des Monitors und das Protokoll seiner Prüfungen sagen das, bis Sie eine andere auswählen.

### Formeln

Eine Formel verknüpft Abfragevariablen mit `+`, `-`, `*`, `/`, `%`, `^` und Klammern, Intervall für Intervall. Sie können die Variablen mit oder ohne vorangestelltes `$` schreiben:

- `a / b * 100` – der Anteil von `b`, den `a` ausmacht, in Prozent
- `a + b` – zwei Metriken addiert
- `a - b` – der Unterschied zwischen ihnen

### Gleitendes Zeitfenster

Das **Zeitfenster** in **Wann alarmieren** legt fest, wie weit jede Auswertung zurückblickt: **Letzte 1 Minute**, **Letzte 5 Minuten**, **Letzte 10 Minuten**, **Letzte 15 Minuten**, **Letzte 30 Minuten**, **Letzte 1 Stunde**, **Letzte 2 Stunden**, **Letzte 3 Stunden**, **Letzte 6 Stunden**, **Letzte 12 Stunden**, **Letzte 24 Stunden**, **Letzte 2 Tage**, **Letzte 3 Tage**, **Letzte 7 Tage**, **Letzte 14 Tage**, **Letzte 30 Tage**, **Letzte 60 Tage**, **Letzte 90 Tage**, **Letzte 180 Tage** oder **Letzte 365 Tage**.

Je länger das Fenster, desto breiter jedes Zeitintervall, sodass ein Datenpunkt für mehr Zeit steht:

| Zeitfenster | Ein Datenpunkt pro |
| --- | --- |
| Letzte 1 Minute bis Letzte 3 Stunden | Minute |
| Letzte 6 Stunden, Letzte 12 Stunden | 5 Minuten |
| Letzte 24 Stunden | 15 Minuten |
| Letzte 2 Tage, Letzte 3 Tage | 30 Minuten |
| Letzte 7 Tage | Stunde |
| Letzte 14 Tage, Letzte 30 Tage | Tag |
| Letzte 60 Tage bis Letzte 180 Tage | Woche |
| Letzte 365 Tage | Monat |

## Wie er ausgewertet wird

- **Jede Minute.** Ein Metriken-Monitor wird nicht von Sonden geprüft, deshalb hat er kein Intervall zum Einstellen und keine Seite **Sonden & Intervall**.
- **Erst die Abfragen, dann die Formeln.** Jede Abfrage liefert mit ihrem **Aggregieren nach** einen Datenpunkt pro Zeitintervall des Zeitbereichs. Formeln werden für jedes Intervall aus den Datenpunkten der Abfragen berechnet. Eine Abfrage, die zählt, was geschah, die Summe oder die Anzahl eines Zählers oder eines Histogramms, zählt in einem Intervall ohne Datenpunkt 0, sobald das Intervall seit einer Minute vorbei ist, sodass ein Fehleranteil 0% beträgt, wo nichts fehlschlug. Ein Messwert, ein Durchschnitt oder ein Perzentil ohne Datenpunkt ist unbekannt, und die Formel lässt dieses Intervall aus.
- **Dann das Maß der Regel.** Die Regel reduziert die Datenpunkte ihrer Metrik auf das, was sie mit ihrem Wert vergleicht, wie **Gemessen als** sagt:

| Gemessen als | In den eigenen Kriterien | Die Bedingung wird geprüft gegen … |
| --- | --- | --- |
| Der Durchschnitt | Durchschnitt | den Durchschnitt der Datenpunkte |
| Die Summe | Summe | die Summe der Datenpunkte |
| Der höchste Wert | Maximum Value | den höchsten Datenpunkt |
| Der niedrigste Wert | Minimum Value | den niedrigsten Datenpunkt |
| Jeder Wert (das ganze Zeitfenster) | All Values | jeden Datenpunkt: Alle müssen die Bedingung erfüllen und den ganzen Zeitbereich abdecken |
| Irgendein Wert (zu irgendeinem Zeitpunkt) | Any Value | jeden Datenpunkt: Es genügt, wenn einer die Bedingung erfüllt |

- **Kriterien von oben nach unten.** Bei einem Monitor ohne Group By entscheidet das erste passende Kriterium; stellen Sie also das schwerwiegendste nach oben. Ein gruppierter Monitor prüft jedes Kriterium für jede Reihe – siehe [Die Auswertung der Kriterien unterscheidet sich](#die-auswertung-der-kriterien-unterscheidet-sich).
- **Keine Daten sind nicht null.** Liefert die Abfrage im Zeitbereich keine Datenpunkte, tut die Regel, was **Wenn keine Daten vorliegen** unter **Weitere Felder** in **Wann alarmieren** sagt: **Nichts** (der Standard – die Regel trifft nicht zu), **Als null zählen** oder **Alarmieren, als ob sie zuträfe**. Durchschnitt und Perzentile eines Histogramms haben keinen Datenpunkt, solange nichts gemessen wird: Ein Dienst ohne Anfragen hat keine Antwortzeit.
- **Endet eine Reihe, liegen keine Daten vor.** Kann der Prometheus-Receiver eines Collectors eine Reihe nicht mehr lesen, weil der Scrape fehlschlug oder die Reihe verschwunden ist, sendet er einen Staleness-Marker: einen Datenpunkt ohne Wert. Dort endet die Reihe. Ein Marker ist nie ein Wert von 0: Ein Intervall, das nur Marker enthält, hat keinen Datenpunkt, und ein Marker neben echten Werten ändert keinen von ihnen. Ein fehlgeschlagener Scrape löst also nie eine Regel aus, die unter einem Schwellenwert warnt, und eine Regel, die bei Stille warnt, löst aus, sobald der Zeitbereich nur noch Marker enthält.
- **Jeder Wert braucht den ganzen Zeitbereich.** Eine Reihe erfüllt eine Regel, die als **Jeder Wert (das ganze Zeitfenster)** gemessen wird, erst, wenn ihre Datenpunkte den Zeitbereich abdecken – von seinem Anfang bis jetzt, ohne eine Lücke von mehr als einem fehlenden Datenpunkt. Daten, die weiterhin verspätet ankommen – die von CloudWatch oder die eines Collectors, dessen Uhr nachgeht –, zählen so weit, wie sie reichen, und die Warnung oder der Vorfall zeigt, wie verspätet sie ankommen. Ein Host, ein Container oder ein Deployment, das gerade erst Daten sendet oder eine Weile still war, wartet, bis es Daten für einen ganzen Zeitbereich hat, und das Auswertungsprotokoll zeigt, wie weit es ist: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. Eine Reihe, deren Warnung oder Vorfall schon offen ist, wird allein nach ihren Datenpunkten beurteilt, sodass eine kurze Lücke in ihren Daten die Warnung oder den Vorfall nicht behebt. Sendet die Metrik seltener, als der Zeitbereich lang ist, zählt ein einzelner Datenpunkt für den ganzen Bereich, sobald er ein paar Minuten alt ist; um zu beurteilen, wie lange ein Wert anhält, sollte der Zeitbereich mindestens zwei Meldeintervalle lang sein.
- **Die eigene Ausfallzeit von OneUptime ist keine Stille.** Solange der Zeitbereich Zeit enthält, in der OneUptime selbst keine Daten empfangen hat – weil es neu startete, aktualisiert wurde oder einen Rückstand aufholte –, wartet die Prüfung: Der Status ändert sich nicht, und kein Vorfall und keine Warnung wird eröffnet oder behoben, was auch immer **Wenn keine Daten vorliegen** sagt. Siehe [Wenn OneUptime keine Daten empfängt](/docs/monitor/when-oneuptime-is-not-receiving).
- **Eine Prüfung hat Grenzen.** Ein Monitor kann bis zu 50 Abfragen und 50 Formeln haben, eine Abfrage bis zu 50 Filter nach Attributen, und ein Filter kann nach einem Text von bis zu 2.000 Zeichen suchen. Die Abfragen einer Prüfung haben zusammen viereinhalb Minuten, und was sie finden, darf bis zu 384 MB Arbeitsspeicher belegen: in der Regel genug für zwei Abfragen mit je 100.000 Datenpunkten und eine Formel aus beiden. Ein Monitor, der eine dieser Grenzen überschreitet, wird nicht beurteilt: Er öffnet nichts und löst nichts auf, und seine Protokolle sagen, welche Grenze es ist. Dauert das eine Stunde, werden die Eigentümer des Monitors einmal benachrichtigt. Filtern Sie dann die Abfragen, gruppieren Sie nach weniger Attributen oder verteilen Sie sie auf mehr Monitore. Auf einem selbst gehosteten Server gibt `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` in den [Einstellungen](/docs/self-hosted/settings-reference) einer Prüfung mehr Arbeitsspeicher.

## Kriterien

Diese Monitore werten immer den **Metrikwert** aus – den aggregierten Wert der konfigurierten Metrikabfrage oder Formel. **Wann alarmieren** richtet ein Kriterium aus **Gemessen als**, **Zeitfenster**, **Bedingung** und **Wert** ein. Hat die Metrik eine Einheit, wählen Sie die Einheit des Werts daneben. Seine **Bedingung** lautet **Über**, **Mindestens**, **Unter**, **Höchstens**, **Genau**, **Alles außer**, **Ungewöhnlich hoch**, **Ungewöhnlich niedrig**, **Ungewöhnlich hoch oder niedrig**, **Steigt voraussichtlich über** oder **Fällt voraussichtlich unter**. Für mehrere Kriterien, etwa Schweregradstufen, klicken Sie in **Was passiert** unter **Weitere Felder** auf **Als eigene Kriterien bearbeiten**: Jedes Kriterium dort hat eine **Metrik**, eine **Aggregation**, eine **Bedingung** und einen **Schwellenwert**.

| Bedingung | Passt, wenn der Wert … |
| --- | --- |
| **Größer als** | über dem Schwellenwert liegt |
| **Größer als oder gleich** | den Schwellenwert erreicht oder darüber liegt |
| **Kleiner als** | unter dem Schwellenwert liegt |
| **Kleiner als oder gleich** | den Schwellenwert erreicht oder darunter liegt |
| **Gleich** | genau dem Schwellenwert entspricht |
| **Ungleich** | nicht dem Schwellenwert entspricht |
| **Anomal hoch** | über dem Bereich liegt, der für diese Stunde der Woche erwartet wird |
| **Anomal niedrig** | unter diesem Bereich liegt |
| **Anomal** | außerhalb dieses Bereichs liegt, in die eine oder andere Richtung |
| **Steigt voraussichtlich über** | laut seinem Trend über den Schwellenwert steigt, innerhalb der unter **Prognosezeitraum** gewählten Zeit |
| **Fällt voraussichtlich unter** | laut seinem Trend unter den Schwellenwert fällt, innerhalb der unter **Prognosezeitraum** gewählten Zeit |
| **Keine Daten** | fehlt: Die Abfrage hat im Zeitfenster nichts gesendet |
| **Daten vorhanden** | vorhanden ist: Die Abfrage hat im Zeitfenster etwas gesendet |

Die Anomaliebedingungen haben keinen Schwellenwert. **Wann alarmieren** zeigt stattdessen **Empfindlichkeit** – Niedrig, Mittel (der Standard) oder Hoch –, die eigenen Kriterien zusätzlich ein **Baseline-Fenster** – 14 Tage (der Standard), 28, 60 oder 90 –, und jeder Datenpunkt wird mit derselben Stunde der Woche an früheren Tagen verglichen, so weit dieses Fenster zurückreicht. Was gerade geschieht, ist nie Teil dieses Vergleichs, daher warnt eine Änderung, die anhält, weiter, bis sie eine Woche später in diese früheren Tage eingegangen ist. Solange diese Stunde der Woche keine zwei Wochen Verlauf hat, lernt das Kriterium noch und erzeugt keine Warnungen.

Die Prognosebedingungen vergleichen, wohin sich die Metrik bewegt, mit dem Schwellenwert, sodass eine Festplatte, die sich jeden Tag ein wenig füllt, Tage vor dem Volllaufen warnt. Jede Prüfung legt eine Gerade durch die Datenpunkte jeder Serie im **Zeitfenster** und verlängert sie so weit, wie **Prognosezeitraum** angibt, von 1 Stunde bis 30 Tage: eine Woche, sofern Sie es nicht ändern. Das Kriterium passt, wenn diese Gerade am Ende dieser Zeit jenseits des Schwellenwerts liegt, und sein Vorfall sagt, wohin sich die Metrik bewegt und wann sie den Schwellenwert überschreitet. Wählen Sie ein langes Zeitfenster, etwa **Letzte 7 Tage**, damit die Gerade zeigt, wie die Metrik wächst, und nicht ihre täglichen Schwankungen. Eine Serie wird prognostiziert, sobald ihre Daten die Hälfte des Zeitfensters abdecken, und nicht mehr, sobald keine Daten mehr kommen. Um vor einem volllaufenden Dateisystem gewarnt zu werden, beobachten Sie `system.filesystem.utilization` mit Max, gruppiert nach Host und Mountpoint, und alarmieren Sie, wenn es voraussichtlich innerhalb einer Woche über 90 % steigt.

Womit ein Datenpunkt verglichen wird, hängt von der Abfrage ab:

- **Ihre Services.** Ein Monitor, der Services nennt, wird nur mit diesen Services verglichen. Einer, der keine nennt, wird mit jedem Service verglichen, der die Metrik meldet.
- **Ein Durchschnitt, Minimum, Maximum oder Perzentil einer einfachen Metrik** wird mit den Messwerten der Metrik verglichen, so weit das **Baseline-Fenster** zurückreicht.
- **Eine Summe oder eine Anzahl und jede Abfrage auf einem Histogramm** wird mit den eigenen Datenpunkten der Abfrage verglichen, ebenso ein Perzentil der Metrik `_bucket` eines Prometheus-Histogramms. Diese Datenpunkte werden so lange aufbewahrt wie Ihre Metriken, der Vergleich reicht also nicht weiter zurück: 15 Tage, sofern Sie das nicht geändert haben.
- **Eine nach einem Attribut gefilterte oder gruppierte Abfrage** wird mit ihren eigenen Datenpunkten verglichen, jede Reihe mit ihren eigenen, sodass ein Host danach beurteilt wird, was dieser Host tut. Sie reichen so weit zurück, wie Ihre Metriken aufbewahrt werden. Sind das weniger als zwei Wochen, wird ein Durchschnitt, Minimum, Maximum oder Perzentil stattdessen mit allen Reihen ihrer Services verglichen, was nur eine Änderung bemerkt, die groß genug ist, um den Bereich aller Reihen zu verlassen, und eine Summe, eine Anzahl oder eine Abfrage auf einem Histogramm lernt weiter. Ein Perzentil eines Histogramms lernt immer weiter, außer bei einer `_bucket`-Metrik von Prometheus. Ein Monitor, der in mehr als 5.000 Reihen aufgeteilt ist, wird behandelt, als würden Ihre Metriken weniger als zwei Wochen aufbewahrt.

Eine Summe oder eine Anzahl gilt nur bei einem vollständigen Datenpunkt als niedrig, auf den ein weiterer vollständiger folgt, weil die neuesten noch gefüllt werden. Ein Fenster von einer Minute kann daher nur einen hohen Wert finden.

Ein in „Monitor erstellen“ angelegter Metriken-Monitor beginnt mit einer Regel auf seiner ersten Abfrage: **Der Durchschnitt** über **Letzte 5 Minuten**, **Über** dem **Wert**, den Sie eingeben, und **Warnung erstellen**.

Ein neuer, über die API oder Terraform angelegter Metriken-Monitor hat nur die Kriterien, die Sie ihm geben. Ohne Kriterien wird er nie ausgewertet und bleibt in dem Status, in dem er begonnen hat. Diese beiden auf seiner ersten Abfrage sind ein Anfang, beide mit der Aggregation **Beliebiger Wert**:

| Kriterium | Bedingung | Wirkung |
| --- | --- | --- |
| Prüfen, ob … offline ist | **Gleich** `0` | Setzt den Monitor auf offline und eröffnet einen Vorfall, der automatisch behoben wird |
| Prüfen, ob … online ist | **Größer als** `0` | Setzt den Monitor auf online |

> [!NOTE]
> Das Offline-Kriterium löst bei einem gemeldeten Wert von 0 aus, nicht bei Stille. Um zu warnen, wenn eine Metrik nicht mehr eintrifft, setzen Sie ihr **Bei keinen Daten** auf **Auslöser**.

## Ein Beispiel: eine wachsende Warteschlange

Sie wollen einen Vorfall, wenn die Checkout-Warteschlange tief bleibt. Abfrage `a` ist das Gauge `checkout.queue.depth` mit **Aggregieren nach** Max, und das **Zeitfenster** ist **Letzte 5 Minuten**. Eine Auswertung sieht diese fünf Datenpunkte von je einer Minute:

| Minute | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1.500 | 1.620 | 1.100 |

Eine Regel **Über** `1000` ergibt für jede Art, wie sie **Gemessen als** wird, eine andere Antwort:

| Gemessen als | Verglichen mit 1.000 | Passt? |
| --- | --- | --- |
| Der Durchschnitt | 1.168 | Ja |
| Die Summe | 5.840 | Ja |
| Der höchste Wert | 1.620 | Ja |
| Der niedrigste Wert | 640 | Nein |
| Jeder Wert (das ganze Zeitfenster) | 640, 980, 1.500, 1.620, 1.100 | Nein – zwei Punkte liegen nicht über 1.000 |
| Irgendein Wert (zu irgendeinem Zeitpunkt) | 640, 980, 1.500, 1.620, 1.100 | Ja – 1.500 schon |

**Der Durchschnitt** alarmiert bei einem anhaltenden Rückstau und ignoriert eine einzelne tiefe Minute; **Jeder Wert (das ganze Zeitfenster)** wartet, bis jede Minute im Bereich tief ist; **Irgendein Wert (zu irgendeinem Zeitpunkt)** alarmiert bei der ersten tiefen Minute.

## Warnungen pro Reihe (Group By)

**Gruppieren nach** in einer Metrikabfrage teilt diese Abfrage in eine Reihe pro eindeutigem Attributwert auf – eine pro Host, eine pro Container, eine pro Einhängepunkt –, und ein Monitor mit gesetztem Group By wertet jede Reihe unabhängig aus. Diese eine Einstellung macht den Unterschied zwischen „die Flotte ist ungesund“ und „`prod-db-01` ist ungesund“.

### Eine Warnung pro Gruppe

Mit Group By auf `host.name` löst ein Festplattennutzungs-Monitor, der fünfzig Hosts überwacht, **eine Warnung (oder einen Vorfall) pro überschreitendem Host** aus. Füllt sich Host A, eröffnet er seine eigene Warnung; füllt sich Host B zehn Minuten später, eröffnet er daneben eine zweite, separate Warnung.

Ohne Group By ist derselbe Monitor ein einzelner Skalar: Die Abfrage fasst alle Hosts zu einer Zahl zusammen, und der Monitor löst **eine Warnung für den ganzen Monitor** aus. Solange diese Warnung offen ist, erzeugt ein zweiter überschreitender Host nichts – der Monitor warnt bereits, es gibt also nichts Neues auszulösen, und die Bereitschaft erfährt nie von Host B. **Group By zu setzen ist der Weg zu Warnungen pro Host.** Wenn Sie pro Host, pro Container oder pro Einhängepunkt alarmiert werden wollen, setzen Sie es.

### Unabhängige Behebung

Jede Warnung pro Gruppe verfolgt ihre eigene Gruppe. Fällt Host A wieder unter den Schwellenwert, wird seine Warnung für sich behoben, und die Warnung von Host B bleibt offen, bis sich Host B erholt. Die Erholung einer Gruppe schließt nie die Warnung einer anderen.

Eine Gruppe, die nichts sendet, hat sich nicht erholt. Nennen ihre Labels einen Host, einen Cluster, eine Datenbank oder eine andere Ressource, die OneUptime auflistet, und ist von dieser Ressource nichts zu hören, während andere berichten, bleibt ihre Warnung offen, und der Monitor behält einen Status, den er durch sie hat. Die Auswertung in den Protokollen des Monitors nennt die Ressource und seit wann sie still ist. Die Warnung wird behoben, sobald die Ressource wieder berichtet und in Ordnung ist, archiviert wird oder 24 Stunden lang still war. Eine Gruppe, die endet, während ihre Ressource weiter berichtet, etwa ein gelöschter Pod oder ein ausgehängter Datenträger, wird von selbst behoben. Steht **Bei keinen Daten** auf **Treat As Zero**, zählt eine stille Gruppe als 0, und ihre Warnung wird behoben, sofern nicht auch 0 das Kriterium erfüllt.

Ein Monitor, der nach Host, Cluster oder einer anderen gelisteten Ressource gruppiert ist, bemerkt auch eine, die nichts mehr sendet, wenn sein Kriterium sagt, was fehlende Daten bedeuten. Er erwartet Daten von höchstens 10.000 Ressourcen, den ersten nach Namen. Gibt es mehr, kann eine der anderen ohne Warnung verstummen, und die Auswertung sagt das.

### Viele Gruppen auf einmal

Eine Prüfung eröffnet die Warnung eines Kriteriums für höchstens 50 Gruppen und seinen Vorfall für höchstens 50. Überschreiten mehr Gruppen auf einmal den Schwellenwert, etwa wenn ein Node mit all seinen Pods ausfällt, erhalten die ersten 50 ihre eigene, und für den Rest wird eine weitere Warnung (oder ein Vorfall) eröffnet: Ihr Titel nennt, für wie viele Gruppen sie steht, und ihre Beschreibung zählt sie auf. Solange sie offen ist, eröffnen diese Gruppen nichts Eigenes, und sie wird behoben, sobald keine von ihnen den Schwellenwert mehr überschreitet. Eine Gruppe, die erst später überschreitet, erhält wie jede Gruppe ihre eigene.

### Jede Reihe in der Übersicht

Die **Übersicht** des Monitors listet in **Serie** jede Reihe, die seine letzte Prüfung gelesen hat: die Labels der Reihe, so wie ihre Warnungen sie nennen, ihren letzten Wert, die Kriterien, die sie erfüllt, und ihren offenen Vorfall oder ihre offene Warnung. Eine Reihe, die den Status des Monitors hält, zeigt **Hält den Status**. Ein Monitor mit vielen Reihen listet 50 davon, zuerst die, die den Status halten oder ein Kriterium erfüllen, und sagt, wie viele es sind.

### Was jede Warnung speichert

Jede Warnung und jeder Vorfall, die für eine Gruppe geöffnet werden, speichern die Prüfung, die sie geöffnet hat, nur für diese Gruppe: ihre Serie, ihre Datenpunkte und die Auswertungsübersicht. Keine gespeicherte Prüfung ist größer als 256 KB, und die Protokolle einer Prüfung, die gekürzt werden musste, sagen das.

Warnungen und Vorfälle, die vorher geöffnet wurden, speicherten jede Gruppe der Auswertung, bis zu mehrere zehn Megabyte pro Datensatz, am Datensatz und noch einmal an jeder seiner Statusänderungen. Nach dem Upgrade kürzt ein Job, der stündlich läuft, sie nach und nach und behält die eigene Gruppe jedes Datensatzes, bis keine mehr übrig sind.

> [!NOTE]
> Bei einer selbst gehosteten Installation verwendet PostgreSQL den Platz der gekürzten Prüfungen wieder, gibt ihn aber nicht an die Festplatte zurück. Um die Datenbank zu verkleinern, sobald sie gekürzt sind, führen Sie in einem Wartungsfenster `VACUUM FULL` für die größten Tabellen aus, das jede Tabelle sperrt, während es sie neu schreibt, oder verwenden Sie `pg_repack`, das das nicht tut.

### Die Auswertung der Kriterien unterscheidet sich

- **Gruppierte Monitore werten jedes Kriterium aus.** Schweregradstufen können daher zugleich bei verschiedenen Gruppen auslösen: Mit „Critical – größer als 95“ über „Warning – größer als 80“ eröffnet ein Host bei 96 % bei derselben Prüfung eine kritische Warnung und ein Host bei 85 % eine Warnungsstufe. Ein Host, der beide Stufen überschreitet, erhält trotzdem genau eine Warnung – vom ersten passenden Kriterium; **ordnen Sie die Kriterien also mit dem schwerwiegendsten zuerst**. Stufen sind Kriterien zu derselben Metrik, die sich nur in ihren Schwellenwerten unterscheiden. Kriterien zu verschiedenen Metriken eröffnen jeweils ihre eigene Warnung: Ein Host, der bei einer Prüfung seinen CPU-Schwellenwert und seinen Speicher-Schwellenwert überschreitet, erhält zwei Warnungen.
- **Ungruppierte Monitore halten beim ersten passenden Kriterium an.** Nur dieses eine Kriterium löst aus – ein weiterer Grund, das warnende Kriterium über das gesunde zu stellen: Ein breites gesundes Kriterium an erster Stelle passt bei fast jeder Prüfung und verhindert, dass das warnende darunter je ausgewertet wird.
- **Der Status eines gruppierten Monitors kehrt mit den Reihen zurück, die ihn geändert haben.** Der Monitor hat einen einzigen Status, den das erste passende Kriterium unter denen festlegt, die den Status ändern: Eines, das nur warnt, setzt keinen. Ein Kriterium, das ihn nur auf seinen **Standard-Überwachungsstatus** zurückbringt und keine Warnung und keinen Vorfall eröffnet, wartet auf die Reihen, die ein Kriterium erfüllt haben, das einen anderen Status setzt, und greift, sobald jede von ihnen es erfüllt: Ein Host, der nie in der Nähe des Schwellenwerts war, bringt den Monitor nicht zurück. Bis dahin behält der Monitor seinen Status, auch wenn kein Kriterium passt, das den Status ändert, sodass ein gesundes Kriterium knapp unter dem Schwellenwert verhindert, dass eine Reihe, die um ihn schwankt, den Status ständig umschlagen lässt. Die Warnung jeder Reihe wird weiterhin für sich aufgelöst.

| Host | Belegte Festplatte | Critical (> 95) | Warning (> 80) | Ausgelöste Warnung |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96 % | Ja | Ja | Critical |
| `prod-db-02` | 85 % | Nein | Ja | Warning |
| `prod-db-03` | 40 % | Nein | Nein | Keine |

### Ein Attribut zum Gruppieren wählen

Gruppieren Sie nach einem Attribut, das wirklich ein eigenes Ding bezeichnet, für das Sie jemanden alarmieren würden: das Host-Attribut für eine flottenweite Host-Metrik, das Container- oder Pod-Attribut für eine Container-Metrik, das Einhängepunkt- oder Geräteattribut für eine Dateisystem- oder Festplatten-E/A-Metrik, das Schnittstellenattribut für eine Netzwerkmetrik. Die Auswahlliste **Gruppieren nach** wird aus den Attributen gefüllt, die Ihr Collector tatsächlich sendet; wählen Sie also aus der Liste, statt einen Schlüssel von Hand einzugeben.

Gruppieren Sie keine Metrik, die schon ein einzelner Skalar für das ganze System ist – ein clusterweites Leader-Flag, ein Scheduler-Rückstau oder die CPU eines einzelnen Hosts in einem Monitor für einen einzelnen Host. Ein solches Gruppieren erzeugt genau eine Reihe und ändert nichts außer den Titeln der Warnungen.

Die Werte des Gruppierungsattributs stehen auch als [Vorlagenvariablen](/docs/monitor/incident-alert-templating) im Titel, in der Beschreibung und in den Hinweisen zur Behebung der Warnung oder des Vorfalls bereit – Gruppieren nach `host.name` lässt den Titel `Disk almost full on {{host.name}}` lauten.

## Bei einem PromQL-Ausdruck warnen

Ein Schritt kann statt Metrikabfragen einen PromQL-Ausdruck überwachen: die Abfragesprache von Prometheus, über die Metriken Ihres Projekts, wie auf der Seite [PromQL](/docs/telemetry/promql). Jede Reihe, die der Ausdruck liefert, wird für sich beurteilt, wie die einer gruppierten Abfrage: Sie öffnet ihre eigene Warnung oder ihren eigenen Vorfall, die sich auflösen, wenn sich diese Reihe erholt oder nicht mehr geliefert wird.

:::steps
### Zu PromQL wechseln

Klicken Sie in **Zu überwachende Metrik** auf **PromQL**. **Abfrage-Builder** führt zurück zu den Metrikabfragen.

### Den Ausdruck schreiben

Tippen Sie ihn ein, etwa `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, oder beginnen Sie mit **Metriknamen einfügen**. Das Diagramm darunter zeichnet jede Reihe über das Zeitfenster und sagt, was an einem Ausdruck falsch ist, der nicht läuft, und [warum einer nichts findet](/docs/telemetry/promql#wenn-eine-abfrage-nichts-findet).

### Die Regel festlegen

Wählen Sie in **Wann alarmieren**, wie jede Reihe **Gemessen als** wird, ein **Zeitfenster**, eine **Bedingung** und einen **Wert**, wie bei Metrikabfragen. Der Ausdruck wird zu jeder Minute des Zeitfensters ausgewertet, daher verlangt **Jeder Wert (das ganze Zeitfenster)** über **Letzte 5 Minuten**, dass eine Reihe fünf Minuten lang überschreitet, wie `for: 5m` in einer Alerting-Regel von Prometheus. Ein Zeitfenster von mehr als einer Stunde wird stattdessen 30- bis 60-mal in gleichen Abständen ausgewertet, das eines Tages alle 24 Minuten: Was zwischen zwei Auswertungen geschieht, wird nicht gesehen.
:::

- **Ein Vergleich im Ausdruck** behält nur die Reihen, für die er zutrifft: `rate(errors_total[5m]) > 0.1` liefert die Reihen über 0.1 und keine andere. Klicken Sie auf **Nach „Wann alarmieren“ verschieben**, um ihn zum Vergleich der Regel zu machen; dann zeigt das Diagramm jede Reihe, und die Regel beurteilt jede einzeln. Solange der Vergleich im Ausdruck steht, verlangt **Jeder Wert (das ganze Zeitfenster)**, dass er in jeder ausgewerteten Minute zutrifft. Eine Minute, in der er nicht zutrifft, obwohl die Daten da sind, lässt die Wartezeit von vorn beginnen und löst die Warnung auf, wie in Prometheus, und das Protokoll des Monitors nennt diese Minute. Eine Minute ohne Daten tut beides nicht.
- **Jede Reihe wird bei jeder Prüfung beurteilt.** Eine Prüfung behält bis zu 60.000 Datenpunkte, etwa die von 1.000 Reihen über eine Stunde oder von 12.000 über 5 Minuten. Liefert der Ausdruck mehr, behält sie zuerst die Reihen mit einer offenen Warnung oder einem offenen Vorfall, dann die, die ein Kriterium erfüllen. Nur wenn schon diese zu viele sind, fallen einige davon weg: Für sie öffnet sich bei dieser Prüfung nichts und nichts löst sich auf, und das Protokoll des Monitors sagt, wie viele es sind. Fassen Sie den Ausdruck dann mit `sum by (...)` zusammen, fügen Sie Label-Matcher hinzu oder verkürzen Sie das Zeitfenster.
- **Es gelten die Grenzen jeder PromQL-Abfrage**, über die Metriken der Dienste, die die Überwachung nennt, oder des ganzen Projekts, wenn sie keine nennt.
- **Seine Diagramme zeichnen den Ausdruck.** Die Karte oben auf der Seite **Übersicht** des Monitors zeichnet jede Reihe, die der Ausdruck liefert, und ein Vorfall oder eine Warnung, die er öffnet, zeichnet die eine Reihe, die sie ausgelöst hat, mit dem Wert der Kriterien als Linie und der Seite, die alarmiert, schattiert. Sie lesen ihn so, wie Sie ihn lesen dürfen, mit denselben Grenzen wie die Seite [PromQL](/docs/telemetry/promql).
- **Seine Statusänderungen verlinken auf die Logs und Traces der Reihe.** **Ursache anzeigen** in der **Status-Zeitachse** des Monitors und die Benachrichtigung über die Änderung enden mit Links zu den Logs und den Traces der Reihe, die den Status gesetzt hat. Die Links filtern nach den Attributen, aus denen die Labels der Reihe stammen, so wie Logs und Spans sie speichern: `resource_host_name` ist `resource.host.name`, und `job` ist der Name ihres Dienstes. Ein Label, das nicht aus genau einem Attribut stammt, wird weggelassen: eines, das der Ausdruck erzeugt hat, wie es `label_replace` tut, eines, das nur Metriken haben, etwa `le` und `quantile`, und eines, das aus zwei verschieden benannten Attributen entstanden ist. Jeder Link sagt, wonach er filtert und was er weglässt.
- **Die Anomalie-Bedingungen werden nicht angeboten**: Ein Ausdruck hat keine eigene Historie, mit der er sich vergleichen ließe. Die Prognose-Bedingungen schon.

## Fehlerbehebung

:::details Das Diagramm zeigt eine Überschreitung, aber der Monitor hat nicht gewarnt
Prüfen Sie zuerst **Gemessen als**: **Jeder Wert (das ganze Zeitfenster)** passt nur, wenn jeder Datenpunkt im Zeitbereich überschreitet, und **Der Durchschnitt** glättet eine kurze Spitze. **Jeder Wert (das ganze Zeitfenster)** wartet außerdem, bis eine Reihe Daten für den ganzen Zeitbereich hat; ein Host oder Deployment, das gerade erst Daten sendet, wird also noch nicht beurteilt. Prüfen Sie dann, ob die Regel die gemeinte Abfrage oder Formel liest (`a` ist nicht die Formel `c`) und ob der **Wert** in der erwarteten Einheit angegeben ist.
:::

:::details Die Metrik kam nicht mehr an, und nichts geschah
Ein Zeitbereich ohne Datenpunkte ist kein Wert von 0. Mit **Wenn keine Daten vorliegen** auf seinem Standard, **Nichts**, trifft die Regel nicht zu. Setzen Sie es unter **Weitere Felder** in **Wann alarmieren** auf **Alarmieren, als ob sie zuträfe**, um bei Stille zu warnen.
:::

:::details Ich bekomme eine Warnung für die ganze Flotte
Die Abfrage hat kein **Gruppieren nach**, also werden alle Hosts zu einer Zahl zusammengefasst. Gruppieren Sie die Abfrage nach dem Host-, Container- oder Einhängepunkt-Attribut – siehe [Warnungen pro Reihe](#warnungen-pro-reihe-group-by).
:::

:::details Ein Anomaliekriterium löst nie aus
Es lernt noch: Die Stunde der Woche, mit der es vergleicht, hat noch keine zwei Wochen Verlauf. Eine nach einem Attribut gefilterte oder gruppierte Abfrage lernt aus ihrer eigenen Reihe, daher muss ein neuer Host oder Pod erst lernen, egal wie lange die Metrik schon berichtet. Ein Perzentil eines Histogramms lernt, außer bei einer `_bucket`-Metrik von Prometheus, dauerhaft weiter, ebenso eine nach einem Attribut gefilterte oder gruppierte Summe, Anzahl oder Abfrage auf einem Histogramm, wenn Ihre Metriken weniger als zwei Wochen aufbewahrt werden: Es gibt keinen Verlauf, mit dem sie verglichen werden könnten.
:::

## Nächste Schritte

:::cards
- [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating): Den Host und den Wert in die Titel von Warnungen setzen.
- [Logs-Überwachung](/docs/monitor/logs-monitor): Auf Log-Volumen und -Inhalt warnen, pro Gruppe.
- [Host-Überwachung](/docs/monitor/host-monitor): Fertige CPU-, Speicher- und Festplattenprüfungen für Ihre Hosts.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Metriken an OneUptime senden.
:::
