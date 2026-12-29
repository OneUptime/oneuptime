# Ein Dashboard erstellen

Um ein Dashboard zu erstellen, öffnen Sie **Produkte → Dashboards** und klicken auf **Dashboard erstellen**. Der Dialog **Dashboard erstellen** fragt, wie Sie beginnen möchten, und dann nach einem Namen. **Ohne Vorlage beginnen** gibt Ihnen ein leeres Dashboard; eine Vorlage baut ihre Widgets und oft ihre Variablen für Sie auf und füllt ihren Namen aus (nummeriert, etwa „Kubernetes Dashboard 2“, wenn das Projekt schon eines hat). Klicken Sie auf **Dashboard erstellen**, und das neue Dashboard öffnet sich. Ein leeres öffnet sich auf seiner Arbeitsfläche, mit einer Schaltfläche **Widget hinzufügen** für sein erstes Widget.

:::cards
- [Ein Dashboard anlegen](#ein-dashboard-anlegen): Ohne Vorlage oder mit einer Vorlage beginnen.
- [Bearbeiten und speichern](#bearbeiten-und-speichern): Für niemanden ändert sich etwas, bevor Sie auf Änderungen speichern klicken.
- [Ein Widget hinzufügen](#ein-widget-hinzufügen): Aus dem Katalog wählen, einrichten, an seinen Platz bringen.
- [In eine Spitze zoomen](#in-eine-spitze-zoomen): Ziehen Sie über ein Diagramm, um das ganze Dashboard in diesem Moment zu lesen.
:::

## Bevor Sie beginnen

Projektinhaber und Projektadministratoren können jedes Dashboard erstellen und bearbeiten. Alle anderen brauchen eine Teamberechtigung: `CreateDashboard`, um Dashboards zu erstellen, und `EditDashboard`, um sie zu ändern. Projektmitglieder und Betrachter können Dashboards ohne beides lesen. Wer ein Dashboard nicht bearbeiten darf, öffnet trotzdem sein Menü **⋯**, in dem **Dashboard bearbeiten** gesperrt ist und sagt, welche Berechtigung fehlt.

## Ein Dashboard anlegen

:::steps
### Wählen, wie Sie beginnen

Öffnen Sie **Produkte → Dashboards** und klicken Sie auf **Dashboard erstellen**. Der Dialog **Dashboard erstellen** öffnet sich auf **Ohne Vorlage beginnen**, einem leeren Dashboard für Ihre eigenen Widgets. Darunter führt **Oder mit einer Vorlage beginnen** sechs Vorlagen unter **Empfohlen** auf.

### Eine Vorlage wählen

Klicken Sie auf eine Vorlage, um zu sehen, was sie hinzufügt: ihre Widgets, benannt wie in **Widget hinzufügen**, und die Variablen, mit denen Sie sie in ihrer Werkzeugleiste eingrenzen. Für die anderen wählen Sie neben dem Suchfeld eine Kategorie oder **Alle Vorlagen**, oder Sie tippen in **Vorlagen durchsuchen…**: Jedes Wort, das Sie tippen, muss passen. Klicken Sie dann auf **Diese Vorlage verwenden**, oder doppelklicken Sie auf die Vorlage. Im Suchfeld wählen die Pfeiltasten eine Vorlage, und **Enter** verwendet sie.

### Das Dashboard benennen

Der Name einer Vorlage ist ausgefüllt und über die Namen hinaus nummeriert, die das Projekt schon hat. Mit **Ohne Vorlage beginnen** bleibt er leer: Geben Sie einen ein. Die Beschreibung ist optional, unter **Weitere Felder** eingeklappt, und Sie können sie später auf der Seite **Übersicht** des Dashboards hinzufügen. **Zurück** bringt Sie zu den Vorlagen zurück, wie Sie sie verlassen haben.

### Es erstellen

Klicken Sie auf **Dashboard erstellen**. Das neue Dashboard öffnet sich: die Widgets einer Vorlage sofort, oder eine leere Arbeitsfläche mit **Widget hinzufügen** darauf.
:::

Die Vorlagen, nach der Kategorie, unter der die Auswahl sie aufführt:

| Kategorie | Vorlagen |
| --- | --- |
| Überwachung & APM | Monitor Dashboard, Metrics Dashboard, OneUptime Dashboard, Logs Overview Dashboard, APM & Traces Dashboard, Exceptions & Errors Dashboard, Real User Monitoring Dashboard, SLO Dashboard |
| Reaktion auf Vorfälle | Incident Dashboard, Alert Dashboard |
| Infrastruktur | Kubernetes Dashboard, Kubernetes Cost Dashboard, Hosts Dashboard, Active Directory Dashboard, Proxmox Dashboard, VMware Dashboard, XCP-ng Dashboard, OpenStack Dashboard, Ceph Dashboard, Storage Array Dashboard, Docker Swarm Dashboard, Network Dashboard |

**Empfohlen** enthält Monitor Dashboard, Incident Dashboard, Alert Dashboard, Kubernetes Dashboard, Hosts Dashboard und Metrics Dashboard. Eine Vorlage ist ein Ausgangspunkt, keine Verknüpfung: Sobald das Dashboard erstellt ist, ändern Sie es nach Belieben. Später aktualisiert die Vorlage es nicht mehr.

Jede Infrastrukturvorlage zeigt nur ihre eigene Art von Ressource, über den [Ressourcentyp](/docs/dashboards/variables#telemetry-attribute) ihrer Variablen: Ein Docker Swarm Dashboard in einem Projekt ohne Swarm bleibt leer und sagt das, statt die Container und Logs von allem anderen zu zeigen. Die Ausnahme ist auf dem Active Directory Dashboard die Liste der Änderungen an Konten, Gruppen und Richtlinien: Sie zeigt die Sicherheitsereignisse Ihres ganzen Projekts.

## Bearbeiten und speichern

Ein Dashboard öffnet sich in der Ansicht, zum Lesen. Um es zu ändern, öffnen Sie das Menü **⋯** in seiner Werkzeugleiste und wählen **Dashboard bearbeiten**. Die Werkzeugleiste zeigt **Bearbeitung** neben dem Namen und tauscht den Zeitbereich und seine anderen Bedienelemente gegen **Widget hinzufügen**, **Variablen**, **Abbrechen** und **Änderungen speichern**, darunter eine Zeile für den **Standardzeitraum**, die **Automatische Aktualisierung (Standard)** und die **Zeilenhöhe** des Dashboards.

```mermaid title="Vom Lesen eines Dashboards zum Ändern und zurück"
flowchart TB
    view["Ansicht: Hier öffnet<br/>sich das Dashboard"] -->|"⋯ → Dashboard<br/>bearbeiten"| edit["Bearbeitung: Widgets<br/>hinzufügen, ändern,<br/>verschieben, skalieren"]
    edit -->|"Änderungen<br/>speichern"| saved["Alle sehen<br/>die Änderungen"]
    edit -->|"Abbrechen, dann<br/>Änderungen verwerfen"| dropped["Nichts ändert sich"]
    saved --> back["Zurück in der Ansicht"]
    dropped --> back
```

Ihre Änderungen gehören nur Ihnen, bis Sie sie speichern. Beim Bearbeiten wird nichts gespeichert, daher sehen andere das Dashboard weiterhin so, wie es war. Sobald Sie etwas ändern, zeigt die Werkzeugleiste **Nicht gespeicherte Änderungen**, wo **Bearbeitung** stand.

- **Änderungen speichern** speichert die Widgets, ihre Plätze und Größen, die Variablen, den Standardzeitraum, die standardmäßige automatische Aktualisierung und die Zeilenhöhe auf einmal und kehrt zur Ansicht zurück. Wird das Speichern abgelehnt, etwa weil Sie inzwischen die Berechtigung verloren haben, bleiben Sie mit Ihren Änderungen in der Bearbeitung, und der Grund steht über dem Raster.
- **Abbrechen** kehrt zur Ansicht zurück. Haben Sie etwas geändert, fragt es zuerst, weil es Ihre Änderungen verwirft: **Änderungen verwerfen** kehrt zum gespeicherten Dashboard zurück, und **Weiter bearbeiten** bringt Sie zurück zu Ihrer Arbeit.

Auch wer das Dashboard mit nicht gespeicherten Änderungen verlässt, wird zuerst gefragt. Ein Link im Seitenmenü, in den Breadcrumbs oder in der oberen Leiste sowie die Zurück- und Vorwärts-Schaltflächen Ihres Browsers öffnen **Ohne Speichern verlassen?** mit drei Möglichkeiten: **Änderungen speichern** speichert das Dashboard und öffnet dann die Seite, die Sie öffnen wollten, **Weiter bearbeiten** bleibt mit Ihren Änderungen auf dem Dashboard, und **Änderungen verwerfen** geht weiter, ohne zu speichern. Wird das Speichern abgelehnt, bleiben Sie auf dem Dashboard, und die Frage sagt, warum. Beim Schließen oder Neuladen des Tabs fragt Ihr Browser mit seinem eigenen Dialog. Ein Dashboard, das Sie zum Bearbeiten geöffnet und nicht geändert haben, fragt nichts, ebenso wenig eines, das Sie gerade gespeichert haben.

Während Sie bearbeiten, pausiert die automatische Aktualisierung, und ein gezoomter Zeitbereich kehrt zu dem Bereich zurück, den Sie gewählt hatten.

## Ein Widget hinzufügen

:::steps
### Den Widget-Katalog öffnen

Klicken Sie auf **Widget hinzufügen**: in der Werkzeugleiste während der Bearbeitung oder auf der Arbeitsfläche eines leeren Dashboards. Der Katalog gruppiert seine Widgets nach dem, was sie zeigen. Tippen Sie in sein Suchfeld, um eines nach Name oder Zweck zu finden ("error budget", "pods"), und drücken Sie die Eingabetaste, um den ersten Treffer hinzuzufügen.

### Ein Widget wählen

Klicken Sie darauf. Das Widget landet an der ersten freien Stelle im Raster, an die es passt, und seine Einstellungen öffnen sich.

### Festlegen, was es zeigt

Der Einstellungsdialog zeigt über den Einstellungen eine **Live-Vorschau** des Widgets, und die Vorschau folgt jeder Änderung. Wählen Sie, was das Widget liest (eine Metrikabfrage, einen Filter, einen Text) und wie es aussieht, und klicken Sie dann auf **Anwenden**, um Ihre Änderungen zu übernehmen, oder auf **Abbrechen**, um Änderungen an diesem Widget zu verwerfen.

### Es platzieren

Ziehen Sie das Widget, um es zu verschieben, und ziehen Sie seine Kanten oder Ecken, um seine Größe zu ändern. Siehe [Widgets im Raster](#widgets-im-raster).
:::

[Dashboard-Widgets](/docs/dashboards/widgets) führt jedes Widget und seine Einstellungen auf.

## Widgets im Raster

Die Arbeitsfläche ist ein Raster mit zwölf Spalten. Widgets rasten darin ein, und die Seite wächst nach unten, wenn Sie Zeilen hinzufügen. Während Sie ein Widget ziehen, zeigt ein gestrichelter Umriss, wo es landen wird, mit seiner Spalte und Zeile; während Sie eines skalieren, zeigt der Umriss seine Größe in Rastereinheiten. Widgets, die im Weg sind, weichen aus, sodass sich nie zwei Widgets überlappen.

Jede Art von Widget hat eine Mindestgröße, damit das, was es zeichnet, lesbar bleibt: Ein Diagramm, eine Liste oder eine Tabelle braucht drei Spalten und zwei Zeilen, während eine einzelne Zahl in eine Zelle passt. In einem kleinen Widget kommt zuerst, wofür es da ist: Ein Diagramm lässt seine Suche und seine Sortierung weg, und eine Liste oder eine Tabelle scrollt innerhalb des Widgets.

Das Raster ist so breit wie der Bildschirm. Auf einem schmaleren Bildschirm werden seine Spalten schmaler, und seine Zeilen behalten ihre Höhe. Auf einem Smartphone stehen die Widgets untereinander, jedes so breit wie der Bildschirm, in der Reihenfolge, in der sie im Raster stehen: Zeile für Zeile von oben, innerhalb einer Zeile von links nach rechts. Ein Diagramm wird dort höher gezeichnet, damit sein Verlauf Platz hat. Beim Bearbeiten auf einem Smartphone sehen Sie das Raster, das sich seitlich scrollen lässt.

Auf einem breiteren Bildschirm wachsen die Zeilen mit den Spalten, sodass jedes Widget größer gezeichnet wird. Möchten Sie dort stattdessen mehr Zeilen auf einmal sehen, stellen Sie beim Bearbeiten **Zeilenhöhe** auf **Kompakt**: Eine Zeile ist dann auf jedem Bildschirm so niedrig wie auf einem Laptop, für alle, die das Dashboard öffnen, und auch auf seiner öffentlichen Seite. Mit **Standard**, das jedes Dashboard hat, bis Sie es ändern, wachsen die Zeilen mit dem Bildschirm.

Um ein Widget später zu ändern, klicken Sie während der Bearbeitung darauf. Seine Einstellungen öffnen sich erneut, mit zwei weiteren Schaltflächen unten:

- **Widget duplizieren** fügt an der ersten freien Stelle eine Kopie mit denselben Einstellungen hinzu.
- **Widget löschen** entfernt es, sobald Sie bestätigen.

## Zeitbereich und automatische Aktualisierung

In der Ansicht legt die Zeitbereichsauswahl der Werkzeugleiste das Fenster fest, das jedes Diagramm-, Zahlen-, Log- und Trace-Widget liest. Wählen Sie eine Vorgabe von den letzten 5 Minuten bis zu den letzten 3 Monaten, oder einen eigenen Beginn und ein eigenes Ende. Das Dashboard öffnet sich mit seinem Standardzeitraum: der letzten Stunde, es sei denn, jemand legt beim Bearbeiten einen anderen fest.

Listen von Vorfällen, Warnungen, Monitoren und Ressourcen zeigen ihren aktuellen Zustand, unabhängig vom Zeitbereich.

Neben dem Zeitbereich liest das Menü der automatischen Aktualisierung jedes Widget alle 5 Sekunden, 10 Sekunden, 30 Sekunden, 1 Minute, 5 Minuten oder 15 Minuten neu, mit einem Countdown bis zur nächsten Aktualisierung. Ein Widget, das aus dem sichtbaren Bereich gescrollt ist, wird neu gelesen, sobald Sie zu ihm zurückscrollen. Sind die Abfragen der letzten Aktualisierung bei der nächsten noch nicht alle zurück, etwa weil der Server langsam ist, überspringt das Dashboard diese Aktualisierung, statt alles zweimal abzufragen. Lassen Sie sie aus, während Sie untersuchen, damit die Ansicht stillhält. Das Dashboard öffnet sich mit seiner standardmäßigen automatischen Aktualisierung: aus, es sei denn, jemand legt beim Bearbeiten eine andere fest.

Die Zeitbereichsauswahl, die Variablen und die automatische Aktualisierung erscheinen, sobald das Dashboard ein Widget hat.

### Die Standardwerte des Dashboards

Während Sie das Dashboard bearbeiten, legt die Zeile unter den Schaltflächen der Werkzeugleiste fest, womit alle es öffnen: **Standardzeitraum**, eine Vorgabe von den letzten 5 Minuten bis zu den letzten 3 Monaten, **Automatische Aktualisierung (Standard)** und [**Zeilenhöhe**](#widgets-im-raster). **Änderungen speichern** speichert sie mit dem Rest des Dashboards, für Ihr Team ebenso wie für die Besucher seines öffentlichen Links. Ein eigener Beginn und ein eigenes Ende können kein Standard sein: Das Dashboard bliebe für immer auf diesem Moment stehen. Die Zeile erscheint, sobald das Dashboard ein Widget hat.

Dashboards, die vor diesen Einstellungen gespeichert wurden, öffnen sich mit der letzten Stunde, mit der automatischen Aktualisierung, die sie hatten, und mit Zeilen in Standardhöhe. Über die API und Terraform stehen alle drei in der `dashboardViewConfig` des Dashboards: `timeRange`, eine Vorgabe so geschrieben wie in der API-Referenz, etwa `Past 1 Day`, `refreshInterval`, etwa `1m`, und `rowHeight`, also `Standard` oder `Compact`. Jeder andere Wert wird abgelehnt.

### Ihre eigene Auswahl

Der Zeitbereich und die automatische Aktualisierung, die Sie in der Ansicht wählen, gelten nur für Sie, und Ihr Browser merkt sie sich für jedes Dashboard: Ein Neuladen, ein Neustart des Browsers oder der Neustart eines Wandbildschirms öffnet das Dashboard so, wie Sie es verlassen haben. Nur eine Vorgabe wird gemerkt. Ein eigener Zeitbereich oder ein Zoom gilt, bis Sie die Seite verlassen, sodass das Dashboard nie auf einem vergangenen Moment stehen bleibt.

Der erste Eintrag jeder Auswahl nennt den Standard des Dashboards, etwa Standard (Letzter Tag). Wählen Sie ihn, um zum Standard zurückzukehren: Ihr Browser vergisst Ihre Auswahl, und das Dashboard folgt wieder seinem Standard, auch wenn jemand ihn später ändert. Wenn Sie selbst neue Standardwerte speichern, sehen Sie sie sofort.

### In eine Spitze zoomen

Sie müssen nicht zur Zeitbereichsauswahl greifen, um sich eine Spitze anzusehen. Ziehen Sie über den interessanten Abschnitt eines beliebigen Linien- oder Flächendiagramms, und das **ganze Dashboard** springt in dieses Fenster, genau als hätten Sie es in der Zeitbereichsauswahl gewählt — jedes Widget, das den Zeitbereich nutzt, fragt mit ab, sodass Sie einen Moment über das ganze Board hinweg lesen statt eines Diagramms in einem anderen Maßstab als seine Nachbarn. Live-Listen zeigen weiterhin, was gerade passiert, wie immer.

**Doppelklicken Sie auf ein beliebiges Diagramm**, um das rückgängig zu machen: Das Dashboard kehrt zu dem Bereich zurück, den es vor dem Zoomen hatte, wie oft Sie auch hineingebohrt haben. Eine Schaltfläche **Zoom zurücksetzen** erscheint neben der Zeitbereichsauswahl, solange ein Zoom aktiv ist, und ein Doppelklick auf ein nicht gezoomtes Dashboard bewirkt nichts.

Ein gezoomtes Fenster ist fest, daher rollt es nicht weiter, während die automatische Aktualisierung läuft — das ist Absicht, denn ein Fenster, das Ihnen mitten in einer Untersuchung davonläuft, wäre schlimmer. Setzen Sie den Zoom zurück, um wieder mitzurollen.

Zoomen funktioniert nur in der Ansicht; in der Bearbeitung verschiebt und skaliert Ziehen stattdessen Widgets. Balkendiagramme zoomen genauso — ziehen Sie über die Balken —, und ein Doppelklick auf eines setzt das Dashboard wie jedes andere Diagramm zurück. Nur Ziehen zoomt: Ein einfacher Klick auf ein Diagramm ändert nie den Zeitbereich des Dashboards. Dieselben Gesten funktionieren in den Diagrammen überall in OneUptime; siehe [In einen Zeitbereich zoomen](/docs/telemetry/charts-and-time-ranges).

## Vollbild

Im Vollbild sehen Sie nur das Dashboard, auf dem ganzen Bildschirm: seine Werkzeugleiste und seine Widgets, ohne obere Leiste, Seitenmenü oder Breadcrumbs. Alles funktioniert wie auf der Seite des Dashboards, und für dieselben Personen: Bearbeiten, Widgets hinzufügen und entfernen, der Zeitbereich, die automatische Aktualisierung und die Variablen.

- **Vollbild**, die quadratische Schaltfläche am Ende der Werkzeugleiste des Dashboards, oder **⋯ → Vollbild** zeigt das Dashboard im Vollbild. Auch Ihr Browser wechselt in den Vollbildmodus, wo er es erlaubt.
- **In neuem Tab öffnen**, im Menü **⋯** des Dashboards oder im Menü **⋯** einer Zeile der Liste **Dashboards**, öffnet das Dashboard im Vollbild in einem eigenen Tab. In diesem Tab schaltet **Bildschirm ausfüllen** auch Ihren Browser in den Vollbildmodus.
- **Vollbild beenden** oder Esc führt zurück zur Seite des Dashboards und beendet auch den Vollbildmodus Ihres Browsers. Nach **Bildschirm ausfüllen** beendet das erste Esc nur den Vollbildmodus Ihres Browsers.

Ein Dashboard im Vollbild hat eine eigene Adresse, die auf `?view=full-screen` endet: Setzen Sie ein Lesezeichen darauf oder öffnen Sie sie auf einem Wandbildschirm, und das Dashboard öffnet sich im Vollbild. Um mehrere Dashboards nacheinander auf einem Bildschirm zu zeigen, verwenden Sie eine [Playlist](/docs/dashboards/playlists).

## Tipps für Dashboards, die gut altern

- **Ein Thema pro Dashboard.** Einige fokussierte Dashboards schlagen eine Seite mit allem, was Sie überwachen.
- **Stellen Sie das wichtigste Widget nach oben.** Menschen lesen von oben nach unten, also sollte das Erste, was sie sehen, die Frage „Ist das gesund?“ beantworten.
- **Benennen Sie die Abschnitte mit Text-Widgets.** Eine kurze Überschrift alle paar Zeilen („Latenz“, „Fehler“, „Kapazität“) macht die Seite auch quer durch den Raum leicht überschaubar.
- **Variablen statt Kopien.** Wenn Sie dabei sind, dasselbe Dashboard für einen zweiten Dienst zu bauen, fügen Sie stattdessen eine Variable `service` hinzu. Siehe [Dashboard-Variablen & Filter](/docs/dashboards/variables).
- **Vor einer großen Änderung kopieren.** **Dashboard duplizieren** auf der Seite **Einstellungen** des Dashboards erstellt eine sichere Kopie, an der Sie Ihre Ideen ausprobieren.

## Nächste Schritte

:::cards
- [Dashboard-Widgets](/docs/dashboards/widgets): Jedes Widget, seine Einstellungen und welches Sie wählen.
- [Dashboard-Variablen & Filter](/docs/dashboards/variables): Ein Dashboard für jeden Dienst, jeden Host oder jeden Kunden.
- [Teilen & öffentliche Dashboards](/docs/dashboards/sharing): Das Dashboard außerhalb Ihres Teams teilen.
- [Dashboard-Konfiguration & Berechtigungen](/docs/dashboards/configuration): Eigentümer, Beschriftungen, Archivieren und wer was darf.
:::
