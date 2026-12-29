# Workflow-Ausführungen

Jedes Mal, wenn ein Workflow läuft, speichert OneUptime, was passiert ist – wann er lief, ob es geklappt hat und was jeder Baustein erhalten und zurückgegeben hat. Diese Aufzeichnung heißt **Ausführung**. Mit Ausführungen bestätigen Sie, dass ein Workflow funktioniert hat, untersuchen einen, der es nicht hat, und blicken auf vergangene Aktivität zurück.

:::cards
- [Status einer Ausführung](#status-einer-ausführung): Was Geplant, Wartet, Ausgeführt und die anderen Status bedeuten.
- [Eine Ausführung lesen](#eine-ausführung-lesen): Dem Pfad einer Ausführung folgen, Baustein für Baustein.
- [Erfahren, wenn ein Workflow fehlschlägt](#erfahren-wenn-ein-workflow-fehlschlägt): Seine Eigentümer erfahren es einmal, und noch einmal, wenn er wieder funktioniert.
- [Fehlerbehebung](#fehlerbehebung): Ein Workflow, der nicht lief, ein Baustein, der nie lief, ein Wert, der leer ankam.
:::

## Wo Sie sie finden

| Seite                                                  | Was Sie sehen                                                                                                   |
| ------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------- |
| **Arbeitsabläufe → Ausführungen**         | Jede Ausführung jedes Workflows im Projekt. Filtern Sie nach Name des Workflows, Status und Zeit.               |
| **Arbeitsablauf → Ausführungen**          | Nur die Ausführungen dieses einen Workflows. Diese Seite hat einen Filter **Ausführungs-ID** statt eines Workflow-Filters. |
| **Eine einzelne Ausführung**                           | Geöffnet mit der Schaltfläche **Protokolle anzeigen** in einer Zeile – die Zeilen selbst sind nicht anklickbar.  |

Eine Ausführung, die Sie aus dem **Editor** starten, öffnet dieselbe Ansicht **Arbeitsablauf-Ausführung**, die der Ausführung bereits folgt, sodass Sie ihr zusehen können, statt sie hinterher zu suchen.

Um einen Lauf mit denselben Werten erneut zu versuchen, drücken Sie in seiner Ansicht oder im ⋯-Menü seiner Zeile auf Erneut ausführen. Ein neuer Lauf beginnt beim Auslöser mit dem, womit dieser Lauf begonnen hat, sodass die Nutzlast eines Webhooks nicht erneut gesendet werden muss, und er führt den Workflow in seinem aktuellen Zustand aus, sodass Sie einen Schritt ändern und es sofort ausprobieren können. Seine Schritte werden wirklich ausgeführt, und solange der Workflow ausgeschaltet ist, ist es ein Testlauf. Das Bedienfeld zum Ausführen des Workflows im Builder bietet die Werte des letzten Laufs auf dieselbe Weise an. Der Test eines einzelnen Schritts wird vom Schritt aus erneut ausgeführt. Ein Lauf, der mit mehr als 1 MB an Werten begonnen hat, kann nicht erneut ausgeführt werden, ebenso wenig ein Lauf aus der Zeit, bevor OneUptime diese Werte aufbewahrt hat. Sie sind verschlüsselt und niemand kann sie über die API lesen.

## Status einer Ausführung

```mermaid title="Die Status, die eine Ausführung durchläuft"
stateDiagram-v2
    state "Geplant" as Scheduled
    state "Wird ausgeführt" as Running
    state "Wartet" as Waiting
    state "Ausgeführt" as Executed
    state "Fehler" as Failed
    state "Zeitüberschreitung" as TimedOut
    [*] --> Scheduled: der Trigger<br/>löst aus
    Scheduled --> Running: ein Runner<br/>übernimmt sie
    Scheduled --> Failed: nicht innerhalb<br/>von 5 Minuten<br/>übernommen
    Running --> Waiting: ein Sleep-<br/>Baustein
    Waiting --> Running: die Zeit ist um
    Running --> Executed: sie hat das<br/>Ende erreicht
    Running --> Failed: ein Baustein hat<br/>die Ausführung<br/>gestoppt
    Running --> TimedOut: die Zeit ist<br/>abgelaufen
    Executed --> [*]
    Failed --> [*]
    TimedOut --> [*]
```

| Status                              | Was er bedeutet                                                                                                                                                                                                                                                   |
| ----------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Geplant**                         | Der Trigger hat ausgelöst, und die Ausführung wartet in der Warteschlange auf einen Runner. Meist ein Bruchteil einer Sekunde. Eine Ausführung, die nach 5 Minuten noch geplant ist, schlägt fehl: Nichts hat sie übernommen.                                  |
| **Wird ausgeführt**                 | Der Workflow läuft gerade.                                                                                                                                                                                                                                        |
| **Wartet**                          | Die Ausführung parkt an einem **Pause**-Baustein und setzt von selbst fort. Während sie wartet, belegt sie keinen Worker.                                                                                                                                        |
| **Ausgeführt**                      | Die Ausführung hat das Ende erreicht, ohne fehlzuschlagen. Das ist der Erfolgsstatus: Die Pille zeigt **Ausgeführt**, nicht "Erfolg".                                                                                                                             |
| **Fehler**                          | Ein Baustein hat die Ausführung gestoppt oder ist fehlgeschlagen, ohne dass etwas mit seinem Ausgang **Fehler** verbunden war. Auch verwendet, wenn eine eingereihte Ausführung nie übernommen wird, wenn die Fortsetzung einer schlafenden Ausführung verloren geht und wenn der Workflow ausgeschaltet oder archiviert wurde, während die Ausführung an einem **Pause**-Baustein wartete. |
| **Zeitüberschreitung**              | Die Ausführung hat länger gedauert als erlaubt: standardmäßig 2 Minuten. Siehe [Wie lange eine Ausführung dauern darf](/docs/workflows/configuration#wie-lange-eine-ausführung-dauern-darf).                                                                                   |
| **Ausführung überschreitet aktuellen Tarif** | Das Projekt hat seine Workflow-Ausführungen für die letzten 30 Tage aufgebraucht, oder das Abonnement ist unbezahlt. Die Ausführung wird aufgezeichnet, aber nicht ausgeführt, und zählt nicht zu diesen Ausführungen. Nur OneUptime Cloud.              |
| **Nicht geplant**                   | Der Workflow wurde mit einem Zeitplan gespeichert, der kein gültiger Cron-Ausdruck ist oder eine Variable nennt, die keinen enthält. Der neue Zeitplan wurde nicht gesetzt: Der Workflow behält den bisherigen, falls er einen hatte. Das Protokoll der Zeile sagt, was nicht stimmt. Das ist keine Ausführung und zählt daher nicht zu den Workflow-Ausführungen Ihres Plans. |

Ein Baustein, der seinen Ausgang **Fehler** nimmt – etwa ein API-Baustein, der eine 4xx-Antwort bekommt –, lässt die Ausführung nur fehlschlagen, wenn mit **Fehler** nichts verbunden ist. Sind dort Bausteine verbunden, laufen sie, und die Ausführung kann trotzdem mit **Ausgeführt** enden. Ist nichts verbunden, läuft der Rest der Ausführung weiter, dann endet sie mit **Fehler**, und die letzte Zeile ihres **Full Log** nennt den Baustein. So oder so wird der Schritt selbst rot gezeichnet, damit Sie ihn finden.

## Eine Ausführung lesen

Klicken Sie bei einer Ausführung auf **Protokolle anzeigen**, um sie zu öffnen. Die Ansicht **Arbeitsablauf-Ausführung** hat zwei Reiter, **Schritte** und **Full Log**.

### Der Reiter Schritte

Der Pfad der Ausführung, eine nummerierte Karte pro Baustein, in der Reihenfolge, in der sie liefen. Ohne etwas zu öffnen, zeigt jede Karte:

- Den Titel und die ID des Bausteins, ob er **Erfolgreich** oder **Fehlgeschlagen** war und wie lange er gedauert hat.
- Welchen Ausgang er genommen hat, so benannt wie auf der Arbeitsfläche, und wohin das geführt hat: die Nummer und den Namen des nächsten Schritts oder einen Hinweis, dass nichts damit verbunden ist, sodass die Ausführung oder dieser Zweig dort endete. Ein Schritt, zu dem er geführt hat, der aber nie lief, zeigt **(did not run)**. Der Ausgang Error wird rot gezeichnet; Yes und No sind nur der Weg, den die Ausführung genommen hat. Fahren Sie mit der Maus über den Namen des Ausgangs, um zu lesen, was er bedeutet.
- Den Fehler des Schritts, falls er fehlgeschlagen ist, und jede Warnung dazu – zum Beispiel ein `{{…}}`-Verweis, der zu nichts aufgelöst wurde.

Öffnen Sie eine Karte für zwei Detailblöcke:

| Block              | Was er zeigt                                                                                                                                                                                                                         |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Empfangen**      | Die Einstellungen, die der Baustein bekommen hat, nach Name und in der Reihenfolge seiner Einstellungsliste, nachdem alle Variablen eingesetzt wurden. Eine Einstellung, die auf einen anderen Schritt oder eine Variable verweist, zeigt den eingerichteten Verweis neben dem Wert, zu dem er wurde, und **Nicht behoben**, wenn er zu nichts wurde. |
| **Zurückgegeben**  | Was er erzeugt hat, mit der ID jedes Werts (dem letzten Teil eines `returnValues`-Verweises). Listen und Objekte werden eingerückt gezeigt.                                                                                          |

Fehlgeschlagene Schritte, Schritte mit einer Warnung und der einzige Schritt einer Ausführung sind zu Beginn geöffnet. Die Zahl am Reiter **Schritte** wird rot, wenn etwas fehlgeschlagen ist, und bernsteinfarben, wenn ein Schritt eine Warnung hat.

Einige Ausführungen lesen sich anders:

- **Ein Testlauf.** Eine Ausführung, die jemand mit **Arbeitsablauf ausführen** oder **Nur diesen Schritt ausführen** gestartet hat, während der Workflow aus war, zeigt oben **Testlauf**, mit dem, der sie gestartet hat, und beide Listen der Ausführungen markieren sie neben ihrem Status als **Testlauf**. Ihre Bausteine liefen wirklich; nur der Trigger des Workflows war pausiert. Filtern Sie nach **Testlauf**, um nur die Testläufe aufzulisten, oder nur die anderen.
- **Ein Test eines einzelnen Schritts.** Eine mit **Nur diesen Schritt ausführen** gestartete Ausführung zeigt oben **Nur dieser Schritt wurde ausgeführt**. Die Schritte davor liefen nicht, daher fehlen Werte, die er aus ihnen liest (rechnen Sie dafür mit einer Warnung **Nicht behoben**), und die Schritte danach zeigen **(not run in this test)**. Verwenden Sie **Arbeitsablauf ausführen**, um den ganzen Pfad auszuprobieren.
- **Eine Ausführung, die zwischen Schritten stoppte.** Hat die Ausführung aus einem Grund gestoppt, den kein Schritt erklärt – sie lief zwischen zwei Schritten in einen Timeout oder schlug vor ihrem ersten Schritt fehl –, endet der Pfad mit **Die Ausführung wurde hier beendet** und dem Grund.
- **Eine schlafende Ausführung.** Eine Ausführung, die an einem **Pause**-Baustein wartet, endet mit **Ruhend** und der Zeit, zu der sie von selbst weitermacht; die Schritte nach dem Sleep zeigen **(not run yet)**.

Die ID unter dem Titel jedes Schritts ist genau das, was in einen `{{local.components.<id>.returnValues.…}}`-Verweis gehört, was dies zum schnellsten Weg macht, einen Verweis richtig hinzubekommen.

Die gezeigten Werte sind das, was der Baustein erhalten hat, nachdem Variablen eingesetzt wurden und bevor der Baustein etwas damit getan hat, mit zwei Ausnahmen: Geheimnisse und Felder, die der Baustein als sensibel markiert, werden geschwärzt, und ein Wert, der länger als 4.000 Zeichen ist, wird mit "… (truncated)" gekürzt. Eine Ausführung behält ihre letzten 100 Schritte; eine lange oder oft fortgesetzte Ausführung zeigt einen bernsteinfarbenen Hinweis, wo die früheren verworfen wurden. Ausführungen, die aufgezeichnet wurden, bevor Namen von Ausgängen gespeichert wurden, zeigen den Ausgang mit seiner ID, ohne wohin er führte.

Ein Wert, den ein Baustein als sensibel markiert, etwa die Bilder, die **Dateien aus Markdown abrufen** zurückgibt, bleibt in jedem Baustein danach geschwärzt, auch nach einer **Pause**. Ein späterer Baustein, dem er übergeben wird, zeigt ihn geschwärzt in dem, was er empfangen, und in dem, was er zurückgegeben hat, und sein Text wird überall geschwärzt, wo er in dem auftaucht, was die Ausführung aufzeichnet: in einer Nachricht, die ihn enthält, oder in einem Fehler, der ihn zitiert. Kurze Teile davon, die sagen, was weitergegeben wurde, etwa der Name oder Typ einer Datei, bleiben stehen. Die Bausteine selbst bekommen weiterhin den echten Wert.

### Der Reiter Full Log

Das rohe, zeilenweise Protokoll, das der Runner geschrieben hat, einschließlich allem, was die Bausteine selbst protokolliert haben, etwa der Wert eines **Protokoll**-Bausteins oder das `console.log` eines Skripts. Verwenden Sie es, wenn der Reiter Schritte den Fehler nicht erklärt.

Jeder Wert, den das Protokoll schreibt, ob das, was ein Baustein empfangen, was er zurückgegeben oder was er protokolliert hat, wird auf seine ersten 65.536 Zeichen gekürzt und endet damit, wie viele ausgelassen wurden, etwa `… (10,420,113 more characters left out)`. Die empfangenen und die zurückgegebenen Werte eines Bausteins werden jeweils für sich gekürzt, sodass ein langer Wert die anderen nicht verdeckt. Geheimnisse und sensible Werte werden geschwärzt, bevor ein Wert gekürzt wird, sodass einer, den der Schnitt teilen würde, trotzdem ganz geschwärzt bleibt.

## Eine Ausführung kopieren und herunterladen

Oben in der Ansicht **Arbeitsablauf-Ausführung**, neben ihrer Schließen-Schaltfläche, legt **Protokoll kopieren** das ganze **Full Log** in Ihre Zwischenablage, bereit zum Einfügen in einen Chat oder ein Ticket. **Herunterladen** speichert die Ausführung als Datei:

| Download                                | Was Sie bekommen                                                                                                                                                                                                                         |
| --------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Protokoll herunterladen**             | Eine `.txt`-Datei mit dem Protokoll, wie der Runner es ausgegeben hat, unter einer kurzen Überschrift: Name und ID des Workflows, die ID der Ausführung, ihr Status und wann sie geplant, gestartet und abgeschlossen wurde. Von einem sehr langen Protokoll bleiben Anfang und Ende erhalten, dazwischen steht, wie viel fehlt: siehe `WORKFLOW_MAX_LOG_CHARS` in der [Einstellungsreferenz](/docs/self-hosted/settings-reference). |
| **Ausführung als JSON herunterladen**   | Eine `.json`-Datei mit denselben Angaben als Daten, den Schritten, die der Reiter **Schritte** zeigt (was jeder erhalten und zurückgegeben hat und welchen Ausgang er genommen hat), und dem Protokoll als Liste von Zeilen. Die Schritte haben dieselbe Form, in der die API den `stepTrace` einer Ausführung zurückgibt, und wie der Reiter **Schritte** sind es die letzten 100 der Ausführung. Das Protokoll ist dasselbe wie bei **Protokoll herunterladen**. |

Dieselben beiden Downloads stehen im Menü **⋯** jeder Ausführung in beiden Ausführungslisten, sodass Sie eine Ausführung speichern können, ohne sie zu öffnen. Eine Ausführung, die Sie aus dem **Editor** gestartet haben, lässt sich kopieren oder herunterladen, während sie noch läuft; Sie bekommen, was sie bis dahin protokolliert hat.

Dateien werden nach dem Workflow, der Ausführung und ihrem Start benannt, in UTC, sodass ein Ordner voller Dateien nach Workflow und dann nach Zeit sortiert ist: `nightly-sync-run-<run id>-2026-09-30T10-00-01.txt`.

Ein Download enthält nichts, was Sie nicht schon in der Ausführung lesen könnten. Geheimnisse und Felder, die ein Baustein als sensibel markiert, werden beim Aufzeichnen der Ausführung geschwärzt, also auch in der Datei, und jeder, der eine Ausführung öffnen kann, kann sie herunterladen.

## Erfahren, wenn ein Workflow fehlschlägt

Wenn ein Workflow beginnt fehlzuschlagen, erhalten seine Eigentümer eine E-Mail mit dem Grund und einem Link zu seinen Ausführungen. Sie erfahren es einmal, nicht bei jeder fehlgeschlagenen Ausführung, und noch einmal, wenn er wieder funktioniert: Eine Ausführung ist gut gegangen, und seit einer Stunde ist keine fehlgeschlagen. Ein Workflow ohne Eigentümer sagt es den Projektinhabern. Um es über einen anderen Kanal oder gar nicht zu erfahren, ändern Sie **Arbeitsablauf schlägt fehl** in Ihren [Benachrichtigungseinstellungen](/docs/notifications/notification-settings).

Solange er fehlschlägt, zeigt der Workflow **Fehlerhaft** neben **Aktiviert** unter **Arbeitsabläufe**, und seine eigene Seite sagt, seit wann.

Eine Ausführung, die jemand von Hand gestartet hat, auch ein Testlauf, meldet niemandem, dass sie fehlgeschlagen ist: Wer sie gestartet hat, sieht es.

In einer eigenen Installation können die Metriken von OneUptime selbst sagen, welcher Workflow fehlgeschlagen ist, für eine Warnung außerhalb von OneUptime: siehe [Die Einstellungen](/docs/self-hosted/monitor-oneuptime#die-einstellungen).

## Fehlerbehebung

:::details Mein Workflow lief nicht
1. Stellen Sie sicher, dass der Workflow **Aktiviert** ist: Der Schalter steht oben in seinem **Editor**, der über der Arbeitsfläche sagt, wenn der Workflow aus ist. Neue Workflows beginnen deaktiviert, und solange ein Workflow aus ist, startet ihn sein Trigger nicht: Nur **Arbeitsablauf ausführen** und **Nur diesen Schritt ausführen** tun es, als Testläufe. Ein Webhook-Aufruf an ihn bekommt HTTP 400 mit einer Meldung, wie er sich einschalten lässt.
2. Bei einem OneUptime-Ereignis-Trigger bestätigen Sie, dass das Ereignis wirklich stattgefunden hat: Öffnen Sie den Datensatz und prüfen Sie seinen Verlauf. Ein Trigger **On Update** mit **Beobachtete Felder** löst nur aus, wenn sich eines dieser Felder geändert hat.
3. Bei einem Webhook-Trigger bestätigen Sie, dass das andere System an die richtige URL sendet. Die meisten Tools protokollieren, wann sie einen Webhook senden – schauen Sie dort nach.
4. Bei einem Zeitplan-Trigger bestätigen Sie, dass der Cron-Ausdruck zur erwarteten Zeit passt. Zeitpläne laufen in UTC.

Erscheint die Ausführung doch, mit dem Status **Ausführung überschreitet aktuellen Tarif**, hat das Projekt alle seine Workflow-Ausführungen der letzten 30 Tage verbraucht, oder das Abonnement ist unbezahlt. Das Protokoll der Ausführung nennt die Anzahl und das Limit Ihres Plans. Das gilt nur für OneUptime Cloud.
:::

:::details Ein späterer Baustein lief nie
Ein Baustein, der nicht läuft, ist meist ein Verdrahtungsproblem. Öffnen Sie den **Editor** und prüfen Sie:

- Ist der Ausgang des früheren Bausteins mit dem Eingang dieses Bausteins verbunden?
- Hat der frühere Baustein einen anderen Ausgang genommen als erwartet – **Fehler** statt **Erfolg** oder **Nein** statt **Ja**? Der Reiter **Schritte** sagt, welchen Ausgang er genommen hat und wohin das führte, oder dass nichts damit verbunden ist.
:::

:::details Ein Wert kam leer oder als {{…}}-Text an
Öffnen Sie die Ausführung und sehen Sie sich den Schritt an. Ein Verweis, der sich nicht aufgelöst hat, wird am Schritt selbst als Warnung gemeldet, und seine Einstellung im Block **Empfangen** ist mit **Nicht behoben** markiert.

- Sehen Sie den wörtlichen Text `{{local.components.…}}`, hat sich der Verweis nicht aufgelöst. Meist ist das ein Tippfehler in der Komponenten-ID oder der Rückgabewert-ID – denken Sie daran, dass es die **Kennung** des Bausteins ist, nicht der darauf angezeigte Name. Prüfen Sie auch die Schreibweise von `local.components` selbst: `{{local.componets.api-get-1.returnValues.response-body}}` wird als wörtlicher Text gesendet, und die Ausführung meldet trotzdem **Ausgeführt**. War die Ausführung ein Test mit **Nur diesen Schritt ausführen**, lief der frühere Baustein überhaupt nicht – führen Sie stattdessen den ganzen Workflow aus.
- Sehen Sie **Leerer Text** oder eine Lücke in einer Nachricht, lief der frühere Baustein, hat in diesem Feld aber nichts. Entweder enthält der Datensatz dort keinen Wert, was der Reiter **Full Log** in einer eigenen Zeile vermerkt, oder der Baustein reicht das Feld nicht weiter, wovor der Schritt warnt.

Dieselbe Warnung steht im Reiter **Full Log** als Zeile, die mit `Warning:` beginnt.
:::

:::details Von Hand funktioniert es, über den Trigger nicht
Öffnen Sie den **Editor**, klicken Sie auf **Arbeitsablauf ausführen** und füllen Sie die Felder des Triggers mit Werten, die wie das aussehen, was der echte Trigger sendet. Vergleichen Sie dann die **Empfangen**-Werte dieser Ausführung nebeneinander mit denen der echten Ausführung. Der Unterschied ist meist ein einzelner Feldname oder Typ.
:::

## Einen Workflow erneut ausführen

Es gibt keine Schaltfläche "diese Ausführung wiederholen". Alte Ausführungen werden nie automatisch wiederholt, weil ihre Nebenwirkungen – Slack-Nachrichten, API-Aufrufe, Tickets – womöglich nicht gefahrlos wiederholt werden können. Um die Arbeit nachzuholen, beheben Sie den Workflow und lassen Sie den nächsten echten Trigger ihn auslösen, oder öffnen Sie den **Editor** und klicken Sie mit denselben Werten auf **Arbeitsablauf ausführen**.

## Wie lange werden Ausführungen aufbewahrt?

In OneUptime Cloud werden Ausführungen **30 Tage** aufbewahrt und dann gelöscht – deshalb beschreiben sich beide Ausführungslisten als die letzten 30 Tage. Eine selbst gehostete Installation bewahrt Ausführungen 90 Tage lang auf oder so lange, wie ihr Administrator es für Ausführungsprotokolle im Admin Dashboard festlegt, und eine Ausführung, die noch geplant ist, läuft oder wartet, bleibt erhalten, egal wie alt sie ist. Läuft ein Workflow sehr oft und überfüllt Ihren Verlauf, schalten Sie ihn aus oder löschen Sie ihn.

Ausführungen, die aufgezeichnet wurden, bevor es Schrittspuren gab, haben keinen Inhalt unter **Schritte** und zeigen nur ihr **Full Log**.

## Nächste Schritte

:::cards
- [Konfiguration & Sicherheit](/docs/workflows/configuration): Zeitgrenzen, Plan-Grenzen und was in Protokollen verborgen ist.
- [Variablen](/docs/workflows/variables): Die Verweissyntax, die Ihre Bausteine verwenden.
- [Komponenten](/docs/workflows/components): Was jeder Baustein zurückgibt und wann er welchen Ausgang nimmt.
:::
