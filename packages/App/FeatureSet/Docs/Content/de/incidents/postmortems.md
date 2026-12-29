# Postmortem-Analysen

Ein Postmortem ist die Aufarbeitung nach einem Vorfall: was passiert ist, warum, was es Ihre Nutzer gekostet hat und was sich jetzt ändert. In OneUptime schreiben Sie es direkt am Vorfall. Ihr Team schreibt es gemeinsam: Alle, die es geöffnet haben, sehen jede Änderung, während sie getippt wird, und können seine Wörter kommentieren und die Personen erwähnen, die es braucht. Es kann mit Ihrer eigenen Vorlage oder einem Entwurf von OneUptime AI beginnen, und es kann auf Ihrer Statusseite als abschließendes Update des Vorfalls veröffentlicht werden. Jedes Postmortem hat außerdem einen Status, und **Vorfälle → Postmortem-Analysen** listet das Postmortem jedes Vorfalls auf, damit Sie sehen, welche noch ausstehen.

:::cards
- [Ein Postmortem schreiben](#ein-postmortem-schreiben): Auf der Postmortem-Seite des Vorfalls, gemeinsam und live.
- [Kommentieren und Personen erwähnen](#kommentieren-und-personen-erwähnen): Über seine Wörter diskutieren und die Personen hinzuziehen, die es braucht.
- [Versionsverlauf](#versionsverlauf): Jede frühere Version, zum Vergleichen und Wiederherstellen.
- [Mit einer Vorlage oder einem KI-Entwurf beginnen](#mit-einer-vorlage-oder-einem-ki-entwurf-beginnen): Ihre Gliederung oder eine, die OneUptime AI ausfüllt.
- [Es auf Ihrer Statusseite veröffentlichen](#es-auf-ihrer-statusseite-veröffentlichen): Es Kunden zeigen und Abonnenten einmal informieren.
- [Verfolgen, wo jedes Postmortem steht](#verfolgen-wo-jedes-postmortem-steht): Nicht gestartet, Entwurf, Abgeschlossen oder ein eigener Status.
- [Alle Postmortems sehen](#alle-postmortems-sehen): Nach Eigentümer, Schweregrad und Status filtern, um die noch ausstehenden zu finden.
- [Maßnahmen verfolgen](#maßnahmen-verfolgen): Was das Team tun wird, wer jeweils zuständig ist und was daraus geworden ist.
- [Postmortems von Episoden](#postmortems-von-episoden): Eine Aufarbeitung für eine Gruppe von Vorfällen.
:::

## Wie ein Postmortem entsteht

Ein Postmortem hat drei Teile, alle am Vorfall: seinen Inhalt, den Ihr Team gemeinsam schreibt und den OneUptime als Postmortem-Notiz des Vorfalls aufbewahrt, in Markdown; seine Anhänge, etwa Screenshots und Berichte; und ob es auf Ihrer Statusseite steht. Sie finden sie auf der Seite **Postmortem** des Vorfalls, unter **Untersuchung** in seinem Seitenmenü. Der Inhalt steht auf der Karte **Postmortem**, mit seinen Kommentaren und seinen früheren Versionen; die Anhänge und die Statusseite stehen auf der Karte **Veröffentlichung** darunter. Ein Postmortem hat außerdem einen Status, der sagt, wie weit es ist, und Eigentümer: die Eigentümer des Vorfalls.

```mermaid title="Von einem behobenen Vorfall zu einem veröffentlichten Postmortem"
flowchart TB
    R["Der Vorfall ist behoben"] --> A["OneUptime AI entwirft es,<br/>wenn Entwürfe an sind"]
    R --> W["Oder Sie beginnen: leer,<br/>mit Vorlage oder KI"]
    A --> E["Ihr Team schreibt es<br/>gemeinsam"]
    W --> E
    E --> P{"Auf der Statusseite<br/>veröffentlichen?"}
    P -->|"Ja"| S["Die Statusseite zeigt es"]
    S --> N["Abonnenten erfahren<br/>es einmal"]
    P -->|"Nein"| K["Es bleibt bei Ihrem Team"]
```

## Ein Postmortem schreiben

:::steps
### Das Postmortem öffnen

Öffnen Sie den Vorfall und klicken Sie in seinem Seitenmenü unter **Untersuchung** auf **Postmortem**. Die Karte **Postmortem** zeigt oben **Status** und **Eigentümer** des Postmortems und darunter die Fakten, aus denen es geschrieben wird, direkt vom Vorfall abgelesen: seinen **Schweregrad**, seinen Beginn (**Begonnen**) sowie seine **Zeit bis zur Bestätigung** und **Zeit bis zur Behebung**. Solange der Vorfall noch offen ist, gehört dazu auch, wie lange er bisher gedauert hat (**Dauerte**). Ist er behoben, erscheint **Dauerte** nur, wenn er wieder geöffnet und erneut behoben wurde, denn sonst entspricht die Dauer der Zeit bis zur Behebung. **Eigentümer hinzufügen** neben den Eigentümern macht eine Person oder ein Team Ihres Projekts direkt dort zum Eigentümer des Vorfalls.

### Mit dem Schreiben beginnen

Klicken Sie unter den Fakten in das Postmortem und tippen Sie los. Wählen Sie Wörter aus, um sie zu formatieren: Ein Menü darüber, auf einem Touchscreen darunter, bietet **Fett**, **Kursiv**, **Durchgestrichen**, **Code** und **Link** an. Überschriften, Listen, Aufgabenlisten, Tabellen und Zitate sind Blöcke. Geben Sie `/` ein, um einen Block hinzuzufügen: **Zeitachse des Vorfalls** fügt die Statusänderungen und Notizen des Vorfalls als Tabelle ein, die ältesten zuerst, und **Postmortem-Abschnitte** die Abschnitte, die ein Postmortem beantwortet, von der Zusammenfassung bis zu den gewonnenen Erkenntnissen, jeweils mit einer Zeile, die sagt, was dorthin gehört. Solange das Postmortem leer ist, bietet **Beginnen mit** darunter dasselbe an, dazu eine Vorlage oder einen Entwurf von OneUptime AI: siehe [Mit einer Vorlage oder einem KI-Entwurf beginnen](#mit-einer-vorlage-oder-einem-ki-entwurf-beginnen).

Um einem Link zu folgen, klicken Sie ihn an: Eine Karte darunter zeigt, wohin er führt, und ein Klick auf die Adresse öffnet ihn in einem neuen Tab. Neben der Adresse ändert **Link bearbeiten**, wohin er führt, und **Link entfernen** lässt seine Wörter als einfachen Text stehen. Ctrl+Klick (⌘+Klick auf einem Mac) oder ein Klick mit der mittleren Maustaste öffnet einen Link sofort, ebenso Alt+Enter (⌥↵ auf einem Mac), wenn der Cursor darin steht. Wer das Postmortem nur lesen kann, öffnet einen Link mit einem Klick.

### Gemeinsam schreiben

Alle, die das Postmortem geöffnet haben, können gleichzeitig daran schreiben: Jede Änderung erscheint bei den anderen, während sie getippt wird, mit dem Cursor und dem Namen der Person, die schreibt. Die Kopfzeile der Karte zeigt, wer es noch geöffnet hat und ob Ihre Änderungen gespeichert werden: **Wird gespeichert…**, dann **Gespeichert**.

### Bilder hinzufügen

Fügen Sie einen Screenshot dort ein, wo er hingehört, oder ziehen Sie Bilder von Ihrem Computer dorthin. Sie können auch `/` eingeben und **Bild hochladen** wählen. Ein Bild darf bis zu 10 MB groß sein. Die anderen sehen es wenige Sekunden, nachdem es hochgeladen ist. Klicken Sie auf ein Bild, um seine Größe zu ändern oder es zu entfernen.

Alle, die das Postmortem lesen können, sehen seine Bilder: Ihr Team und, sobald das Postmortem dort veröffentlicht ist, die Besucher Ihrer Statusseite.

### Dateien anhängen

Berichte, Zeitleisten und andere Dateien gehören auf die Karte **Veröffentlichung** unter dem Postmortem: Klicken Sie auf **Veröffentlichung bearbeiten**, fügen Sie sie unter **Postmortem-Anhänge** hinzu und klicken Sie auf **Änderungen speichern**.
:::

Es gibt keine Schaltfläche zum Speichern: Jede Änderung bleibt erhalten, sobald sie getippt ist. Die Postmortem-Notiz des Vorfalls folgt drei Sekunden nach einer Tipppause und spätestens alle 20 Sekunden, solange weitergetippt wird, sodass die Statusseite, OneUptime AI und die API lesen, was Ihr Team geschrieben hat. Die ersten Wörter setzen den Status des Postmortems von **Nicht gestartet** auf **Entwurf**: siehe [Wie sich ein Postmortem bewegt](#wie-sich-ein-postmortem-bewegt).

Eine Bearbeitungssitzung endet, sobald zwei Minuten lang niemand das Postmortem bearbeitet hat. Eine Sitzung, die es geändert hat, wird einmal im Feed des Vorfalls festgehalten, mit dem Postmortem in seinem damaligen Stand, und im Slack- oder Microsoft Teams-Kanal des Vorfalls gepostet, wenn er einen hat. Sie wird außerdem als Version aufbewahrt: siehe [Versionsverlauf](#versionsverlauf). Solange das Postmortem nicht veröffentlicht ist, erfährt kein Abonnent der Statusseite davon. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Ein Postmortem schreiben können die Rollen Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Edit Incident. Wer den Vorfall lesen kann, kann auch sein Postmortem lesen. Wer es nicht schreiben kann, sieht in der Kopfzeile der Karte **Nur ansehen** und das Postmortem so, wie es geschrieben ist.

Um ohne alles andere auf dem Bildschirm zu schreiben, klicken Sie auf **Vollbild**, die quadratische Schaltfläche neben **⋯** in der Kopfzeile der Karte, oder auf den Eintrag im Menü **⋯**. Das Postmortem füllt dann das Fenster, unter einer Leiste, die den Vorfall nennt und im Blick behält, wer es noch geöffnet hat, ob Ihre Änderungen gespeichert werden, die Kommentare und das Menü **⋯**. Auf einem breiten Bildschirm bleiben die Kommentare neben dem Postmortem und scrollen mit. Beim Wechsel hinein oder hinaus wird nichts neu geöffnet: Die Wörter, die Sie gerade gelesen haben, bleiben, wo sie waren, ebenso ein Kommentar, den Sie gerade schreiben. **Vollbild beenden** oder Esc bringt es zurück auf die Seite; ein Esc, das ein Menü, einen Dialog oder die Liste `/` schließt, tut nur das. Jeder, der das Postmortem lesen kann, kann es im Vollbild lesen.

## Kommentieren und Personen erwähnen

Diskutieren Sie das Postmortem dort, wo es geschrieben wird. **Kommentare**, auf einem breiten Bildschirm neben dem Postmortem und sonst darunter, listet die offenen Threads auf: zuerst die zu Wörtern des Postmortems, in der Reihenfolge der Wörter, dann die zum ganzen Postmortem. Der Bereich wird angezeigt, solange Threads offen sind, und die Schaltfläche in der Kopfzeile der Karte, die ihre Anzahl zeigt, blendet ihn ein und aus: **Kommentare anzeigen** oder **Kommentare ausblenden**.

Neben einem langen Postmortem scrollen die Kommentare beim Lesen mit: Die Threads zum Text auf dem Bildschirm rücken ins Bild, mit einer Linie an ihrem Rand. Scrollen Sie in den Kommentaren oder öffnen Sie einen Thread, bleiben sie stehen, bis Sie wieder im Postmortem scrollen; eine Antwort, die Sie gerade schreiben, bleibt im Bild, bis Sie sie absenden. **3 Threads weiter oben** und **4 Threads weiter unten**, über und unter der Liste, zählen die offenen Threads, die nicht zu sehen sind, und ein Klick führt zu ihnen.

- Um einige Wörter zu kommentieren, wählen Sie sie aus und klicken Sie im Menü darüber auf **Kommentar**. Die Wörter bleiben hervorgehoben, solange der Thread offen ist: Klicken Sie darauf, um den Thread zu öffnen, oder klicken Sie auf den Thread, um sie zu finden: Die Wörter rücken ins Bild und leuchten kurz auf.
- Um das ganze Postmortem zu kommentieren, klicken Sie auf **Postmortem kommentieren**, das + oben im Bereich **Kommentare**. Bei einem Postmortem, das noch niemand kommentiert hat, öffnet **Kommentare anzeigen** den Bereich **Kommentare** mit dem Feld für den ersten Kommentar.
- Mit **Antwort** unter einem Thread antworten Sie darauf, und **Beheben**, das Häkchen an seinem ersten Kommentar, schließt ihn. **Behobene Threads anzeigen** listet die geschlossenen auf, jeweils mit der Person, die ihn behoben hat, und **Wieder öffnen**, an der Stelle von **Beheben**, öffnet einen erneut.
- Im Menü **⋯** eines Kommentars kann sein Verfasser ihn mit **Bearbeiten** ändern, und sein Verfasser, ein Projektinhaber oder ein Projektadministrator kann ihn mit **Löschen** entfernen. Wird der Kommentar gelöscht, der einen Thread beginnt, werden auch seine Antworten gelöscht.

Um jemanden zu erwähnen, geben Sie `@` und einen Teil des Namens ein, im Postmortem oder in einem Kommentar, und wählen Sie die Person unter den Personen des Projekts aus. Sie wird per E-Mail und Push benachrichtigt, mit den Wörtern rund um die Erwähnung und einem Link zum Postmortem, sofern sie nicht ihre Einstellung **In einem Postmortem erwähnt** unter **Benutzereinstellungen → Benachrichtigungseinstellungen** auf dem Tab **Vorfälle** ändert.

- Ein Kommentar benachrichtigt die Personen, die er erwähnt, innerhalb einer Minute, jede nur einmal, auch wenn er später bearbeitet wird.
- Das Postmortem benachrichtigt sie, sobald seine Bearbeitungssitzung endet: Ein Name, der getippt und wieder gelöscht wird, benachrichtigt also niemanden, und wer schon früher darin erwähnt wurde, wird nicht erneut benachrichtigt. The message names the person who mentioned them, even when others edited the postmortem after them.
- Benachrichtigt werden nur Mitglieder des Projekts, die den Vorfall lesen können, nie die Person, die sie erwähnt hat.

Kommentieren erfordert die Rolle Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der passenden Berechtigung für Postmortem-Kommentare: Create Postmortem Comment zum Kommentieren und Antworten, Edit Postmortem Comment zum Bearbeiten Ihrer eigenen Kommentare und zum Beheben oder Wiedereröffnen von Threads und Delete Postmortem Comment zum Löschen Ihrer eigenen. Kommentare zu lesen erfordert dasselbe, wie den Vorfall zu lesen. Die Kommentare eines privaten Vorfalls sind wie der Vorfall selbst nur für seine Eigentümer-Benutzer, die Mitglieder seiner Eigentümer-Teams, Projektadministratoren und Projektinhaber sichtbar.

## Versionsverlauf

**Versionsverlauf** im Menü **⋯** der Karte **Postmortem** listet die früheren Versionen des Postmortems auf, die neueste zuerst:

- eine jedes Mal, wenn eine Bearbeitungssitzung endet, die es geändert hat, mit dem Zeitpunkt ihres Endes und der Person, die zuletzt bearbeitet hat;
- eine mit der Markierung **Bevor es ersetzt wurde** jedes Mal, wenn eine Vorlage, ein KI-Entwurf oder eine Wiederherstellung seinen Inhalt ersetzt hat;
- die, die Ihr Team gespeichert hat. Um eine zu speichern, geben Sie über **Version speichern** einen Namen ein, etwa **An den Kunden gesendet**, und klicken Sie darauf: Die Version bewahrt das Postmortem in seinem jetzigen Stand.

Klicken Sie auf eine Version, um sie zu lesen: **Änderungen seitdem** zeigt die seitdem hinzugefügten und entfernten Zeilen, und **Damaliger Stand** zeigt die Version so, wie sie war. **Diese Version wiederherstellen** setzt das Postmortem für alle, die daran schreiben, auf diesen Stand zurück. Der Inhalt unmittelbar davor wird zuerst als Version aufbewahrt, sodass sich auch eine Wiederherstellung rückgängig machen lässt.

Um das Postmortem anderswo zu verwenden, öffnen Sie dasselbe Menü **⋯**: **Als Markdown kopieren** kopiert es in seinem jetzigen Stand, **Markdown herunterladen** speichert es als Datei, die nach dem Vorfall benannt ist, etwa `incident-42-postmortem.md`, und **Drucken oder als PDF speichern** öffnet den Druckdialog Ihres Browsers, in dem Sie es drucken oder als PDF speichern können. Gedruckt wird nur das Postmortem: der Name des Vorfalls und die Fakten, auf denen es beruht, dann sein Inhalt, ohne seine Kommentare. Wenn Sie die Seite in Ihrem Browser mit Ctrl+P (⌘P auf einem Mac) drucken, wird dasselbe gedruckt. Alle drei Aktionen kann jeder ausführen, der das Postmortem lesen kann.

Eine Version zu speichern erfordert die Rolle Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Create Postmortem Version, und eine wiederherzustellen erfordert zusätzlich, das Postmortem schreiben zu dürfen. Versionen zu lesen erfordert dasselbe, wie den Vorfall zu lesen. Eine Version ändert sich nie, und nur Projektinhaber und Projektadministratoren können eine löschen, über die API.

## Mit einer Vorlage oder einem KI-Entwurf beginnen

**Vorlage anwenden** und **Mit KI generieren** füllen das Postmortem für Sie aus. Sie stehen im Menü **⋯** der Karte **Postmortem** und, solange das Postmortem leer ist, unter **Beginnen mit** darunter: **Vorlage anwenden**, sobald das Projekt eine Postmortem-Vorlage hat, und **Mit KI generieren**, solange KI für das Projekt eingeschaltet ist. Ein leeres Postmortem übernimmt die Vorlage oder den Entwurf sofort, für alle, die daran schreiben: Lesen und ändern Sie den Text wie Ihre eigenen Worte. Ein geschriebenes fragt zuerst nach, mit **Postmortem ersetzen?**: **Ersetzen** ersetzt seinen Inhalt für alle, die daran schreiben, und bewahrt den bisherigen Inhalt in seinem Versionsverlauf auf, markiert als **Bevor es ersetzt wurde**, sodass Sie ihn wiederherstellen können. Siehe [Versionsverlauf](#versionsverlauf).

### Eine Vorlage anwenden

**Vorlage anwenden** erscheint, sobald das Projekt eine Postmortem-Vorlage hat. Vorlagen legen Sie unter **Vorfälle → Einstellungen → Vorlagen & Notizen → Postmortem-Vorlagen** an: siehe [Postmortem-Vorlagen](/docs/incidents/settings#postmortem-vorlagen). In OneUptime Cloud erfordern Vorlagen den Growth-Plan.

Klicken Sie auf **Vorlage anwenden**, wählen Sie im Dialog **Postmortem-Vorlage anwenden** unter **Vorlage auswählen** eine aus und klicken Sie auf **Vorlage anwenden**. Hat das Projekt nur eine Vorlage, ist sie bereits ausgewählt.

### Mit KI generieren

Klicken Sie auf **Mit KI generieren**. Der Dialog **Postmortem mit KI generieren** bietet unter **Vorlage auswählen** eine Gliederung an: **Standard Postmortem**, **Detailed Technical Postmortem** oder **Brief Postmortem**, danach Ihre eigenen Postmortem-Vorlagen. **Vorlagenvorschau** zeigt die Gliederung, und Sie können sie vor dem Generieren ändern.

Klicken Sie unten im Dialog auf **Mit KI generieren**. OneUptime AI liest den Vorfall (seine Beschreibung, Ursache und Behebung, seine Status-Zeitachse, seine öffentlichen und privaten Notizen, die Nachrichten in seinem Slack- oder Microsoft Teams-Kanal und was in [seinen Anrufen](/docs/workspace-connections/video-calls#anruf-transkripte) gesagt wurde) und schreibt das Postmortem in Ihrer Gliederung. Es wird wie eine Vorlage eingefügt.

Das Generieren erfordert, dass KI für das Projekt eingeschaltet ist, unter **Projekteinstellungen → KI → KI-Funktionen**, und einen LLM-Anbieter: siehe [LLM-Anbieter](/docs/ai/llm-provider). Außerdem erfordert es die Rolle Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Edit Incident: Wer das Postmortem schreiben kann, kann es auch generieren.

### OneUptime AI den Entwurf schreiben lassen, wenn ein Vorfall behoben wird

Ist **Postmortem entwerfen, wenn ein Vorfall gelöst wird** eingeschaltet, entwirft OneUptime AI das Postmortem jedes Mal, wenn ein Vorfall behoben wird, speichert es als Notiz und postet es zur Prüfung durch Ihr Team im Feed des Vorfalls. Der Schalter ist unter **Vorfälle → KI → Einstellungen**, und er ist bei neuen Projekten eingeschaltet.

- Er ersetzt nie eine Notiz, die schon geschrieben ist.
- Er schreibt nie in ein Postmortem, das schon veröffentlicht ist, wo der Entwurf ungeprüft auf die Statusseite käme.
- Schreibt oder veröffentlicht Ihr Team das Postmortem, während der Entwurf entsteht, bleibt das Postmortem, wie es ist. Der Entwurf wird als **Draft by OneUptime AI** in seinem [Versionsverlauf](#versionsverlauf) aufbewahrt, wo Sie ihn lesen oder wiederherstellen können, und der Feed des Vorfalls sagt das.
- Er erfordert, dass KI für das Projekt eingeschaltet ist, und hält für den Tag an, sobald das Projekt seine täglichen KI-Limits erreicht. Siehe [Auto-Postmortem](/docs/ai/ai-sre#automatisches-postmortem).
- Ist das Transkript des Anrufs zum Vorfall noch unterwegs, wenn der Vorfall behoben wird, wartet er, bis OneUptime AI es gelesen hat, damit der Entwurf berücksichtigt, was im Anruf gesagt wurde: bis zu sechs Stunden, während der Anbieter das Transkript vorbereitet. Siehe [Jeden Anruf aufzeichnen und transkribieren](/docs/workspace-connections/video-calls#jeden-anruf-aufzeichnen-und-transkribieren).

#### Festlegen, welche Vorfälle einen Entwurf erhalten, und mit welcher Vorlage

Ohne Regel erhält jeder gelöste Vorfall einen Entwurf in der Standardgliederung von OneUptime AI. **Postmortem-Regeln** unter **Weitere Einstellungen** auf derselben Seite ändern das:

- Eine Regel passt auf **Alle Vorfälle** oder auf **Nur Vorfälle, die den Bedingungen entsprechen** zu Monitoren, Schweregraden, Labels, Monitor-Labels, Titel und Beschreibung, so wie eine KI-Regel.
- Ihre **Vorlagen** sind die Postmortem-Vorlagen, denen der Entwurf folgen darf. Ohne Vorlage folgt der Entwurf der Standardgliederung; mit einer dieser Vorlage; mit mehreren der, die nach Einschätzung von OneUptime AI am besten zum Vorfall passt. Der Beitrag des Entwurfs im Feed nennt die Vorlage, der er gefolgt ist.
- Ihr **LLM-Anbieter** unter **Weitere Felder** ist der Anbieter, mit dem OneUptime AI den Entwurf schreibt und seine Vorlage wählt. Ist keiner ausgewählt, ist es der Standardanbieter des Projekts, sonst der globale. Der Beitrag des Entwurfs im Feed nennt den Anbieter, den eine Regel gewählt hat, oder den, der stattdessen genutzt wurde, und warum. Siehe [Welchen LLM-Anbieter eine Regel nutzt](/docs/ai/ai-sre#welchen-llm-anbieter-eine-regel-nutzt).
- Es entscheidet die erste aktivierte Regel, die auf den Vorfall passt, von oben in der Liste gezählt: Ziehen Sie eine Regel, um ihre Position zu ändern. Ein Vorfall, auf den keine Regel passt, erhält keinen Entwurf, und solange sich die Regeln nicht lesen lassen, erhält ihn kein Vorfall.
- **Postmortem entwerfen, wenn ein Vorfall gelöst wird** bleibt der einzige Schalter, der Entwürfe ausschaltet. Regeln entscheiden nur über die Entwürfe, die OneUptime AI von sich aus schreibt: **Mit KI generieren** bietet jede Gliederung an, was auch immer sie sagen.
- Regeln anlegen, bearbeiten und umsortieren erfordert die Rolle Projektinhaber oder Projektadministrator. In OneUptime Cloud erfordern Vorlagen den Growth-Plan: Darunter entscheiden Regeln weiterhin, welche Vorfälle einen Entwurf erhalten, und jeder Entwurf folgt der Standardgliederung.

## Es auf Ihrer Statusseite veröffentlichen

Ein veröffentlichtes Postmortem ist das abschließende Update des Vorfalls für Ihre Kunden: Die Statusseite zeigt die Notiz, hervorgehoben in der Zeitleiste des Vorfalls, mit ihren Anhängen zum Herunterladen. Solange es veröffentlicht ist, erreicht auch das, was Ihr Team schreibt, die Statusseite, wenige Sekunden nach einer Tipppause.

:::steps
### Auf Veröffentlichung bearbeiten klicken

Klicken Sie auf der Karte **Veröffentlichung** unter dem Postmortem auf **Veröffentlichung bearbeiten**. Der Dialog fragt alles auf einer Seite ab: **Postmortem-Anhänge**, dann **Auf Statusseite veröffentlichen**, das anfangs aus ist, sodass das Postmortem bei Ihrem Team bleibt.

### Auf Statusseite veröffentlichen einschalten

Schalten Sie **Auf Statusseite veröffentlichen** ein. Zwei weitere Felder erscheinen: **Abonnenten benachrichtigen**, das eingeschaltet ist, und **Postmortem veröffentlicht am**, das auf jetzt steht.

### Entscheiden, wer informiert wird und wann es erscheint

Schalten Sie **Abonnenten benachrichtigen** aus, um zu veröffentlichen, ohne Abonnenten zu informieren. Ändern Sie **Postmortem veröffentlicht am**, um neben dem Postmortem eine andere Zeit anzuzeigen.

### Veröffentlichen

Klicken Sie auf **Änderungen speichern**. Die Karte zeigt jetzt **Postmortem auf der Statusseite sichtbar?**, **Abonnenten benachrichtigen**, **Abonnenten-Benachrichtigungsstatus** und **Postmortem veröffentlicht am**.
:::

Was entscheidet, ob Kunden es sehen und davon erfahren:

- **Der Vorfall muss auf der Statusseite stehen.** Eine Statusseite zeigt ein Postmortem nur bei einem Vorfall, den sie anzeigt: **Auf Statusseite sichtbar** eingeschaltet, und der Vorfall nicht privat.
- **Die Notiz muss etwas sagen.** Ein Postmortem, das mit leerer Notiz veröffentlicht wird, wird nicht angezeigt, und niemand wird informiert.
- **Abonnenten werden einmal informiert**, wenn die Statusseite das Postmortem zum ersten Mal zeigt. Erneutes Speichern oder Bearbeiten, während es veröffentlicht ist, aktualisiert die Seite und informiert niemanden. Wird es von der Seite genommen und erneut veröffentlicht, werden sie erneut informiert. Eines, das veröffentlicht wird, während sein Vorfall verborgen ist, wird gesendet, wenn der Vorfall sichtbar gemacht wird.
- **Abonnenten benachrichtigen wird gelesen, wenn die Benachrichtigung hinausgeht.** Es nach der Veröffentlichung einzuschalten, sendet nichts.

**Abonnenten-Benachrichtigungsstatus** zeigt, ob die Benachrichtigung hinausgegangen ist, und bietet **Wiederholen** an, wenn sie fehlgeschlagen ist. Siehe [Das Postmortem](/docs/status-pages/subscribers#das-postmortem) für jeden Fall und [Erneut versuchen und erneut senden](/docs/status-pages/subscribers#wiederholen-und-erneut-senden).

**Postmortem veröffentlicht am** ist auch der Zeitpunkt, zu dem das Postmortem für die Messung **Zeit bis zum Postmortem** als veröffentlicht gilt: siehe [Vorgefertigte Messungen](/docs/incidents/settings#vorgefertigte-messungen).

## Verfolgen, wo jedes Postmortem steht

Das Postmortem jedes Vorfalls hat einen der Postmortem-Status des Projekts, angezeigt unter **Status** oben auf seiner Karte **Postmortem**. Ein neues Projekt hat vier. Ein Postmortem in **Nicht gestartet** oder **Entwurf** steht noch aus, eines in **Abgeschlossen** oder **Nicht erforderlich** nicht:

| Status | Was er bedeutet | Steht noch aus |
| --- | --- | --- |
| **Nicht gestartet** | Dieses Postmortem hat noch niemand geschrieben. | Ja |
| **Entwurf** | Das Postmortem wird geschrieben. | Ja |
| **Abgeschlossen** | Das Postmortem ist geschrieben und fertig. | Nein |
| **Nicht erforderlich** | Dieser Vorfall braucht kein Postmortem. | Nein |

### Wie sich ein Postmortem bewegt

OneUptime verschiebt ein Postmortem in drei Momenten von selbst:

- Das Postmortem eines neuen Vorfalls beginnt in **Nicht gestartet**, in **Entwurf**, wenn der Vorfall mit einer Notiz gemeldet wird, oder in **Abgeschlossen**, wenn diese Notiz gleich mit veröffentlicht wird.
- Die erste Notiz eines Postmortems in **Nicht gestartet** verschiebt es nach **Entwurf**, ob jemand sie schreibt, eine Vorlage anwendet oder OneUptime AI sie entwirft.
- Die Veröffentlichung auf der Statusseite verschiebt es nach **Abgeschlossen**, sofern es nicht schon fertig ist.

Es bewegt sich nie zurück: Die Notiz zu leeren oder das Postmortem von der Statusseite zu nehmen, lässt seinen Status, wo er ist. Ein Status, den jemand im selben Speichervorgang wählt, gilt immer.

### Selbst verschieben

Klicken Sie auf den Status, auf der Seite **Postmortem** des Vorfalls oder in seiner Zeile der Postmortem-Liste, und wählen Sie einen unter **Postmortem verschieben nach**. Das Postmortem wird sofort verschoben. Ein Postmortem zu verschieben erfordert die Rollen, die eines schreiben, und jeder, der den Vorfall lesen kann, sieht, wo sein Postmortem steht.

### Eigene Status anlegen

Hat Ihr Prozess einen eigenen Schritt, etwa eine Prüfung, legen Sie einen Status dafür an. Öffnen Sie **Vorfälle → Einstellungen → Vorlagen & Notizen → Postmortem-Status**, klicken Sie auf **Postmortem-Status erstellen** und geben Sie ihm einen Namen, etwa **In Prüfung**, eine Farbe und eine Beschreibung. Ein neuer Status kommt direkt über **Abgeschlossen**; ziehen Sie einen Status, um seine Position zu ändern. In OneUptime Cloud braucht das Hinzufügen oder Ändern eines Status den Plan **Growth** oder höher.

Die Position eines Status bestimmt, als was er zählt, angezeigt unter **Zählt als**: über **Entwurf** als **Nicht gestartet**, ab **Entwurf** abwärts als **Läuft gerade**, ab **Abgeschlossen** abwärts als **Fertig**, und dann steht er nicht mehr aus. **In Prüfung**, dazwischen, steht noch aus; **Nicht erforderlich**, unter **Abgeschlossen**, nicht.

**Nicht gestartet**, **Entwurf** und **Abgeschlossen** sind vordefiniert, weil OneUptime Postmortems in sie verschiebt: Sie können sie umbenennen und umfärben, aber nicht löschen oder archivieren, und sie behalten ihre Reihenfolge. Archivieren Sie einen Status, den Sie nicht mehr nutzen, über das Menü **⋯** seiner Zeile: Niemand kann ein Postmortem mehr dorthin verschieben, die Postmortems darin bleiben, bis jemand sie verschiebt, und die Liste filtert weiterhin danach. **Archivierte Postmortem-Status**, eingeklappt unter der Tabelle, listet sie auf, mit **Aus dem Archiv holen**, um einen zurückzuholen. Status anzulegen, zu bearbeiten und zu löschen erfordert die Rolle Projektinhaber, Projektadministrator oder Vorfall-Administrator oder eine benutzerdefinierte Rolle mit der passenden Berechtigung für Postmortem-Status.

## Alle Postmortems sehen

**Vorfälle → Postmortem-Analysen** listet das Postmortem jedes Vorfalls im Projekt auf, das neueste zuerst, mit den Spalten **Vorfall**, **Titel**, **Postmortem-Status**, **Schweregrad**, **Eigentümer** und **Gemeldet**. **Anzeigen** in einer Zeile öffnet die Seite **Postmortem** des Vorfalls.

Über der Liste zählt eine Kachel pro Status die Postmortems darin. Klicken Sie auf eine Kachel, um nur diese aufzulisten, und erneut, um wieder alle aufzulisten.

Filtern Sie die Liste mit den Chips darüber: **Eigentümer**, eine Person oder ein Team; **Schweregrad**; **Postmortem-Status**; **Vorfallsstatus**; **Beschriftungen**; und **Betroffene Ressourcen**. Um zu sehen, welche Postmortems ein Team für Ihre schwersten Vorfälle noch schuldet, wählen Sie das Team unter **Eigentümer**, den Schweregrad unter **Schweregrad** und **Nicht gestartet** und **Entwurf** unter **Postmortem-Status**. Die Filter stehen in der Adresse der Seite, sodass Sie die Liste als Lesezeichen speichern oder teilen können.

Um viele auf einmal zu ändern, wählen Sie sie aus und öffnen Sie **Massenaktionen**: **Postmortem-Status ändern** verschiebt sie alle in einen Status, etwa **Nicht erforderlich** für Vorfälle, die keines brauchen, und **Eigentümer hinzufügen** und **Eigentümer entfernen** ändern, wem sie gehören.

## Maßnahmen verfolgen

Die Maßnahmen eines Postmortems sind das, was Ihr Team tun wird, damit der Vorfall nicht wieder passiert. Jede ist ein eigener Eintrag am Vorfall, mit einem Eigentümer, einer Priorität, einem Fälligkeitsdatum und einem Status, sodass keine davon eine Zeile in der Notiz bleibt, der niemand nachgeht. Die Karte **Maßnahmen** steht unter der Karte **Postmortem** auf der Seite **Postmortem** des Vorfalls.

- Um eine Maßnahme hinzuzufügen, geben Sie sie in die Zeile unter der Liste ein und klicken Sie auf **Maßnahme hinzufügen**.
- Um einer Maßnahme einen Eigentümer zu geben, wählen Sie in ihrem Menü **⋯** die Option **Mir zuweisen** oder **Jemand anderem zuweisen**.
- Um einer Maßnahme ein Fälligkeitsdatum zu geben, wählen Sie in ihrem Menü **⋯** die Option **Maßnahme bearbeiten** und legen Sie ihr **Fälligkeitsdatum** fest. Eine offene Maßnahme, deren Fälligkeitsdatum verstrichen ist, zeigt in Rot an, dass sie überfällig ist.
- Um zu zeigen, welche am wichtigsten sind, legen Sie im selben Dialog ihre **Priorität** fest: **Hoch**, **Mittel** oder **Niedrig**. Sie ist optional.
- Um anzugeben, wo die Arbeit verfolgt wird, etwa in einem Ticket in Jira oder ServiceNow, tragen Sie im selben Dialog dessen Adresse unter **Link** ein. Die Maßnahme zeigt sie dann als Link, der sich in einem neuen Tab öffnet. [Ein Workflow kann ihn ausfüllen](#jira-oder-servicenow-auf-dem-laufenden-halten).
- Um eine Maßnahme zu schließen, haken Sie sie ab, sobald sie erledigt ist. **Als „Wird nicht erledigt“ markieren** in ihrem Menü **⋯** schließt sie, wenn das Team beschließt, sie nicht umzusetzen, und **Wieder öffnen** öffnet sie erneut. Jede zeigt, wer sie wann geschlossen hat.

Die Karte zeigt, wie viele erledigt sind, ohne die als **Wird nicht erledigt** markierten mitzuzählen. Das Hinzufügen, Schließen und Übergeben einer Maßnahme wird im Feed des Vorfalls festgehalten.

### Die Maßnahmen aus Ihrer Notiz verfolgen

Der Entwurf von OneUptime AI und jede Postmortem-Vorlage enden mit einem Abschnitt für Maßnahmen: einer Checkliste oder einer Tabelle mit den Spalten `Owner`, `Priority` und `Due Date`. Hat die Notiz einen solchen Abschnitt, nennt die Karte die Punkte, die am Vorfall noch nicht verfolgt werden, mit einer Schaltfläche, die sie alle übernimmt. Jeder Punkt wird zu einer Maßnahme:

- ein abgehaktes Kästchen wird als erledigt übernommen;
- ein Fälligkeitsdatum, das die Notiz als Datum schreibt, etwa 2026-11-20, wird zu ihrem Fälligkeitsdatum, in Ihrer Zeitzone;
- eine Priorität `High`, `Medium` oder `Low` wird zu ihrer Priorität, und der erste Link darin wird zu ihrem Link;
- ein Punkt, der seinem Titel nach schon verfolgt wird, bleibt außen vor, sodass erneutes Übernehmen nichts hinzufügt.

Die Überschrift des Abschnitts kann `Action Items`, `Follow-ups`, `Next Steps` oder `How We Prevent It` lauten, oder dieselben Wörter in einer anderen Sprache des Dashboards.

### Eine Maßnahme in einen Pull Request, einen Test oder einen Monitor verwandeln

Jede offene Maßnahme kann über ihr Menü **⋯** zu dem werden, was sie verlangt:

| Aktion | Was passiert |
| --- | --- |
| **Pull Request mit KI öffnen** | OneUptime AI nimmt die Änderung in einem Repository Ihrer Wahl vor und öffnet einen Pull Request zur Prüfung. Der Vorfall und sein Postmortem gehen mit der Anfrage mit. |
| **Test mit KI schreiben** | OneUptime AI schreibt einen Test, der den Vorfall erkannt hätte, im eigenen Test-Framework des Repositorys, und öffnet damit einen Pull Request. |
| **Monitor erstellen** | **Monitor erstellen** öffnet sich mit dem Namen der Maßnahme. Sobald der Monitor erstellt ist, verweist die Maßnahme auf ihn und ist erledigt. |

Die Maßnahme zeigt dann, was aus ihr geworden ist: den Stand ihrer Aufgabe, etwa **Aufgabe läuft** oder **Pull Request offen**, verlinkt mit der Aufgabe in [Code](/docs/ai/ai-agent), und ihren Pull Request; oder den Monitor. Wird der Pull Request gemergt, ist die Maßnahme von selbst erledigt, und der Feed des Vorfalls vermerkt das.

Die beiden KI-Aktionen erfordern, dass KI für das Projekt eingeschaltet ist, und ein Repository, in dem OneUptime AI arbeiten kann. Ist keines verbunden, bietet das Menü stattdessen **Repository verbinden** an. Eine Anfrage erfordert dasselbe wie eine Anfrage in Code, dazu die Berechtigung, die Maßnahme zu bearbeiten.

Bei einem privaten Vorfall lesen die Aufgabe und ihren Pull Request nur die, die den Vorfall lesen dürfen. Die Anfrage nennt den Vorfall nur mit seiner Nummer und bittet OneUptime AI, ihn aus dem Pull Request herauszuhalten, den jeder mit Zugriff auf das Repository liest.

### Alle Maßnahmen sehen

**Vorfälle → Maßnahmen** listet die Maßnahmen aller Postmortems im ganzen Projekt auf, die am frühesten fälligen zuerst, jeweils mit Vorfall, Eigentümer, Priorität, Fälligkeitsdatum, Status und Link. Ein Klick auf die Spalte **Priorität** bringt die wichtigsten nach oben. Filtern Sie die Liste nach **Status**, **Eigentümer**, **Priorität** und **Fälligkeitsdatum**; **Anzeigen** in einer Zeile öffnet die Seite **Postmortem** des Vorfalls.

Maßnahmen zu lesen erfordert dasselbe, wie den Vorfall zu lesen. Sie hinzuzufügen, zu ändern und zu löschen erfordert die Rolle Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der passenden Berechtigung für Postmortem-Maßnahmen. Die Maßnahmen eines privaten Vorfalls sind wie der Vorfall selbst nur für seine Eigentümer-Benutzer, die Mitglieder seiner Eigentümer-Teams, Projektadministratoren und Projektinhaber sichtbar.

### Jira oder ServiceNow auf dem Laufenden halten

Verfolgt Ihr Team seine Arbeit in einem anderen Tool, legt ein [Workflow](/docs/workflows/index) dort für jede Maßnahme ein Ticket an und trägt dessen Adresse als **Link** der Maßnahme ein. OneUptime hat keinen eigenen Abgleich: Nichts verlässt es, solange kein Workflow, den Sie einschalten, es sendet.

Beginnen Sie für Jira mit zwei Vorlagen, unter **Jira** im Dialog **Arbeitsablauf erstellen**:

- **Create a Jira issue when a postmortem action item is added** legt für jede neue Maßnahme ein Issue an.
- **Close the postmortem action item when its Jira issue is done** schließt die Maßnahme in OneUptime, wenn die Arbeit in Jira erledigt ist.

[Vorlagen für Maßnahmen](/docs/integrations/jira#vorlagen-für-maßnahmen) sagt, was jede braucht.

Für ServiceNow oder ein anderes Tool mit einer API bauen Sie den Workflow aus drei Bausteinen:

1. Der Trigger **Bei Erstellung: Postmortem-Maßnahme**. Klicken Sie unter **Weiterzugebende Felder** auf **Feld hinzufügen** und wählen Sie, was das Ticket braucht, etwa **Beschreibung** und **Priorität**.
2. Ein Baustein **API-Aufruf POST (JSON)**, der das Ticket anlegt, wie es [ServiceNow](/docs/integrations/servicenow#den-datensatz-anlegen) für einen Vorfall zeigt. Setzen Sie seine **Kennung** auf `create-ticket`.
3. Ein Baustein **Postmortem-Maßnahme aktualisieren (einzeln)**, der die Adresse des Tickets zurückschreibt. Setzen Sie seine **Abfrage** auf `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}` und seine **Daten (JSON-Objekt)** auf:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

Um die Maßnahme aus dem anderen Tool heraus zu schließen, lassen Sie es einen zweiten Workflow mit einem **Webhook**-Trigger aufrufen, der die Maßnahme über ihren `link` findet, wie es die zweite Jira-Vorlage tut.

Für die Maßnahmen eines privaten Vorfalls startet kein Workflow, sie bleiben also in OneUptime.

## Postmortems von Episoden

Eine Vorfallepisode hat ebenfalls eine Seite **Postmortem**, unter **Untersuchung**: eine Aufarbeitung für jeden Vorfall der Episode. Klicken Sie auf **Postmortem bearbeiten**, um sie zu schreiben, und auf **Änderungen speichern**, um sie zu speichern: Das Postmortem einer Episode wird in einem Dialog geschrieben, nicht gemeinsam, und hat keine Kommentare und keinen Versionsverlauf. **Vorlage anwenden** und **Mit KI generieren** auf seiner Karte öffnen diesen Dialog mit ausgefülltem Postmortem, das Sie vor dem Speichern lesen und ändern können, und die KI liest die Episode und ihre zugehörigen Vorfälle.

Das Postmortem einer Episode ist nur die Notiz: Es hat keine Anhänge, und keine Statusseite zeigt es. OneUptime AI entwirft keines von selbst, wenn eine Episode behoben wird. Das Generieren erfordert die Rolle Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Edit Incident Episode. Es hat auch keinen Status, und die Postmortem-Liste lässt es aus.

Warnungen und Wartungsereignisse haben kein Postmortem.

## Über die API

Ein Postmortem ist eine Gruppe von Feldern am Vorfall, gelesen und geschrieben über `/api/incident` wie der Rest des Vorfalls:

| Feld | Was es ist |
| --- | --- |
| `postmortemNote` | Der Inhalt des Postmortems, in Markdown, so wie Ihr Team ihn zuletzt geschrieben hat. |
| `showPostmortemOnStatusPage` | Ob das Postmortem auf Ihren Statusseiten veröffentlicht ist. Beginnt mit `false`. |
| `notifySubscribersOnPostmortemPublished` | Ob Abonnenten informiert werden, wenn es veröffentlicht wird. Beginnt mit `true`. |
| `postmortemPostedAt` | Die Zeit, die die Statusseite daneben anzeigt. |
| `postmortemStatusId` | Der Status des Postmortems: einer der Status des Projekts, unter `/api/incident-postmortem-status`. |

Eine über die API geschriebene `postmortemNote` wird in das Postmortem eingearbeitet, das Ihr Team gerade schreibt: Jeder offene Editor zeigt sie sofort, und Änderungen, die noch nicht in der Notiz stehen, bleiben erhalten. Der Feed des Vorfalls hält sie sofort fest.

`showPostmortemOnStatusPage` als `true` über eine geschriebene `postmortemNote` zu schreiben, veröffentlicht das Postmortem, wie es **Veröffentlichung bearbeiten** tut. Das verschiebt das Postmortem außerdem nach **Abgeschlossen**, sofern derselbe Schreibvorgang nicht `postmortemStatusId` setzt.

Die Kommentare eines Postmortems sind eigene Datensätze, unter `/api/incident-postmortem-comment`: jeder mit seiner `incidentId`, seiner `note`, der `threadId` des Kommentars, auf den er antwortet, dem `quotedText`, an dem er hinterlassen wurde, den `mentionedUserIds`, die er benachrichtigt, und, beim Kommentar, der einen Thread beginnt, `isResolved`. Seine Versionen liegen unter `/api/incident-postmortem-version`: jede mit `incidentId`, `markdown`, `name` und `kind` (`Saved`, `EditingSession` oder `BeforeReplace`). Eine Version, die Sie anlegen, bewahrt das Postmortem in seinem Stand in diesem Moment, welches `markdown` Sie auch senden.

Die Maßnahmen eines Postmortems sind eigene Datensätze, unter `/api/incident-postmortem-action-item`: jede mit `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` oder `Low`), `dueDate`, `link` (eine Adresse mit `http` oder `https`) und `status` (`Open`, `Done` oder `WontDo`). Workflows können starten, wenn eine erstellt, geändert oder gelöscht wird. Ein Workflow kann diese Felder auch selbst setzen.

## Fehlerbehebung

:::details Das Postmortem zeigt Offline oder Nicht gespeichert
**Offline** bedeutet, dass die Seite die Verbindung zu OneUptime verloren hat. Schreiben Sie weiter: Ihre Änderungen bleiben auf der Seite und werden gesendet, sobald die Verbindung wieder steht; dann zeigt die Seite wieder **Gespeichert** an. **Nicht gespeichert** bedeutet, dass OneUptime Ihre letzten Änderungen nicht gespeichert hat: Sie können das Postmortem nicht mehr ändern, oder es ist zu groß, um es zu speichern, und sein Tooltip sagt, was zutrifft. Bevor Sie die Seite verlassen, kopieren Sie Ihren Text mit **Als Markdown kopieren**. Ein Postmortem, das zu groß zum Speichern ist, wird wieder gespeichert, sobald Sie einen Teil davon entfernen.
:::

:::details Vorlage anwenden fehlt auf der Karte
Das Projekt hat noch keine Postmortem-Vorlage, oder Ihre Rolle kann sie nicht lesen. Legen Sie eine unter **Vorfälle → Einstellungen → Vorlagen & Notizen → Postmortem-Vorlagen** an. In OneUptime Cloud erfordern Vorlagen den Growth-Plan.
:::

:::details Mit KI generieren meldet, dass KI aus ist oder Ihnen die Berechtigung fehlt
Schalten Sie KI unter **Projekteinstellungen → KI → KI-Funktionen** ein. Das Generieren erfordert die Rolle Projektinhaber, Projektadministrator, Projektmitglied, Vorfall-Administrator oder Vorfall-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Edit Incident.
:::

:::details Das Postmortem steht nicht auf der Statusseite
Prüfen Sie drei Dinge: **Auf Statusseite veröffentlichen** ist eingeschaltet, die Notiz ist nicht leer, und der Vorfall wird auf der Statusseite angezeigt (**Auf Statusseite sichtbar** eingeschaltet, und nicht privat).
:::

:::details Abonnenten wurden über das Postmortem nicht informiert
**Abonnenten benachrichtigen** war bei der Veröffentlichung aus, oder der Vorfall ist verborgen: Dann wird es gesendet, sobald der Vorfall sichtbar gemacht wird. **Abonnenten-Benachrichtigungsstatus** auf der Karte sagt, was zutrifft.
:::

:::details Kein KI-Entwurf erschien, als der Vorfall behoben wurde
Der Vorfall hatte bereits eine Notiz, das Postmortem war schon veröffentlicht, keine Postmortem-Regel passte auf ihn, oder **Postmortem entwerfen, wenn ein Vorfall gelöst wird** ist aus. KI muss für das Projekt eingeschaltet sein, und das Projekt darf seine täglichen KI-Limits nicht erreicht haben. Ist das Transkript des Anrufs zum Vorfall noch unterwegs, kommt der Entwurf, sobald OneUptime AI es gelesen hat.
:::

:::details Der Status eines Postmortems hat sich nicht bewegt, als seine Notiz geschrieben wurde
Nur ein Postmortem in **Nicht gestartet** oder in einem eigenen Status über **Entwurf** bewegt sich von selbst, bei seiner ersten Notiz. Eines, das schon in Arbeit oder fertig ist, bleibt, wo es ist, ebenso ein Status, den jemand im selben Speichervorgang gewählt hat. Verschieben Sie es selbst über seinen Status: siehe [Selbst verschieben](#selbst-verschieben).
:::

## Nächste Schritte

:::cards
- [Vorfälle – Übersicht](/docs/incidents/index): Die übrigen Seiten des Vorfalls, vom Deklarieren bis zum Beheben.
- [Vorfalleinstellungen & Automatisierung](/docs/incidents/settings): Postmortem-Vorlagen und die Messung der Zeit bis zum Postmortem.
- [Abonnenten & Ankündigungen](/docs/status-pages/subscribers): Alles, was eine Statusseite ihren Abonnenten mitteilt.
- [AI SRE](/docs/ai/ai-sre): Was OneUptime AI nach einem Vorfall von selbst tut.
:::
