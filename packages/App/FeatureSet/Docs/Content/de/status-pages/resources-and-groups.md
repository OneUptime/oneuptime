# Statusseiten – Ressourcen & Gruppen

Eine Ressource ist eine Zeile auf Ihrer Statusseite: ein Monitor oder eine Monitor-Gruppe, mit einem Namen, den Ihre Kunden verstehen, ihrem aktuellen Status und, wenn Sie möchten, ihrer Verfügbarkeit und ihrem Verlauf. Gruppen sind Abschnitte, die Ressourcen enthalten, sodass sich eine Seite mit vierzig Monitoren als „API“, „Web-App“ und „Datenpipeline“ liest statt als endlose Liste. Beides bauen Sie auf einem Bildschirm: Öffnen Sie eine Statusseite und wählen Sie **Ressourcen** in ihrem Seitenmenü.

> [!TIP]
> Neu hier? Folgen Sie zuerst der Anleitung: [Eine Statusseite veröffentlichen](/docs/guides/status-page).

:::cards
- [Einen Monitor hinzufügen](#einen-monitor-hinzufügen): Einen Monitor auf die Seite bringen, mit dem Namen, den Besucher lesen.
- [Gruppen](#gruppen): Die Seite in Abschnitte teilen und diese verschachteln.
- [Monitor-Regeln](#monitore-automatisch-mit-monitor-regeln-hinzufügen): Eine Regel jeden passenden Monitor für Sie hinzufügen lassen.
- [Monitor-Gruppen-Regeln](#monitor-gruppen-automatisch-mit-monitor-gruppen-regeln-hinzufügen): Eine Regel jede passende Monitor-Gruppe für Sie hinzufügen lassen.
- [Gruppen aus CSV importieren](#gruppen-aus-csv-importieren): Eine tiefe Hierarchie in einem Schritt aufbauen.
:::

Besucher beurteilen „liegt es an mir oder an ihnen?“ anhand dieser Zeilen; benennen Sie sie also so, wie Kunden über Ihr Produkt sprechen: **Checkout API**, nicht `prod-checkout-lb-healthcheck-us-east-1`.

## Wie ein Status die Seite hinaufwandert

Jede Zeile zeigt den aktuellen Status ihres Monitors. Jede Ebene darüber zeigt den schlechtesten Status von allem darunter, wobei der schlechteste Status der mit der höchsten Priorität unter den Monitorstatus Ihres Projekts ist.

```mermaid title="Wie der Status eines Monitors den Seitenkopf erreicht"
flowchart TB
    subgraph Rows["Ressourcenzeilen"]
        direction LR
        M["Monitor:<br/>sein eigener Status"]
        MG["Monitor-Gruppe:<br/>der schlechteste ihrer Monitore"]
    end
    Rows --> G["Gruppenüberschrift:<br/>schlechtester Status darunter"]
    G --> P["Übergeordnete Gruppe:<br/>schlechtester Status darunter"]
    Rows --> O["Banner des Gesamtstatus:<br/>schlechtester Status der Seite"]
```

Eine Ressource entscheidet über mehr als die Farbe ihrer Zeile:

- **Archivierte Monitore werden nicht angezeigt.** Ein archivierter Monitor wird nicht mehr geprüft, sein letzter Status ist also eingefroren; die Seite lässt seine Zeile weg (und lässt ihn aus dem Status einer Monitor-Gruppe heraus), statt diesen eingefrorenen Status so zu zeigen, als wäre er aktuell. Die Zeile bleibt erhalten, sodass sie wieder erscheint, sobald Sie den Monitor aus dem Archiv holen.
- **Ein Monitor mit ausgeschalteter Überwachung zeigt Nicht überwacht.** Nichts prüft ihn, der Status, den er zuletzt hatte, sagt jetzt also nichts: Seine Zeile zeigt **Nicht überwacht** in Grau und zählt weder für die Gruppe darüber noch für das Banner mit dem Gesamtstatus. Seine Verlaufsbalken behalten seinen Verlauf bis zum Ausschalten seiner Überwachung und lassen die Zeit danach aus: Ein Tag, an dem sie aus war, zeigt **Nicht überwacht** statt keiner Daten, und ein Tag, an dem sie teilweise aus war, sagt, wie lange. Eine Monitor-Gruppe zählt nur ihre Monitore mit eingeschalteter Überwachung und zeigt **Nicht überwacht**, wenn sie für alle ausgeschaltet ist; ihre Balken und ihre Verfügbarkeit lassen bei jedem Monitor die Zeit mit ausgeschalteter Überwachung aus, und ein Tag, an dem sie für alle aus war, zeigt ebenfalls **Nicht überwacht**. Wird nichts auf der Seite überwacht, sagt das Banner das. Balken und Verfügbarkeit lassen ebenso die Zeit heraus, in der ein von Hand gemeldeter Vorfall oder ein Wartungsereignis einen Monitor pausiert hat, ohne ihn in einen Status zu setzen: Sein Status war nur, was seine letzte Prüfung sah, und ein Tag, den eine solche Pause herausgelassen hat, zeigt **Durch einen Vorfall pausiert** oder **Wegen geplanter Wartung pausiert** statt **Nicht überwacht**. Hat der Vorfall oder das Ereignis den Monitor in einen Status gesetzt, zählt die Pause als dieser Status. Siehe [Überwachung, während ein Vorfall offen ist](/docs/incidents/declaring-incidents#überwachung-während-ein-vorfall-offen-ist) und [Was ein Ereignis beeinflusst](/docs/scheduled-maintenance/index#was-ein-ereignis-beeinflusst).
- **Ein Monitor, den noch nichts geprüft hat, zeigt Noch nicht überwacht.** Jeder Monitor beginnt in einem betriebsbereiten Status, bis seine erste Prüfung zurückkommt, zeigt seine Zeile also **Noch nicht überwacht** in Grau statt dieses Status und zählt weder für die Gruppe darüber noch für das Banner mit dem Gesamtstatus. Eine Monitor-Gruppe lässt ihre Monitore, die noch nichts geprüft hat, aus ihrem Status heraus und zeigt **Noch nicht überwacht**, wenn noch keiner von ihnen geprüft wurde. Seine Verlaufsbalken und seine Verfügbarkeit beginnen ebenfalls mit der ersten Prüfung: Ein Tag davor zeigt keine Daten, keinen Tag in Betrieb, und eine Ressource, die noch nicht geprüft wurde, zeigt einen Gedankenstrich als Verfügbarkeit und bleibt bei der Verfügbarkeit der Gruppe darüber und beim Prozentsatz der Gesamtverfügbarkeit außen vor. Ein Status, den ein Vorfall oder eine Person vor der ersten Prüfung gesetzt hat, wird so gezeigt und in der Verfügbarkeit gezählt, wie er ist. Wurde noch nichts auf der Seite geprüft, sagt das Banner das.
- **Ressourcen entscheiden, welche Vorfälle die Seite zeigt.** Ein Vorfall erscheint hier, und die Abonnenten der Seite erfahren davon, wenn einer der Monitore des Vorfalls eine Ressource auf der Seite ist, direkt oder über eine Monitor-Gruppe. Stellen Sie denselben Monitor auf mehrere Seiten, erreichen seine Vorfälle alle davon, sofern ein Vorfall nicht auf einige dieser Seiten beschränkt ist. Siehe [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience).
- **Die Zeile einer Monitor-Gruppe steht für jeden Monitor darin, auch für Abonnenten.** Auf einer Seite, auf der Abonnenten Ressourcen wählen können, erfährt jemand, der eine Monitor-Gruppe abonniert, von Vorfällen, Wartungsereignissen und Ankündigungen zu jedem Monitor der Gruppe, als hätte er diesen Monitor gewählt. Siehe [Abonnenten & Ankündigungen](/docs/status-pages/subscribers#abonnenten-ressourcen-und-ereignistypen-wählen-lassen).

## Der Bildschirm Ressourcen

Der Eintrag heißt **Ressourcen** in Projekten mit eingeschalteten Monitor-Gruppen und **Monitore** in den übrigen; es ist derselbe Bildschirm. Gruppen hatten früher eine eigene Seite, und die alte Adresse `/groups` öffnet jetzt diesen Bildschirm.

Der Bildschirm ist zweigeteilt:

| Teil | Was er enthält |
| ---- | ------------- |
| **Gruppennavigator** (links) | Jede Gruppe der Seite als Baum, mit einem Feld **Gruppen durchsuchen...** darüber und einer Zählung darunter, etwa `3 groups · 12 resources`. Eine lange Liste endet mit einer Schaltfläche **Show N more of M**. |
| **Seitenanfang** | Die erste Zeile des Navigators: Ressourcen ohne Gruppe, die Besucher zuerst sehen, über jeder Gruppe. Auf einer Seite ohne Gruppen heißt der rechte Bereich stattdessen **Alle Ressourcen**. |
| **Ressourcenbereich** (rechts) | Die Ressourcen der gewählten Gruppe. Sein Kopf enthält **Gruppe bearbeiten**, die primäre Schaltfläche **Monitor hinzufügen** und ein Menü **Weitere Aktionen**. |
| Kartenkopf | **Neue Gruppe** und ein Drei-Punkte-Menü mit **Gruppen aus CSV importieren** und **Aktualisieren**. |

**Leere Zustände sagen Ihnen, was zu tun ist.** Eine leere Gruppe zeigt **Hier gibt es noch keine Monitore** mit **Monitor hinzufügen**, **Mehrere hinzufügen** und, nur solange die Seite noch gar keine Gruppen hat, **Gruppe erstellen**. Eine Suche ohne Treffer zeigt **Keine Ressourcen entsprechen Ihrer Suche**.

## Einen Monitor hinzufügen

:::steps
### Wählen, wohin die Zeile kommt

Wählen Sie im Gruppennavigator die Gruppe, zu der die Ressource gehört, oder **Seitenanfang** für eine Zeile ohne Gruppe.

### Auf Monitor hinzufügen klicken

Der Dialog **Add a monitor to {group}** öffnet sich. Er besteht aus einer Seite.

### Den Monitor wählen

Wählen Sie ihn in **Monitor** (Platzhalter **Überwachung auswählen**). **Anzeigename**, der Text, den Besucher lesen, wird mit dem Namen des Monitors gefüllt und folgt, wenn Sie einen anderen Monitor wählen, bis Sie einen eigenen Namen eingeben. Er wird getrennt vom Namen des Monitors gespeichert; eine Umbenennung hier ändert also nichts an der Überwachung.

### Die Anzeigeoptionen festlegen, wenn Sie möchten

**Weitere Felder** ist eingeklappt. Es enthält **Beschreibung** (optionales Markdown unter der Zeile, gut für einen Satz, der erklärt, was der Dienst eigentlich tut; ein Bild darin wird jedem Besucher gezeigt) und die [Anzeigeoptionen](#anzeigeoptionen-einer-ressource). Lassen Sie es geschlossen, erhält die Ressource deren Standardwerte.

### Die Ressource speichern

Klicken Sie auf **Monitor hinzufügen**. Die Zeile erscheint in der Gruppe und auf der Statusseite.
:::

In einer Rastergruppe fragt der Dialog über **Weitere Felder** außerdem nach der Zeile und der Spalte, in die der Monitor kommt; siehe [Listenlayout oder Rasterlayout](#listenlayout-oder-rasterlayout).

> [!TIP]
> Um mehrere Prüfungen als eine Zeile zu zeigen, fügen Sie eine [Monitor-Gruppe](/docs/monitor/monitor-groups) hinzu. Ist der Schalter **Monitor-Gruppen** eingeschaltet (**Projekteinstellungen** > **Grundlegend** > **Produkte**, der speichert, sobald Sie ihn umlegen), steht unter der Auswahlliste ein Link **Fügen Sie stattdessen eine Monitor-Gruppe hinzu.** Klicken Sie darauf, und aus **Monitor** wird **Monitor-Gruppe** (**Überwachungsgruppe auswählen**); **Fügen Sie stattdessen einen Monitor hinzu.** schaltet zurück.

**Ressource bearbeiten**, der Stift an einer Zeile, öffnet sich auf dem, was die Zeile zeigt: die Zeile einer Monitor-Gruppe auf **Monitor-Gruppe**, mit der Gruppe ausgewählt, und die Zeile eines Monitors auf **Monitor**. Ist der Schalter **Monitor-Gruppen** an, lautet der Link unter der Auswahlliste **Zeigen Sie stattdessen einen Monitor an.** in der Zeile einer Gruppe und **Zeigen Sie stattdessen eine Monitor-Gruppe an.** in der eines Monitors. Er tauscht die Auswahlliste nur in diesem Dialog, und das Speichern richtet die Zeile stattdessen auf das, was Sie gewählt haben. **Anzeigename** folgt der neuen Auswahl, solange er noch der Name dessen ist, was die Zeile zeigte, und bleibt, wie er ist, wenn Sie die Zeile umbenannt haben. In der Liste sagt die Zeile einer Gruppe, deren Anzeigename der eigene Name der Gruppe ist, **Wie der Name der Monitor-Gruppe**.

### Mehrere auf einmal hinzufügen

**Mehrere hinzufügen** (auch **Mehrere Monitore hinzufügen** im Menü **Weitere Aktionen**) öffnet **Mehrere Monitore hinzufügen**. Auch das ist eine einzige Seite: eine Mehrfachauswahl **Monitore**, dann dieselben eingeklappten **Weitere Felder**, deren Anzeigeoptionen für jeden gewählten Monitor gelten. Jede Ressource übernimmt Anzeigenamen und Beschreibung von ihrem Monitor, und **Monitore hinzufügen** fügt sie alle hinzu. Das ist der schnellste Weg, eine neue Seite zu befüllen.

Die Mehrfachauswahl hat einen Reiter **Beschriftungen**: Klicken Sie auf eine Beschriftung, und jeder Monitor, der sie trägt, wird auf einmal gewählt.

Monitor-Gruppen fügen Sie genauso hinzu. Ist der Schalter **Monitor-Gruppen** an, hat **Weitere Aktionen** auch **Mehrere Monitor-Gruppen hinzufügen**, das **Mehrere Monitor-Gruppen hinzufügen** öffnet: eine Mehrfachauswahl **Monitor-Gruppen**, dann dieselben eingeklappten **Weitere Felder**. Jede Ressource übernimmt Anzeigenamen und Beschreibung von ihrer Monitor-Gruppe, und **Monitor-Gruppen hinzufügen** fügt sie alle hinzu; eine Monitor-Gruppe, die schon auf der Seite ist, bleibt, wie sie ist, und steht unter **Bereits hinzugefügt**. Der Link unter der Mehrfachauswahl, **Fügen Sie stattdessen Monitor-Gruppen hinzu.** oder **Fügen Sie stattdessen Monitore hinzu.**, wechselt zwischen den beiden Dialogen und behält die Anzeigeoptionen, die Sie eingestellt haben. In einer leeren Gruppe öffnet **Mehrere hinzufügen** mit Monitor-Gruppen, wenn **Monitor hinzufügen** auf sie umgestellt wurde.

### Zweimal nach Beschriftung hinzuzufügen ist sicher

Eine Statusseite führt einen Monitor nur einmal. Das Hinzufügen ist idempotent: Wählen Sie dieselbe Beschriftung erneut, nachdem Sie ein paar neue Monitore damit versehen haben, kommen nur die neuen hinzu – die Monitore, die schon auf der Seite sind, bleiben genau so, wie sie sind, mit dem Anzeigenamen und den Optionen, die Sie ihnen gegeben haben.

Die Zusammenfassung am Ende des Massenhinzufügens sagt das: Hinzugefügte Monitore stehen unter **Hinzugefügt**, die schon vorhandenen unter **Bereits hinzugefügt**. Nichts wird als Fehler gemeldet, und für sie wird nichts geschrieben.

Dieselbe Regel gilt überall, wo eine Ressource entsteht. Einen Monitor, der schon auf der Seite ist, über das Formular für einen einzelnen Monitor hinzuzufügen oder eine bestehende Ressource im Bearbeitungsformular auf ihn zu richten, wird mit *„This monitor is already added to this status page“* abgelehnt – auch wenn die bestehende Ressource in einer anderen Gruppe liegt, denn ein Besucher sähe den Monitor trotzdem zweimal. Um einen Monitor in einer anderen Gruppe zu zeigen, löschen Sie seine bestehende Ressource und fügen ihn dort hinzu, wo Sie ihn haben wollen.

Eine Ressource zeigt einen Monitor oder eine Monitor-Gruppe, nie beides und nie keins von beiden. Richten Sie eine Ressource auf das eine, wird das andere geleert, so dass eine Zeile in einer einzigen Änderung von einem Monitor zu einer Monitor-Gruppe wechselt. Über die API wird eine Ressource, die beides nennt, mit *„A status page resource shows a monitor or a monitor group, not both. Send one of them.“* abgelehnt, und eine, die keins von beiden nennt, oder eine Änderung, die ihr keins von beiden ließe, mit *„A status page resource needs a monitor or a monitor group to show“*.

## Anzeigeoptionen einer Ressource

Der Abschnitt **Weitere Felder** ist im Formular für einen einzelnen Monitor und im Massendialog derselbe. Er beginnt in beiden eingeklappt, und auch unter **Ressource bearbeiten**, wo sein eingeklappter Kopf zeigt, was darin nicht auf dem Standard steht. Alles hier gilt pro Ressource: Zwei Zeilen derselben Gruppe können unterschiedlich eingerichtet sein.

| Feld | Standard | Was es tut |
| ----- | ------- | ------------ |
| **Tooltip** (`displayTooltip`) | Leer | Wird auf Ihrer Statusseite als Tooltip neben der Ressource gezeigt. Nutzen Sie es für den Geltungsbereich: „Kunden in den USA und der EU“. |
| **Aktuellen Ressourcenstatus anzeigen** (`showCurrentStatus`) | An | Zeigt den aktuellen Status, etwa betriebsbereit, eingeschränkt oder offline, neben der Zeile. |
| **Verfügbarkeit % anzeigen** (`showUptimePercent`) | Aus | Zeigt einen Verfügbarkeitsprozentsatz neben der Ressource. |
| **Verfügbarkeitsgenauigkeit auswählen** (`uptimePercentPrecision`) | Eine Nachkommastelle | Erscheint, sobald **Verfügbarkeit % anzeigen** an ist, und ist dann Pflicht. |
| **Statusverlaufsdiagramm anzeigen** (`showStatusHistoryChart`) | An | Zeigt die tageweisen Verlaufsbalken der Verfügbarkeit für die Ressource. |

**Anzeigename** (`displayName`) und **Beschreibung** (`displayDescription`) dienen ebenfalls nur der Anzeige: Sie ändern nie den Monitor selbst.

## Verfügbarkeitsprozente und Verlaufsdiagramme

**Verfügbarkeit % anzeigen** und **Statusverlaufsdiagramm anzeigen** lesen beide eine seitenweite Einstellung: wie viele Tage sie abdecken. Das ist **Verfügbarkeitsverlauf** in der Karte **Was Ihre Statusseite zeigt** unter **Statusseiten → Ihre Seite → Erweitert → Einstellungen**. Sie akzeptiert 1 bis 90 Tage und steht standardmäßig auf 90. Schalten Sie die Schalter also pro Ressource ein und legen Sie das Fenster einmal für die ganze Seite fest.

**Die Genauigkeit ist eine Abwägung.** **Verfügbarkeitsgenauigkeit auswählen** bietet `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` und `99.999% (Three Decimal)`. Mehr Nachkommastellen wirken genau und laden zu Diskussionen über die dritte ein; wenn Sie ein SLA mit drei Neunen veröffentlichen, passen Sie sich daran an und nicht mehr.

Gruppen haben ihre eigenen Kopien dieser Schalter (siehe unten), sodass eine Gruppe einen zusammengefassten Prozentsatz zeigen kann, während die Monitore darin still bleiben, oder umgekehrt.

Die Farben der Balken des Verlaufsdiagramms werden unter **Weitere Einstellungen** auf der Seite **Darstellung** festgelegt, und welche Monitorstatus als „ausgefallen“ zählen, in **Zählt als Ausfallzeit**, in der Karte **Was Ihre Statusseite zeigt** unter **Einstellungen** – beides erklärt [Statusseiten – Branding & Domains](/docs/status-pages/branding-and-domains).

Jeder Balken ist ein Tag. Zeigen Sie auf einen Balken oder klicken Sie ihn an (auf dem Telefon antippen, mit der Tastatur Enter drücken), um den Tag zu lesen: seine Verfügbarkeit, wie lange jeder Status dauerte, die an diesem Tag gemeldeten Vorfälle und die geplante Wartung, die an ihm lief, jeweils mit einem Link auf ihre eigene Seite. Auf einer Seite, die Episoden, aber keine Vorfälle zeigt, listet der Tag stattdessen die Episode auf, zu der jeder seiner Vorfälle gehört, jede nur einmal, mit einem Link auf die Seite der Episode. Ein Tag mit geplanter Wartung trägt oben an seinem Balken einen blauen Streifen, und solange ein Ereignis läuft, steht neben dem Namen jeder Ressource seiner Monitore „In Wartung“. Wartung ändert weder die Farbe eines Balkens noch die Verfügbarkeit, die beide aus den Status des Monitors kommen. Ein Ereignis mit einem **Monitor-Status ändern in** zählt seine Zeit als diesen Status: Damit geplante Arbeit als verfügbar zählt, geben Sie ihm einen Status, der nicht zu den Status unter **Zählt als Ausfallzeit** der Seite gehört. Ein Ereignis ohne einen solchen lässt seine Zeit aus den Balken und der Verfügbarkeit heraus, so wie Zeit mit ausgeschalteter Überwachung herausgelassen wird: Nichts hat den Monitor geprüft, der Status, in dem er belassen wurde, sagt also nichts über die Arbeit. Ein Tag, den sie füllt, zeigt **Wegen geplanter Wartung pausiert** statt **Nicht überwacht**. Siehe [Was ein Ereignis beeinflusst](/docs/scheduled-maintenance/index#was-ein-ereignis-beeinflusst).

Jeder Balken ist ein Tag in der eigenen Zeitzone des Lesers, derselben, in der die Seite alle anderen Zeiten anzeigt, sodass der letzte Balken sein heutiger Tag ist. Der Balken einer Monitor-Gruppe zeigt, wie lange die Gruppe selbst an diesem Tag in jedem Status war: In jedem Moment hat die Gruppe den schlechtesten Status ihrer Monitore, sodass sich die Status eines Tages zu der Zeit addieren, in der mindestens einer ihrer Monitore geprüft wurde, und nie zu mehr als dem Tag.

**Servicezeiten.** Die Verfügbarkeit wird rund um die Uhr gemessen, sofern Sie der Seite keine Servicezeiten geben, etwa Montag bis Samstag von 08:00 bis 20:00, unter **Weitere Einstellungen** → **Servicezeiten** auf derselben Seite **Einstellungen**. Jeder Prozentsatz und jeder Balken gilt dann nur für diese Zeiten, und eine Zeile über den Ressourcen sagt den Besuchern, welche das sind. Jeder Balken ist ein Tag in der Zeitzone der Servicezeiten, für jeden Besucher derselbe. Ein Tag ohne sie, etwa ein geschlossener Sonntag oder ein Feiertag, hat einen grauen Balken mit dem Text **Außerhalb der Servicezeiten**: weder verfügbar noch ausgefallen, und seine Vorfälle stehen weiterhin da. Prüfungen, Vorfälle, Warnungen und Benachrichtigungen an Abonnenten laufen rund um die Uhr weiter. SLOs haben eigene [Servicezeiten](/docs/slo/introduction#servicezeiten).

## Gruppen

Die meisten Gruppen brauchen nur einen Namen.

:::steps
### Auf Neue Gruppe klicken

**Neue Statusseitengruppe erstellen** öffnet sich: zwei Felder, dann zwei eingeklappte Abschnitte.

### Die Gruppe benennen

Geben Sie den **Gruppenname** ein: die Abschnittsüberschrift, die Besucher sehen.

### Verschachteln, wenn sie in eine andere Gruppe gehört

Wählen Sie eine **Übergeordnete Gruppe**, oder belassen Sie sie bei **Keine übergeordnete Gruppe (oberste Ebene)**. **Untergruppe hinzufügen** in den Menüs einer Gruppe füllt das für Sie aus.

### Die Gruppe erstellen

Klicken Sie auf **Statusseitengruppe erstellen**. Die Gruppe erscheint im Navigator, bereit für Monitore.
:::

Die beiden Felder sind **Gruppenname** (`name`) und **Übergeordnete Gruppe** (`parentStatusPageGroupId`). Die beiden eingeklappten Abschnitte enthalten alles andere:

- **Layout** – sein eingeklappter Kopf zeigt **Liste** oder **Raster**. Er enthält **Ansichtsmodus** und die Achsen eines Rasters (siehe [Listenlayout oder Rasterlayout](#listenlayout-oder-rasterlayout)) und öffnet sich bei einer Rastergruppe von selbst.
- **Weitere Felder** – die Kopien der Ressourcenoptionen auf Gruppenebene:
  - **Gruppenbeschreibung** (`description`) – optionales Markdown, unter der Überschrift gezeigt. Ein Bild darin wird jedem Besucher gezeigt.
  - **Auf Statusseite standardmäßig erweitern** (`isExpandedByDefault`) – standardmäßig an: ob der Abschnitt für Besucher geöffnet oder zugeklappt beginnt.
  - **Aktuellen Gruppenstatus anzeigen** (`showCurrentStatus`) – standardmäßig an. Zeigt einen Status neben der Gruppenüberschrift.
  - **Statusaggregation** (`statusAggregation`) – standardmäßig **Schlechtester Status**: wie die Gruppe die Status ihrer Ressourcen zusammenfasst (**Schlechtester Status**, **Teilausfall**, **Offline-Schwellenwert** oder **Bester Status**), mit **Offline-Schwellenwert (%)** (`offlineThresholdPercent`), sobald **Offline-Schwellenwert** gewählt ist.
  - **Verfügbarkeit % anzeigen** (`showUptimePercent`) – standardmäßig aus, mit **Verfügbarkeitsgenauigkeit auswählen**, sobald es an ist.

Um eine Gruppe zu ändern, verwenden Sie **Gruppe bearbeiten** im Kopf des Bereichs oder **Gruppe bearbeiten** im Zeilenmenü des Navigators: **Statusseitengruppe bearbeiten** öffnet sich, mit einer Schaltfläche **Änderungen speichern**. Der Kopf des Bereichs zeigt Chips für die Einstellungen, die an sind – **Raster**, **Standardmäßig eingeklappt**, **Verfügbarkeit %** –, sodass Sie sehen, wie eine Gruppe eingerichtet ist, ohne das Formular zu öffnen.

### Eine Gruppe verwalten

| Wo | Aktionen |
| ----- | ------- |
| Das Zeilenmenü des Navigators | **Gruppe bearbeiten**, **Nach oben verschieben**, **Nach unten verschieben**, **ID anzeigen**, **Gruppe löschen** |
| Das Menü **Weitere Aktionen** des Bereichs | **Diese Gruppe bearbeiten**, **Untergruppe hinzufügen**, **Gruppe nach oben verschieben**, **Gruppe nach unten verschieben**, **Gruppen-ID anzeigen**, **Aktualisieren**, **Diese Gruppe löschen** |

Eine ohne Namen gespeicherte Gruppe erscheint als **Gruppe ohne Titel** – ein gutes Zeichen, dass Sie etwas eingeben wollten.

## Gruppen verschachteln

Gruppen lassen sich verschachteln: Setzen Sie **Übergeordnete Gruppe** bei der untergeordneten Gruppe, oder verwenden Sie **Untergruppe in dieser Gruppe hinzufügen** im Navigator. Der Hilfetext des Formulars beschreibt die Form, für die es gebaut ist – etwa Unternehmensbereiche › Region › Markt –, und jede Ebene zeigt den zusammengefassten Status und die Verfügbarkeit von allem darunter.

Hat eine Gruppe Untergruppen, zeigt der Ressourcenbereich eine Chip-Zeile **Untergruppen**, die direkt zu jeder davon führt, sodass Sie die Hierarchie durchlaufen können, ohne zum Navigator zurückzukehren.

Verschachtelung lohnt sich auf großen Seiten: bei einem Hosting-Anbieter mit Regionen innerhalb von Produkten oder bei einem Händler mit Märkten innerhalb von Geschäftsbereichen. Auf einer Seite mit zwölf Monitoren ist eine flache Ebene freundlicher.

## Listenlayout oder Rasterlayout

Der Abschnitt **Layout** des Gruppenformulars legt den **Ansichtsmodus** (`viewMode`) der Gruppe fest, der bestimmt, wie die Gruppe auf der Statusseite erscheint.

| Wenn Sie … wollen | Wählen Sie |
| --------------- | ---- |
| eine einfache senkrechte Liste von Diensten zeigen, einer pro Zeile | **Liste** (der Standard) |
| denselben Dienst über mehrere Regionen oder Mandanten als Matrix zeigen | **Raster** |

Wählen Sie **Raster**, erscheinen vier weitere Felder:

| Feld | Was Sie eingeben |
| ----- | ------------- |
| **Beschriftung der Zeilenachse** | Den Namen der Zeilendimension, Platzhalter `Service`. |
| **Werte der Zeilenachse** | Die Zeilen, einzeln hinzugefügt mit **Add Row** (Platzhalter `e.g. Auth`). |
| **Beschriftung der Spaltenachse** | Die Spaltendimension, Platzhalter `Region`. |
| **Werte der Spaltenachse** | Die Spalten, hinzugefügt mit **Add Column** (Platzhalter `e.g. US-East`). |

Jeder Monitor einer Rastergruppe sitzt in einer Zelle; **Monitor hinzufügen** und der Massendialog fragen daher neben dem Monitor nach Zeile und Spalte, mit Ihren eigenen Achsenbeschriftungen.

> [!IMPORTANT]
> Richten Sie die Achsen ein, bevor Sie Monitore hinzufügen. Eine Rastergruppe ohne Zeilen oder Spalten zeigt einen Hinweis, dass es noch keinen Platz für einen Monitor gibt, mit einer Schaltfläche **Raster einrichten**, die das Formular der Gruppe auf ihrem Abschnitt **Layout** öffnet, und ihre Schaltfläche **Monitor hinzufügen** fehlt, bis Sie das tun.

## Ordnen, was Besucher sehen

Die Reihenfolge legen Sie fest, nicht das Alphabet:

| Was | Wie Sie es umordnen |
| ---- | ------------------ |
| Ressourcen innerhalb einer Gruppe | Ziehen Sie eine Zeile. Der Bereich sagt es: **Ziehen Sie eine Zeile, um die Reihenfolge zu ändern, die Besucher sehen**. |
| Gruppen untereinander | **Nach oben verschieben** / **Nach unten verschieben** im Zeilenmenü des Navigators oder **Gruppe nach oben verschieben** / **Gruppe nach unten verschieben** unter **Weitere Aktionen**. |
| Ressourcen ohne Gruppe | Sie stehen unter **Seitenanfang** und immer über jeder Gruppe; setzen Sie also das eine, das jeder prüft, dorthin. |

**Zwei Fälle, in denen das Ziehen aus ist.** Eine Suche im Feld **Search in {group}...** schaltet das Umordnen aus – der Bereich sagt `N of M shown · drag to reorder is off while filtering` –; leeren Sie also zuerst die Suche. Und Rastergruppen werden nie durch Ziehen umgeordnet, weil sich der Platz eines Monitors aus seiner Zeile und Spalte ergibt.

Setzen Sie Ihren meistgefragten Dienst nach oben. Besucher, die während eines Ausfalls auf die Seite kommen, hören meist nach dem ersten Bildschirm auf zu lesen.

## Monitore automatisch mit Monitor-Regeln hinzufügen

Eine Monitor-Regel fügt der Seite Monitore für Sie hinzu: Beschreiben Sie die Monitore einmal, und jeder passende Monitor landet in der Gruppe, die Sie gewählt haben. Sie finden sie unter **Regeln → Monitor-Regeln**, direkt unter Ressourcen im Seitenmenü der Seite.

:::steps
### Monitor-Regeln öffnen

Öffnen Sie die Statusseite, wählen Sie **Monitor-Regeln** im Abschnitt **Regeln** ihres Seitenmenüs (klicken Sie auf den Titel des Abschnitts, falls er eingeklappt ist) und klicken Sie auf **Monitor-Regel erstellen**.

### Sagen, auf welche Monitore sie passt

Fügen Sie unter **Übereinstimmung** mindestens eine Bedingung zu **Überwachungs-Beschriftungen** (ein Monitor mit einer davon passt), **Überwachungsname** oder **Überwachungsbeschreibung** hinzu. Bei zwei oder mehr Bedingungen wählen Sie, ob ein Monitor alle oder nur eine davon erfüllen muss. Die beiden Muster nehmen einen regulären Ausdruck ohne Beachtung der Groß-/Kleinschreibung (`^api-.*`) oder einen Platzhalter `*` (`*checkout*`); `.*` passt auf jeden Monitor.

### Die Gruppe wählen

Wählen Sie unter **Gruppe** die Option **Monitore hinzufügen zu**, oder lassen Sie es leer, um die Monitore am Seitenanfang hinzuzufügen. Der **Name** der Regel wird daraus gefüllt, etwa „Monitore zu Website hinzufügen“, bis Sie einen eigenen Namen eingeben. **Weitere Felder** enthält dieselben Anzeigeoptionen wie bei einer Ressource und die **Beschreibung** der Regel; bei einer Regel beginnt **Verfügbarkeit % anzeigen** eingeschaltet.

### Die Regel speichern

Die Regel läuft sofort gegen jeden bereits vorhandenen Monitor, und die Liste zeigt die Gruppe, der sie Monitore hinzufügt, unter **Fügt Monitore hinzu zu**. Eine neue Regel ist eingeschaltet: Ihr Schalter **Aktiviert** steht in ihrem Bearbeitungsformular.
:::

Danach läuft eine Regel für einen Monitor erneut, sobald einer erstellt wird oder sich seine Beschriftungen, sein Name oder seine Beschreibung ändern. Eine Regel entfernt nur die Ressourcen, die sie hinzugefügt hat: Sie auszuschalten oder zu löschen nimmt diese von der Seite, und ein Monitor, den Sie von Hand hinzugefügt haben, wird nie angefasst. Ein Monitor, der schon auf der Seite ist, wird nie ein zweites Mal hinzugefügt.

## Monitor-Gruppen automatisch mit Monitor-Gruppen-Regeln hinzufügen

Wenn in Ihrem Projekt Monitor-Gruppen aktiviert sind, leistet eine Monitor-Gruppen-Regel für Monitor-Gruppen, was eine Monitor-Regel für Monitore leistet: Jede passende Monitor-Gruppe wird als eine Zeile der Gruppe hinzugefügt, die Sie gewählt haben. Sie finden sie unter **Regeln → Monitor-Gruppen-Regeln**, unter Monitor-Regeln im Seitenmenü der Seite.

:::steps
### Monitor-Gruppen-Regeln öffnen

Öffnen Sie die Statusseite, wählen Sie **Monitor-Gruppen-Regeln** im Abschnitt **Regeln** ihres Seitenmenüs und klicken Sie auf **Monitor-Gruppen-Regel erstellen**.

### Sagen, auf welche Monitor-Gruppen sie passt

Fügen Sie unter **Übereinstimmung** mindestens eine Bedingung zu **Beschriftungen der Monitor-Gruppe** (eine Monitor-Gruppe mit einer davon passt) oder **Name der Überwachungsgruppe** hinzu. Der Name nimmt einen regulären Ausdruck ohne Beachtung der Groß-/Kleinschreibung (`^team-.*`) oder einen Platzhalter `*` (`*checkout*`); `.*` passt auf jede Monitor-Gruppe.

### Wählen, wohin die Monitor-Gruppen kommen

Wählen Sie unter **Gruppe** die Option **Monitor-Gruppen hinzufügen zu**, oder lassen Sie es leer, um die Monitor-Gruppen am Seitenanfang hinzuzufügen. Der **Name** der Regel wird daraus gefüllt, etwa „Monitor-Gruppen zu Website hinzufügen“. **Weitere Felder** enthält dieselben Anzeigeoptionen wie bei einer Monitor-Regel.

### Die Monitor-Gruppen-Regel speichern

Die Regel läuft sofort gegen jede bereits vorhandene Monitor-Gruppe. Jede Zeile, die sie hinzufügt, wird nach ihrer Monitor-Gruppe benannt.
:::

Danach läuft eine Regel für eine Monitor-Gruppe erneut, sobald eine erstellt wird oder sich ihre Beschriftungen oder ihr Name ändern. Wie bei Monitor-Regeln entfernt eine Regel nur die Zeilen, die sie hinzugefügt hat, und eine Monitor-Gruppe, die schon auf der Seite ist, wird nie ein zweites Mal hinzugefügt. In Terraform ist die Regel die Ressource `oneuptime_status_page_monitor_group_rule`, und eine Zeile, die sie hinzugefügt hat, nennt sie in `status_page_monitor_group_rule_id`.

## Gruppen aus CSV importieren

Eine tiefe Hierarchie von Hand aufzubauen ist mühsam. **Gruppen aus CSV importieren** im Drei-Punkte-Menü des Kartenkopfs öffnet den Dialog **Gruppen aus CSV importieren**.

:::steps
### Die Vorlage herunterladen

Klicken Sie auf **CSV-Vorlage herunterladen**, um `status-page-groups-template.csv` zu erhalten.

### Sie ausfüllen

Eine Zeile pro Gruppe. Nur `name` ist Pflicht; die Spalten stehen unten.

### Hochladen und Vorschau ansehen

Klicken Sie auf **CSV-Datei auswählen**, wählen Sie Ihre Datei und dann **Importvorschau**, um zu prüfen, was angelegt wird, bevor etwas geschrieben wird.

### Importieren

Starten Sie den Import. Eine Tabelle **Importergebnisse** führt jede Zeile als **Erstellt**, **Fehlgeschlagen** oder **Übersprungen** auf, mit dem Grund, sodass eine fehlerhafte Zeile nie stillschweigend verschwindet.
:::

| Spalte | Was sie festlegt |
| ------ | ------------ |
| `name` | Den Gruppennamen. Pflicht. |
| `parentName` | Den Namen der Gruppe, in der diese verschachtelt ist. |
| `description` | Die Gruppenbeschreibung. |
| `isExpandedByDefault` | Ob der Abschnitt für Besucher geöffnet beginnt. |
| `showCurrentStatus` | Ob neben der Gruppenüberschrift ein Status erscheint. |
| `showUptimePercent` | Ob neben der Gruppe ein Verfügbarkeitsprozentsatz erscheint. |
| `uptimePercentPrecision` | Wie viele Nachkommastellen dieser Prozentsatz hat. |
| `viewMode` | `List` oder `Grid`. |
| `rowAxisLabel` | Den Namen der Zeilendimension, für eine Rastergruppe. |
| `rowAxisValues` | Die Zeilenwerte, für eine Rastergruppe. |
| `columnAxisLabel` | Den Namen der Spaltendimension, für eine Rastergruppe. |
| `columnAxisValues` | Die Spaltenwerte, für eine Rastergruppe. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` oder `Best Status`. |
| `offlineThresholdPercent` | Offline-Prozentsatz (1 bis 100), wenn `statusAggregation` gleich `Threshold` ist. |

Der Import legt Gruppen an, keine Ressourcen: Fügen Sie danach Monitore mit **Monitor hinzufügen**, **Mehrere hinzufügen** oder einer Monitor-Regel hinzu.

## Fehlerbehebung

:::details „This monitor is already added to this status page“
Eine Seite führt jeden Monitor nur einmal, auch über Gruppen hinweg. Der Monitor hat schon eine Ressource, vielleicht in einer anderen Gruppe oder von einer Monitor-Regel hinzugefügt. Suchen Sie ihn im Navigator, löschen Sie diese Ressource und fügen Sie den Monitor dort hinzu, wo Sie ihn haben wollen.
:::

:::details „A status page resource needs a monitor or a monitor group to show“
Die API, Terraform oder ein Skript hat eine Ressource ohne Monitor und ohne Monitor-Gruppe gesendet, oder eine Änderung, die das leert, was sie zeigt. Senden Sie `monitorId` oder `monitorGroupId`, eines von beiden. Um eine Ressource auf die andere Art zu richten, senden Sie das Neue in derselben Änderung: Das Alte wird geleert. Ressourcen, die vor dieser Regel keins von beiden zeigten, wurden Besuchern nie gezeigt, und ein Upgrade löscht sie.
:::

:::details Ein hinzugefügter Monitor erscheint nicht auf der Statusseite
Prüfen Sie, ob der Monitor archiviert ist: Die Zeile eines archivierten Monitors wird weggelassen, bis Sie ihn aus dem Archiv holen. Prüfen Sie auch die Gruppe: Eine Gruppe, die zugeklappt beginnt (**Auf Statusseite standardmäßig erweitern** aus), verbirgt ihre Zeilen, bis ein Besucher sie öffnet.
:::

:::details In einer Rastergruppe gibt es keine Schaltfläche Monitor hinzufügen
Das Raster hat noch keine Zeilen oder Spalten. Klicken Sie auf **Raster einrichten**, fügen Sie im Abschnitt **Layout** die Achsenwerte hinzu, und **Monitor hinzufügen** kommt zurück.
:::

:::details Ich kann keine Zeilen ziehen
Leeren Sie das Feld **Search in {group}...**: Solange der Bereich gefiltert ist, ist das Umordnen aus. Rastergruppen werden nie durch Ziehen umgeordnet.
:::

## Nächste Schritte

:::cards
- [Statusseiten – Branding & Domains](/docs/status-pages/branding-and-domains): Logo, Favicon, Farben des Verlaufsdiagramms und Ihre eigene Domain.
- [Abonnenten & Ankündigungen](/docs/status-pages/subscribers): Wer benachrichtigt wird, wenn sich diese Ressourcen ändern.
- [Eine Statusseite pro Zielgruppe](/docs/status-pages/one-status-page-per-audience): Derselbe Monitor auf vielen Seiten und ein Vorfall, der nur einige davon erreicht.
- [Öffentliche API](/docs/status-pages/public-api): Ressourcen, Gruppen und Verfügbarkeit als JSON lesen.
:::
