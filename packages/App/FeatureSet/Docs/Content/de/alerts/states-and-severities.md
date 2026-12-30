# Warnungsstatus & Schweregrade

Jede Warnung hat einen **Status**, wo Ihr Team mit ihr steht, und einen **Schweregrad**, wie viel sie ausmacht. Status bestimmen, was OneUptime tut: wer noch alarmiert wird, was als aktiv zählt, wann eine Episode behoben ist. Schweregrade ordnen Warnungen, und Regeln können sie abfragen. Diese Seite ist für alle, die sie einrichten oder wissen wollen, warum eine Warnung alarmiert hat oder nicht.

:::cards
- [Die vorangelegten Status](#die-vorangelegten-status): Identifiziert, Bestätigt und Behoben, und was jeder bewirkt.
- [Eigene Status hinzufügen](#eigene-status-hinzufügen): Ein eigener Schritt, etwa „In Untersuchung“.
- [Eine Warnung durch ihre Status bewegen](#eine-warnung-durch-ihre-status-bewegen): Jeder Weg, auf dem sich ein Status ändert.
- [Schweregrade](#die-vorangelegten-schweregrade): Hoch und Low, und eigene hinzufügen.
:::

## So funktioniert es

Die Warnungsstatus eines Projekts bilden eine geordnete Liste, und Warnungen bewegen sich nur nach unten durch sie. Wo ein Status steht, entscheidet, als was eine Warnung in ihm zählt: noch nicht bestätigt, bestätigt oder behoben. Warnungsepisoden durchlaufen dieselbe Liste.

```mermaid title="Warnungen bewegen sich nur nach unten; die Position eines Status bestimmt, als was er zählt"
flowchart TB
    subgraph open["Zählt als<br/>nicht bestätigt"]
        identified["Identifiziert"]
    end
    subgraph working["Zählt als<br/>bestätigt"]
        acknowledged["Bestätigt"]
        investigating["In Untersuchung<br/>(eigener)"]
    end
    subgraph done["Zählt als<br/>behoben"]
        resolved["Behoben"]
        closed["Geschlossen<br/>(eigener)"]
    end
    identified --> acknowledged
    acknowledged --> investigating
    investigating --> resolved
    resolved --> closed
    identified -. "überspringen" .-> resolved
```

Das Modell `AlertState` hat `name`, `description`, `color` und `order`, dazu drei Flags: `isCreatedState`, `isAcknowledgedState` und `isResolvedState`. OneUptime liest die Flags und die Reihenfolge, nie den Namen, deshalb können Sie **Behoben** in „Geschlossen“ umbenennen, ohne dass etwas kaputtgeht. Das Modell `AlertSeverity` hat `name`, `description`, `color` und `order` und keine Flags.

> [!TIP]
> Beide Listen liegen unter **Warnungen → Einstellungen**, das im Seitenmenü zunächst eingeklappt ist: Klappen Sie **Einstellungen** auf, um **Warnungsstatus** und **Warnungsschweregrad** zu finden.

## Die vorangelegten Status

Jedes neue Projekt beginnt mit drei Warnungsstatus, in dieser Reihenfolge:

| Status           | `order` | Flag                  | Farbe     | Bedeutung                                       |
| ---------------- | ------- | --------------------- | --------- | ----------------------------------------------- |
| **Identifiziert** | `1`    | `isCreatedState`      | `#fd625e` | Der Status, in dem neue Warnungen beginnen.     |
| **Bestätigt**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Jemand kümmert sich darum, und die Alarmierung endet. |
| **Behoben**      | `3`     | `isResolvedState`     | `#2ab57d` | Die Warnung ist vorbei und zählt nicht mehr als aktiv. |

Die drei Status mit Flag tragen auf der Einstellungsseite die Markierung **Vordefiniert**. Sie können sie umbenennen, umfärben und verschieben, aber sie behalten ihre Reihenfolge, erstellt vor bestätigt vor behoben, und sie lassen sich nicht löschen: Ihr **Löschen** bleibt gesperrt und sagt, warum. Auch ihre Flags behalten sie: Eine Änderung über die API, Terraform oder einen Workflow, die ein Flag entfernen oder es einem zweiten Status geben würde, wird mit Begründung abgelehnt.

## Was jedes Flag bewirkt

| Flag                  | Was OneUptime damit tut                                                                                                                                                           |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Neue Warnungen beginnen hier, wenn niemand einen anderen Status wählt: jede Warnung, die ein Monitor auslöst, und jede, die mit leerem **Anfangsstatus** erstellt wird.           |
| `isAcknowledgedState` | **Bestätigen** setzt eine Warnung hierher. In diesem Status oder jedem danach zählt die Warnung als bestätigt: Ihre Bereitschaftsrichtlinien alarmieren nicht mehr, und **Bestätigen** wird nicht mehr angeboten. |
| `isResolvedState`     | **Beheben** setzt eine Warnung hierher. In diesem Status oder jedem danach zählt die Warnung als behoben: Sie verlässt **Aktive Warnungen**, ihre Erinnerungen enden, und ihre Episode kann behoben werden. |

## Eigene Status hinzufügen

Ein Status, den Sie hinzufügen, ist ein Schritt, den Ihr Team durchläuft und den die drei vorangelegten nicht benennen: „In Untersuchung“, „Eingedämmt“, „Geschlossen“.

:::steps
### Die Statusliste öffnen

Gehen Sie zu **Warnungen → Einstellungen → Status & Schweregrade → Warnungsstatus**. Die Karte **Warnungsstatus** listet Ihre Status in ihrer Reihenfolge. Jede Zeile zeigt Farbe und Namen, als was eine Warnung in ihr **Zählt als**, und ihre Beschreibung.

### Den Status anlegen

Klicken Sie auf **Warnungsstatus erstellen** und füllen Sie **Name**, **Beschreibung** und **Farbe** aus. Die Farbe ist schon gewählt: eine, die noch kein anderer Status verwendet. Der neue Status wird direkt über dem behobenen Status eingefügt, sodass er Warnungen aktiv hält.

### An seinen Platz ziehen

Ziehen Sie eine Zeile an ihrem Griff, um sie zu verschieben; die neue Reihenfolge wird beim Loslassen gespeichert. Die Spalte **Zählt als** folgt: über dem bestätigten Status ist eine Warnung **Nicht bestätigt**, ab ihm abwärts **Bestätigt** und ab dem behobenen Status abwärts **Behoben**.
:::

Ein Status, den Sie hinzufügen, hat kein Flag, deshalb bedeutet er, wo er steht. Setzen Sie einen Schritt zur Eindämmung zwischen **Bestätigt** und **Behoben** und einen Schritt zur Einordnung über **Bestätigt**. Ein Status unter **Behoben** zählt überall als behoben.

Eine Warnung setzen Sie über den Kopfbereich der Warnung in einen eigenen Status. Sobald die Warnung bestätigt ist, ist die Hauptschaltfläche der nächste Status in Ihrer Reihenfolge, **Als {{state}} markieren**, mit **Beheben** daneben, und der Pfeil an der Hauptschaltfläche listet unter **Status ändern in** jeden weiteren Status nach dem aktuellen auf. Die Bestätigung heißt **Warnung als {{state}} markieren**, mit dem Namen des Status darin.

> [!NOTE]
> In OneUptime Cloud braucht das Hinzufügen oder Ändern von Warnungsstatus und Schweregraden den Plan **Growth** oder höher. Jeder Plan kann sie lesen, verwenden und einen hinzugefügten Status löschen.

## Einen Status auf manche Warnungen beschränken

Manche Schritte gehören nur zu einer Art von Warnung: „Erneuerung beantragt“ bedeutet etwas bei einem ablaufenden Zertifikat und nichts bei einer vollen Festplatte. Geben Sie einem solchen Status eine Beschriftung, dann wird er nur bei Warnungen angeboten, die diese Beschriftung haben.

:::steps
### Den Warnungen die Beschriftung geben

Gehen Sie zu **Warnungen → Regeln → Beschriftungsregeln** und legen Sie eine Regel an. Wählen Sie im Schritt **Übereinstimmung** die Option **Nur Warnungen, die den Bedingungen entsprechen** und setzen Sie die Bedingung auf **Monitortyp**, **Gleich**, **SSL-Zertifikat**. Wählen Sie im Schritt **Beschriftungen** die Beschriftung, die hinzugefügt wird. Eine Regel kann genauso gut auf einen einzelnen Monitor oder auf die Beschriftungen eines Monitors passen: siehe [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules).

### Dem Status die Beschriftung geben

Gehen Sie zu **Warnungen → Einstellungen → Status & Schweregrade → Warnungsstatus** und bearbeiten Sie den Status. Wählen Sie unter **Weitere Felder** die Beschriftung bei **Nur für Warnungen mit diesen Beschriftungen**; von mehreren Beschriftungen braucht eine Warnung nur eine. Die Liste zeigt jetzt die Spalte **Angeboten bei** mit den Beschriftungen jedes Status, oder **Alle Warnungen** bei einem Status ohne Beschriftung.
:::

Einer Warnung ohne die Beschriftung wird der Status nicht mehr angeboten: nicht von den Schaltflächen und dem Fortschrittsbalken auf ihrer Seite, nicht von **Status ändern** in der Liste, nicht auf ihrer Zeitachse und auch nicht in Slack, Microsoft Teams, Mattermost oder der mobilen App. Eine Massenänderung lässt eine solche Warnung, wie sie ist, und sagt, warum. Wenn Sie eine Warnung erstellen, bietet **Anfangsstatus** den Status an, sobald Sie die Beschriftung gewählt haben.

- **Die vordefinierten Status gelten für jede Warnung.** Bestätigen und Beheben, von Hand oder automatisch, funktionieren aus jedem Status heraus.
- **Eine Warnung bleibt in dem Status, in dem sie ist**, auch wenn sie die Beschriftung verliert, und geht von dort aus weiter.
- **Filter listen weiterhin jeden Status auf**, damit Sie die Warnungen in jedem davon finden.
- **Eine Episode richtet sich nach ihren eigenen Beschriftungen**, die eine Regel auf der Registerkarte **Episodenregeln** hinzufügen kann. Ihre Warnungen wechseln mit ihr, egal welche Beschriftungen sie haben.
- **Löschen Sie die Beschriftung**, verschwindet sie auch vom Status. Ein Status, der ohne Beschriftung übrig bleibt, wird wieder bei jeder Warnung angeboten.
- **Beschriftungen entscheiden, was angeboten wird, nicht, was erlaubt ist.** Die API, Terraform und Workflows können eine Warnung in jeden späteren Status versetzen. In der API sind die Beschriftungen das Feld `onlyForLabels` des Status.

## Die Reihenfolge wird erzwungen

Jeder Statuswechsel einer Warnung wird an der Liste geprüft, egal wer ihn auslöst: das Dashboard, Slack, Microsoft Teams, die API, Terraform, ein Workflow oder OneUptime selbst.

- **Rückwärtsschritte werden abgelehnt**, mit einer Meldung, die beide Status nennt: "Alert cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of alert states."
- **Ein Wechsel in den Status, in dem sie schon ist, wird abgelehnt**: "Alert state cannot be same as previous state."
- **Auswahllisten bieten nur die Status nach dem aktuellen an**, sodass niemandem ein Wechsel angeboten wird, der abgelehnt würde.

Für Warnungsepisoden gilt dieselbe Liste, mit eigenen Meldungen ("Episode cannot transition to …"). Der einzige Schritt zurück nach oben ist OneUptimes eigener: eine Gruppierungsregel, die eine kürzlich behobene Episode wieder öffnet. Um einen versehentlich gesetzten Status zu korrigieren, löschen Sie seine Zeile auf der Seite **Zustands-Zeitachse** der Warnung; die Warnung kehrt in den Status ihrer neuesten verbleibenden Zeile zurück. Ist die Warnung dann nicht mehr bestätigt, geht die Alarmierung dort weiter, wo sie aufgehört hat: Jede Bereitschaftsrichtlinie alarmiert ihre nächste Stufe, und Personen, deren Regeln noch etwas zu senden haben, erhalten es.

## Die vorangelegten Schweregrade

Jedes neue Projekt beginnt mit zwei Warnungsschweregraden, den schwersten zuerst:

| Schweregrad | `order` | Farbe     | Vorangelegte Beschreibung                                                          |
| ----------- | ------- | --------- | ---------------------------------------------------------------------------------- |
| **Hoch**    | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate attention is required.     |
| **Niedrig**     | `2`     | `#ffbf53` | Issues causing low impact to customers.                                            |

Vorfälle beginnen mit drei Schweregraden, Warnungen mit zwei. Wenn die Vorlage einer Monitor-Empfehlung **Kritisch** oder **Warnung** sagt, ordnet OneUptime das Ihrem ersten und zweiten Warnungsschweregrad zu, in einem neuen Projekt **Hoch** und **Niedrig**.

## Schweregrade bearbeiten

Gehen Sie zu **Warnungen → Einstellungen → Status & Schweregrade → Warnungsschweregrad**. Die Karte **Warnungsschweregrade** listet sie, den schwersten zuerst; ziehen Sie eine Zeile, um ihren Rang zu ändern. **Warnungsschweregrad erstellen** fügt einen am Ende der Liste hinzu, als leichtesten, mit denselben Feldern **Name**, **Beschreibung** und **Farbe** wie ein Status.

Der Rang entscheidet, welcher Schweregrad gewinnt, wo OneUptime sie vergleicht: Der Schweregrad einer Episode steigt auf den der schwersten Warnung, die ihr beitritt. Schweregrade haben keine Flags und keine Löschsperre: Jeder Schweregrad lässt sich löschen, auch die beiden vorangelegten.

Ein Schweregrad alarmiert für sich niemanden. Um nach Schweregrad zu alarmieren, legen Sie eine Bereitschaftsregel an, deren **Warnungsschweregrade** auf ihn zutreffen: siehe [Warnungsregeln & Einstellungen](/docs/alerts/settings). Eine Änderung des Schweregrads einer Warnung schreibt einen Eintrag in ihren Feed und gleicht ihre Erinnerungsregel neu ab.

## Einen Status oder Schweregrad archivieren

Archivieren Sie einen Status oder Schweregrad, den Ihr Team nicht mehr verwenden soll, statt ihn zu löschen. Das Archivieren ändert keine Warnung. Das Löschen eines Status nimmt seine Zeilen aus dem Verlauf jeder Warnung, und ein Schweregrad lässt sich nicht löschen, solange Warnungen ihn haben.

- **Archivieren** steht im Menü **⋯** der Zeile. Es fragt zuerst nach und listet die Regeln, Messungen, Monitorkriterien und Workflows auf, die so eingerichtet sind, dass sie den Wert verwenden: Sie verwenden ihn weiter, bis Sie sie ändern.
- **Die eigenen Bereitschaftsregeln der Personen bleiben.** Bei einem Schweregrad sagt der Dialog außerdem, wie viele Personen Bereitschaftsregeln dafür haben. Diese Regeln bleiben, wie sie sind, sodass Warnungen mit diesem Schweregrad diese Personen weiterhin alarmieren. Auf der Seite **Wie ich erreichbar bin** jeder Person steht der archivierte Schweregrad zuletzt, markiert mit **Archiviert**: Seine Regeln lassen sich ändern oder entfernen, aber es lassen sich keine neuen hinzufügen.
- **Niemand kann ihn erneut auswählen.** **Status ändern**, die Kopfzeile der Warnung, Slack, Microsoft Teams, Regeln und Monitorkriterien lassen ihn weg. Die API, Terraform und MCP lehnen ihn ab und nennen den Wert und den Ort, an dem er sich wieder aus dem Archiv holen lässt.
- **Warnungen behalten ihn.** Eine Warnung, die ihn hat, behält ihn bei jeder späteren Bearbeitung, ihre Statuszeitachse zeigt ihn weiterhin, und Sie können weiterhin danach filtern.
- **Archivierte Werte werden getrennt aufgeführt**, im eingeklappten Abschnitt **Archivierte Warnungsstatus** oder **Archivierte Warnungsschweregrade** unter der Tabelle, mit Angabe, wer jeden archiviert hat und wann. **Aus dem Archiv holen** stellt einen so wieder her, wie er war.
- **Manche lassen sich nicht archivieren.** Der Erstellungs-, der bestätigte und der behobene Status sowie der letzte nicht archivierte Schweregrad des Projekts. Ihr **Archivieren** ist gesperrt, mit Begründung.

**Löschen** sagt zuerst, was es bewirken würde. Solange Warnungen oder Episoden den Wert haben, wird das Löschen abgelehnt, und der Dialog listet sie auf. Andernfalls listet er auf, was das Löschen ändern würde, und bietet **Stattdessen archivieren** an. Um mehrere auf einmal zu löschen, wählen Sie sie aus und wählen Sie **Löschen** unter **Massenaktionen**: Der Dialog sagt zuerst dasselbe für alle, die nicht löschbaren bleiben, wie sie sind, und die übrigen werden gelöscht.

## Eine Warnung durch ihre Status bewegen

| Weg                  | Wo                                                                                        | Was abgefragt wird                                                                                                                   |
| -------------------- | ----------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **Schaltflächen im Kopfbereich** | Der Kopfbereich der Warnung: **Bestätigen**, **Als {{state}} markieren** und **Beheben**, und **Status ändern in** unter dem Pfeil an der Hauptschaltfläche | Eine kurze Bestätigung, **Warnung bestätigen**, **Warnung beheben** oder **Warnung als {{state}} markieren**, mit einer optionalen Notiz unter **Private Notiz hinzufügen**. Beim Beheben ist außerdem eine optionale Grundursache unter **Grundursache hinzufügen** eingeklappt. |
| **Statuszeitachse**  | **Zustands-Zeitachse** im Seitenmenü der Warnung                                         | Eine Zeile, die Sie von Hand hinzufügen, mit **Warnungsstatus** und **Beginnt am**.                                                    |
| **Listenzeile** | Das Menü **⋯** in der Zeile einer Warnung in der Warnungsliste: **Bestätigen**, **Beheben** und **Status ändern** | Die Bestätigung aus dem Kopfbereich, mit dem Namen der Warnung. Eine Warnung, die eine andere Änderung inzwischen weiterbewegt hat, bleibt unverändert, und der Dialog sagt, warum. Nach der Grundursache fragt sie nicht. |
| **Massenänderung**   | **Bestätigen**, **Beheben** oder **Status ändern** für eine Auswahl in der Warnungsliste                                   | Der Status und eine private Notiz, die jeder Warnung hinzugefügt wird. Warnungen, die schon in diesem Status oder danach sind, werden übersprungen. |
| **Automatisch**      | Ein Monitor, eine Episode, ein verknüpfter Vorfall oder Ihr eigener Code                  | **Warnung automatisch beheben** in den Kriterien eines Monitors, ein Statuswechsel der Episode, die Vorfallschalter auf [Verknüpfte Warnungen](/docs/incidents/linked-alerts) oder eine Zeile, die unter `/api/alert-state-timeline` angelegt wird. |

Der Kopfbereich bietet **Bestätigen** und **Beheben** an, solange die Warnung noch nicht bestätigt ist. Danach ist die Hauptschaltfläche der nächste Status in Ihrer Reihenfolge, mit **Beheben** daneben, oder **Beheben** allein, wenn kein anderer Status davor kommt. Eine behobene Warnung zeigt weder **Bestätigen** noch **Beheben**. Wer den Status der Warnung mit seiner Rolle nicht ändern darf, sieht die Schaltflächen gesperrt und kein Menü weiterer Status; zeigt man auf eine, nennt sie die Berechtigungen, die das erlauben würden.

## Was Bestätigen bewirkt

Eine Warnung ist bestätigt, sobald sie in Ihren bestätigten Status wechselt oder in einen Status danach, auch einen behobenen. Dann:

- **Die Bereitschaft alarmiert nicht mehr für sie.** Ihre Bereitschaftsrichtlinien alarmieren die nächste Stufe nicht.
- **Bestätigen wird nicht mehr angeboten**, weder im Kopfbereich noch in Slack und Microsoft Teams, wo eine zu spät gedrückte Schaltfläche sagt, wer schneller war und wann, etwa "Alert ALT-7 was already acknowledged by Simon Lee at 6:07 PM." Wer danach auf seine Alarmierung antwortet, bestätigt die Alarmierung, und die Warnung bleibt, wo sie ist.
- **Die Zeit bis zur Bestätigung steht fest**, ab dem ersten solchen Wechsel: was die Kopfzeile unter diesem Status sagt, und eine Messung, die endet, wenn **Die Warnung wird bestätigt**.
- **Die Warnungsliste sagt, wer sie bestätigt hat**, in der Spalte **Bestätigt von** oder, wo die Liste keinen Platz dafür hat, unter dem Status der Warnung: wer diesen ersten Wechsel vorgenommen hat, im Dashboard, in der mobilen App, über eine Alarmierung, in Slack oder in Microsoft Teams. Ein API-Schlüssel, ein Workflow oder OneUptime selbst wird als solches genannt. Eine Warnung, die behoben wurde, bevor jemand sie bestätigt hat, nennt die Person, die sie behoben hat, oder niemanden, wenn es keine Person war, und eine wieder offene nennt niemanden. Der Filter **Bestätigt von** über der Liste findet die Warnungen, die eine Person bestätigt hat.

## Was Beheben bewirkt

Eine Warnung ist behoben, wenn sie in Ihren behobenen Status wechselt oder in einen Status danach. Dann:

- **Sie verlässt Aktive Warnungen** und die Zählung im Seitenmenü.
- **Ihre Erinnerungen enden**, egal was ihre Erinnerungsregel sagt.
- **Ihre Episode kann behoben werden.** Eine Episode wird von selbst behoben, sobald jede Warnung in ihr behoben ist. Siehe [Warnungsepisoden & Gruppierungsregeln](/docs/alerts/episodes).
- **Ihr Monitor kann eine neue Warnung auslösen.** Ein Kriterium hält jeweils eine offene Warnung; ist diese behoben, öffnet die nächste Übereinstimmung eine weitere.

Der Wechsel von **Behoben** in einen Status danach, etwa „Geschlossen“, ändert nichts davon: Die Warnung war schon behoben.

## Die Grundursache beim Beheben eintragen

Wird die Warnung über ihren Kopfbereich behoben, mit **Beheben** oder mit **Status ändern in** einen behobenen Status, klappt die Bestätigung eine optionale **Grundursache** unter **Grundursache hinzufügen** ein: warum es dazu kam. Was Sie dort schreiben, wird die Grundursache der Warnung, als hätten Sie es auf ihrer Seite **Grundursache** eingetragen, und die Untersuchung der Warnung durch OneUptime AI wird daran bewertet (siehe [Wie gut OneUptime AI abschneidet](/docs/ai/ai-sre#wie-gut-oneuptime-ai-abschneidet)). Bleibt das Feld leer, wird die Warnung wie bisher behoben und behält ihre Grundursache.

Sie einzutragen braucht die Berechtigung, die Warnung zu bearbeiten, getrennt von der Berechtigung, ihren Status zu ändern: Wer sie nicht hat, bekommt **Grundursache hinzufügen** nicht angeboten, und ein Statuswechsel, den er mit einer Grundursache sendet, wird ganz abgelehnt, sodass die Warnung ihren Status behält. Über die API senden Sie sie mit der Zeile, die Sie unter `/api/alert-state-timeline` anlegen, als `writtenRootCause` in `miscDataProps`.

## Die Statuszeitachse

Die Seite **Zustands-Zeitachse** einer Warnung ist das Protokoll jedes Status, in dem sie war. Ihre Karte zeichnet sie als Zeitachse: ein Band mit jedem Status so lang, wie er dauerte, und darunter jeder Wechsel, die neuesten zuerst. **Tabelle** im Kopf der Karte listet sie stattdessen als Zeilen, mit **Warnungsstatus**, **Beginnt am**, **Endet am** und **Dauer**.

- **Ursache anzeigen** zeigt die Grundursache, die mit diesem Wechsel festgehalten wurde.
- **Protokolle anzeigen** zeigt, was OneUptime beim Wechsel der Warnung festgehalten hat, etwa die Monitorprüfung, die ihn auslöste. Ist die Änderung älter als 90 Tage, zeigt die Ansicht nur die Zusammenfassung dieser Prüfung, sofern ein selbst gehosteter Server Prüfungen nicht länger vollständig aufbewahrt: siehe [Datenaufbewahrung](/docs/telemetry/data-retention).

Zeilen lassen sich hinzufügen und löschen, aber nicht bearbeiten, und eine Warnung behält immer mindestens eine. Das Löschen der neuesten Zeile setzt die Warnung in den Status der Zeile davor zurück.

> [!WARNING]
> Das Löschen einer Zeile schreibt die Geschichte der Warnung um, samt jeder Messung, die daraus berechnet wurde. Nutzen Sie es, um einen Fehler zu korrigieren, nicht zum Aufräumen.

## Die Liste Aktive Warnungen

**Warnungen → Aktive Warnungen** enthält jede Warnung, deren Status über Ihrem behobenen Status steht, und nichts sonst entscheidet darüber: weder Schweregrad noch Alter noch, ob jemand sie bestätigt hat. Das rote Abzeichen daneben im Seitenmenü zählt dieselben Warnungen.

Ein eigener Status über **Behoben** hält Warnungen also in der Liste, und einer darunter nimmt sie heraus, wie Beheben. **Aktive Episoden** funktioniert für Episoden genauso.

## Nächste Schritte

:::cards
- [Warnungen – Übersicht](/docs/alerts/index): Woher Warnungen kommen und wie Ihr Team sie bearbeitet.
- [Warnungsepisoden & Gruppierungsregeln](/docs/alerts/episodes): Wie der Status einer Episode ihre Warnungen bewegt.
- [Warnungsregeln & Einstellungen](/docs/alerts/settings): Nach Schweregrad alarmieren und erinnern.
- [Vorfallstatus & Schweregrade](/docs/incidents/states-and-severities): Derselbe Lebenszyklus, für Vorfälle.
:::
