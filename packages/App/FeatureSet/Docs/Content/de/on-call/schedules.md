# Bereitschaftspläne

Ein Bereitschaftsplan legt fest, wer gerade Bereitschaft hat. Die Personen darin wechseln sich ab: Jede hat eine Zeit lang Bereitschaft, dann übernimmt die nächste. Nehmen Sie einen Plan in die Eskalationsregeln einer Bereitschaftsrichtlinie auf, und die Richtlinie alarmiert auf dieser Stufe, wer im Plan gerade Bereitschaft hat.

> [!NOTE]
> In OneUptime Cloud gibt es Bereitschaftspläne ab dem Tarif **Growth**. Ein Plan, den ein Projekt noch hat, alarmiert die Personen darin weiterhin über die Eskalationsregeln, die ihn nennen, auch nachdem eine Growth-Testphase endet oder der Tarif herabgestuft wird. Unterhalb von **Growth** zeigt die Seite **Bereitschaftspläne** daher den Tarifhinweis und darunter die noch eingerichteten Pläne, die Sie dort löschen können. Einen Plan anzulegen oder zu ändern, braucht **Growth**.

:::cards
- [Wer sich abwechselt](#wer-sich-abwechselt): Einen Bereitschaftsplan mit seiner ersten Rotation anlegen.
- [Ebenen](#ebenen): Rotationen stapeln, Bereitschaftszeiten begrenzen und eine Vertretung darunter legen.
- [Wenn jemand abwesend ist](#wenn-jemand-abwesend-ist): Jemanden in der Rotation überspringen, bis die Person zurück ist.
- [Feiertage](#feiertage): Die Feiertage Ihres Teams einmal hinterlegen und eine Ebene an ihnen aus der Bereitschaft nehmen.
- [Bereitschaftszeiten](#bereitschaftszeiten): Festlegen, dass in einem Bereitschaftsplan nur während der aktiven Stunden seiner Ebenen jemand Bereitschaft haben soll.
- [API und Terraform](#bereitschaftspläne-mit-der-api-oder-terraform-anlegen): Bereitschaftspläne und ihre Rotationen als Code anlegen.
:::

## Wer sich abwechselt

Wenn Sie auf der Seite **Bereitschaftspläne** einen Plan anlegen, fragt das Formular nach seinem **Name** und **Wer wechselt sich ab?**. Die Personen, die Sie wählen, bilden die erste Ebene des Plans, **Layer 1**, rund um die Uhr in Bereitschaft.

:::steps
1. Öffnen Sie **Bereitschaft** > **Bereitschaftspläne** und klicken Sie auf **Bereitschaftsplan erstellen**.
2. Geben Sie einen **Name** ein. Ein Name, den schon ein anderer Bereitschaftsplan des Projekts trägt, wird abgelehnt, unabhängig von Groß- und Kleinschreibung und Leerzeichen, damit sich die Pläne in jeder Auswahlliste unterscheiden lassen.
3. Klicken Sie unter **Wer wechselt sich ab?** auf **Benutzer hinzufügen** und wählen Sie die Personen in der Reihenfolge, in der sie sich abwechseln.
4. Öffnen Sie bei Bedarf **Weitere Felder**, um zu ändern, wie lange jede Schicht dauert, die Zeitzone, die Beschreibung oder die Beschriftungen.
5. Klicken Sie auf **Bereitschaftsplan erstellen**. Der neue Plan öffnet sich danach auf seiner Seite **Ebenen**, wo Sie die Rotation ändern oder weitere Ebenen hinzufügen können.
:::

Die Personen wechseln sich einzeln ab, und die erste hat Bereitschaft, sobald der Bereitschaftsplan angelegt ist:

```mermaid title="Layer 1 mit drei Personen und Schichten von 1 Woche"
flowchart TB
    alice["Alice<br/>Woche 1"] -->|"Übergabe"| bob["Bob<br/>Woche 2"]
    bob -->|"Übergabe"| carol["Carol<br/>Woche 3"]
    carol -->|"zurück zur ersten"| alice
```

**Wer wechselt sich ab?** ist optional. Bleibt die Frage leer, beginnt der Bereitschaftsplan ohne Ebenen: Er setzt niemanden in Bereitschaft, bis Sie auf seiner Seite **Ebenen** eine Ebene hinzufügen. Diese Seite öffnet sich mit **Layer 1**, bereit zum Ausfüllen, und gespeichert wird erst, wenn Sie auf **Änderungen speichern** klicken. Gefragt wird nur, wer Ebenen hinzufügen darf.

Alles andere liegt unter **Weitere Felder**, eingeklappt, bis Sie es öffnen:

| Feld | Was es bewirkt |
| --- | --- |
| **Jede Schicht dauert** | **1 Tag**, **1 Woche**, **2 Wochen** oder **1 Monat**, und **1 Woche**, solange Sie nichts ändern. Gefragt wird danach, sobald sich jemand abwechselt. Jede Person hat so lange Bereitschaft, dann übernimmt die nächste, zu der Uhrzeit, zu der der Bereitschaftsplan angelegt wurde. |
| **Zeitzone** | Die Zeitzone, in der Übergabezeiten und Bereitschaftsstunden gelten. Sie beginnt mit Ihrer eigenen. Wird sie später geändert, bleibt jede Uhrzeit, wie sie dasteht: Eine Übergabe um 09:00 bleibt um 09:00, und ein Zeitfenster am Montag bleibt am Montag. Jede Zeitzone folgt den aktuellen Regeln ihrer Region: America/Vancouver (British Columbia) bleibt ab 2026 das ganze Jahr auf UTC-7. |
| **Beschreibung** | Notizen zum Bereitschaftsplan. |
| **Beschriftungen** | Beschriftungen, um den Bereitschaftsplan zu finden und zu gruppieren. |

Solange sich jemand abwechselt und unter **Weitere Felder** nichts geändert ist, sagt die eingeklappte Überschrift, was geschehen wird: Jede Person ist eine Woche in Bereitschaft, dann übernimmt die nächste.

Auch jemand, der in das Projekt eingeladen, ihm aber noch nicht beigetreten ist, kann sich abwechseln, doch nichts alarmiert die Person, bis sie ihre Einladung annimmt, und ihr wird nichts mitgeteilt. Ihr Dienst ist eine Abdeckungslücke, und die Kanäle und der Feed jeder Bereitschaftsrichtlinie, die den Bereitschaftsplan alarmiert, sagen das und nennen sie mit dem Namen, der mit der Einladung eingegeben wurde, nie mit ihrer E-Mail-Adresse: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` in Slack und `oncall` in Microsoft Teams sagen es auch. Sobald sie beitritt, erreichen Alarmierungen sie, ihr wird mitgeteilt, welche Bereitschaftsrichtlinien sie jetzt alarmieren, und die Kanäle hören "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Bis dahin führt [Einsatzbereitschaft & Berichte](/docs/on-call/readiness) sie auf, mit dem, was zu tun ist.

## Ebenen

Die Rotation eines Bereitschaftsplans besteht aus Ebenen, auf seiner Seite **Ebenen**. Die Ebenen werden von oben nach unten gelesen: Die oberste Ebene, in der jemand Bereitschaft hat, ist die, die alarmiert. Legen Sie die Hauptrotation also nach oben und die Vertretung darunter.

```mermaid title="Die oberste Ebene, in der jemand Bereitschaft hat, alarmiert"
flowchart TB
    start["Eine Stufe<br/>alarmiert den Bereitschaftsplan"] --> first{"Hat in der obersten<br/>Ebene jemand<br/>Bereitschaft?"}
    first -->|"Ja"| pageTop["Diese Person<br/>alarmieren"]
    first -->|"Nein"| next{"Hat in der nächsten<br/>Ebene jemand<br/>Bereitschaft?"}
    next -->|"Ja"| pageNext["Diese Person<br/>alarmieren"]
    next -->|"Nein"| gap["Niemand wird alarmiert<br/>eine Abdeckungslücke"]
```

**Ebene hinzufügen** fügt eine Ebene hinzu, die wie die erste beginnt: ab sofort in Bereitschaft, jede Person eine Woche lang, rund um die Uhr. Klappen Sie eine Ebene auf, um ihr Personen hinzuzufügen und zu ändern, wann sie beginnt, wie oft sie übergibt, wann sie zum ersten Mal übergibt und zu welchen Stunden sie Bereitschaft hat:

| Feld | Was es festlegt |
| --- | --- |
| **Ebenenname** | Was die Ebene abdeckt, etwa „Werktags primär“. |
| **Turnus** | Wie lange jede Schicht dauert: **Täglich**, **Wöchentlich** oder **Benutzerdefiniert**, mit der Dauer unter **Rotieren alle**. |
| **Übergabetag und -zeit** | Wann jede Schicht an die nächste Person übergeht: Tag und Uhrzeit bei Schichten, die in Wochen zählen, sonst nur die **Übergabezeit**. |
| **Aktive Stunden** | Die Stunden, in denen die Ebene Bereitschaft hat, in der Zeitzone des Bereitschaftsplans: **24/7**, **Geschäftszeiten (Mo–Fr, 9:00–17:00)**, **Abends werktags & Wochenenden**, **Nur Werktags** oder **Benutzerdefiniert**, für **Bestimmte Tageszeiten** oder **Bestimmte Zeiten der Woche**. Außerhalb davon übernehmen die unteren Ebenen. |
| **Feiertage** | Ein Feiertagskalender, an dessen Feiertagen die Ebene frei hat, oder **Keine: auch an Feiertagen in Bereitschaft**. Siehe [Feiertage](#feiertage). |
| **Gültig ab** | Unter **Weitere Felder**: wann die erste Person der Ebene in Bereitschaft geht. |

Ein Zeitfenster unter **Bestimmte Zeiten der Woche** reicht vom Tag und der Uhrzeit unter **Von:** bis zum Tag und der Uhrzeit unter **Bis:**, und die Tage, die es anzeigt, sind die Tage seiner Bereitschaft. Ein Zeitfenster, dessen Zeiten auf andere Tage fallen als die, mit denen es gespeichert wurde, etwa eines, das über die API mit auf andere Tage datierten Zeiten geschrieben wurde, oder eines, das gespeichert wurde, bevor sich die Zeitzone seines Bereitschaftsplans geändert hat, ist auf seiner Ebene mit **Aktive Stunden zu prüfen** markiert und nennt darunter, mit welchen Tagen es gespeichert wurde. Es bleibt an den angezeigten Tagen in Bereitschaft, und **Änderungen speichern** belässt es dort: Wählen Sie die gemeinten Tage, bevor Sie speichern.

Mit aktiven Stunden ist jedes Zeitfenster eine eigene Schicht. Von 17:00 bis 07:00 ist eine Schicht, die um 07:00 am nächsten Morgen endet: in der **Zeitachse der Bereitschaftspläne**, in den E-Mails, in der mobilen App und in Slack und Microsoft Teams gleichermaßen, in der Zeitzone des Plans und auch in den Nächten der Zeitumstellung. Der Dienst einer Person umfasst alle ihre Zeitfenster bis zur nächsten Übergabe, und sie erfährt es je einmal: "You are now on-call", wenn das erste Zeitfenster ihres Dienstes beginnt, mit dem Ende dieses Fensters und dem Ende ihres Dienstes, und "You are no longer on-call", wenn sein letztes Zeitfenster endet, nicht bei jedem Zeitfenster. Um vor jedem Zeitfenster erinnert zu werden, wählen Sie eine Zeit unter **Vor Schichten erinnern**, wie [Kalender-Feeds](/docs/on-call/calendar-feeds#erinnerungen-und-neuzuweisungs-hinweise) beschreibt. Hat zwischen zwei ihrer Zeitfenster jemand anderes Bereitschaft, durch eine Überschreibung oder eine untere Ebene, oder gibt eine Änderung der Ebenen das nächste Zeitfenster jemand anderem, ist das eine Übergabe und wird als solche gemeldet. Ihre Bereitschaftszeit wird weiterhin Zeitfenster für Zeitfenster erfasst, und die Kanäle und der Feed der Bereitschaftsrichtlinie nennen weiterhin jedes Mal, wer Bereitschaft hat.

Um zu ändern, welche Ebene zuerst kommt, verwenden Sie die Pfeile auf der Karte einer Ebene: **Ebene nach oben verschieben (höhere Priorität)** oder **Ebene nach unten verschieben (niedrigere Priorität)**.

Änderungen daran, wer sich abwechselt, warten, bis Sie sie speichern. So können Sie mehrere vornehmen und prüfen, bevor sich jemandes Schicht verschiebt. Ziehen Sie Personen in eine neue Reihenfolge, fügen Sie Personen hinzu oder entfernen Sie sie, verschieben Sie eine Ebene nach oben oder unten oder löschen Sie eine, und die Seite zeigt jede Änderung, bevor sie gespeichert ist:

- Wer hinzugefügt wurde, ist mit **Neu** markiert, und wer an eine neue Stelle gezogen wurde, mit **Verschoben**. Entfernte Personen stehen unter **Beim Speichern entfernt**, jede mit **Rückgängig**.
- Eine gelöschte Ebene zeigt an, dass sie beim Speichern gelöscht wird, mit **Rückgängig**.
- Jede Ebene und der endgültige Bereitschaftsplan zeigen die Rotation so, wie sie sein wird. Der endgültige Plan ist mit **Enthält nicht gespeicherte Änderungen** markiert.
- Eine Leiste am unteren Rand der Seite nennt die Änderungen, mit **Änderungen speichern** und **Verwerfen**.

**Änderungen speichern** speichert alle Änderungen auf einmal. Wer Bereitschaft hat, wird dann einmal ermittelt, für die Ebenen, wie sie gespeichert sind: Wer in die Bereitschaft kommt, sie abgibt oder als Nächstes dran ist, erfährt es einmal, nicht einmal pro Änderung. **Verwerfen** setzt die Ebenen auf den zuletzt gespeicherten Stand zurück. Wenn Sie die Seite vor dem Speichern verlassen, wird zuerst nachgefragt: **Änderungen speichern** speichert und verlässt die Seite dann, **Weiter bearbeiten** bleibt auf der Seite, und **Änderungen verwerfen** verlässt sie ohne zu speichern.

Hat jemand anderes die Ebenen geändert, nachdem Sie die Seite geöffnet haben, werden Ihre Änderungen nicht über seine gespeichert. Die Leiste sagt das, und **Ebenen neu laden** zeigt die Ebenen im aktuellen Stand, damit Sie Ihre Änderungen erneut vornehmen. Auch eine mit **Ebene hinzufügen** angelegte Ebene und eine Änderung an den Einstellungen einer Ebene warten auf **Änderungen speichern**.

Jede Person hat ihre eigene Farbe, damit Sie ihr auf einen Blick folgen können: auf jeder Ebene, im endgültigen Plan und seinen Vertretungen und auf der **Zeitachse der Bereitschaftspläne**. In einem Plan mit bis zu acht Personen haben keine zwei dieselbe Farbe, und wenn Sie jemanden hinzufügen, ändert sich die Farbe der anderen nie.

## Wenn jemand abwesend ist

Wenn jemand in den Urlaub geht, überspringen Sie die Person, bis sie zurück ist. Klappen Sie auf der Seite **Ebenen** des Plans eine Ebene auf und klicken Sie neben ihrem Namen auf **Überspringen bis…**. Das öffnet das Formular für Abwesenheiten mit der Person unter **Wer ist abwesend?**, **Nächste Person in der Rotation** unter **Wer vertritt?** und **Beginnt** ab jetzt: Setzen Sie **Endet** auf ihre Rückkehr und speichern Sie. **Gilt für** sagt, wo sie übersprungen wird: Es steht zuerst auf **Dieser Bereitschaftsplan**. Wählen Sie **Alle Richtlinien** für jemanden, der ganz abwesend ist, oder eine Richtlinie, die den Plan verwendet. Hat die Person zu dieser Zeit schon eine Abwesenheit, sagt das Formular es neben den Zeiten, während Sie sie wählen, mit **Diese Vertretung bearbeiten**, um stattdessen jene zu ändern.

Solange die Person abwesend ist:

- Jede ihrer Schichten geht an die nächste Person der Ebene, die nicht abwesend ist: in diesem Bereitschaftsplan, oder mit **Alle Richtlinien** in jedem Plan, in dem sie ist. Die Schichten der anderen verschieben sich nicht, und ihre gehören wieder ihr, sobald sie zurück ist.
- Sind alle in einer Ebene abwesend, hat die Ebene niemanden in Bereitschaft, und die Ebenen darunter übernehmen. Die Ebene zeigt **Alle in dieser Ebene sind gerade abwesend**.
- Mit **Alle Richtlinien** überspringen sie auch Eskalationsregeln, die sie direkt oder über ein Team alarmieren. Der Lauf der Richtlinie vermerkt, dass sie abwesend ist und bis wann.
- Ihre Zeile in der Ebene zeigt, bis wann sie abwesend ist, und der endgültige Plan und die **Zeitachse der Bereitschaftspläne** zeigen, wer jede ihrer Schichten übernimmt. Im Kalender des endgültigen Plans ist jede dieser Schichten mit **⇄** markiert und nennt beide Personen: wer Bereitschaft hat und wessen Schicht es ist.

Wählen Sie stattdessen jemanden unter **Wer vertritt?**, übernimmt diese Person ihre Schichten statt der Rotation: in diesem Bereitschaftsplan, oder mit **Alle Richtlinien** alle ihre Alarmierungen, aus jedem Plan und jeder Richtlinie.

So eingetragene Abwesenheit steht auf der Seite **Überschreibungen** des Bereitschaftsplans, mit jeder anderen Überschreibung, die ändert, wer hier Bereitschaft hat, und mit dem, was jede sonst noch ändert, und bei den Benutzerüberschreibungen des Plans auf seiner Seite **Ebenen**. An beiden Stellen holt **Jetzt beenden** die Person früher zurück. Ist die Rolle Ihres Teams auf das beschränkt, was ihm gehört, oder auf einige Beschriftungen, bietet **Gilt für** nur an, wofür Sie Vertretungen anlegen dürfen; sind das mehrere Richtlinien und nicht der Plan, haken Sie sie unter **Bereitschaftsrichtlinien** an, mit einer Vertretung je Richtlinie. **Überspringen bis…** ist nur dort gesperrt und sagt, warum, wo Sie für nichts davon eine anlegen dürfen. Siehe [Benutzerüberschreibungen](/docs/on-call/user-overrides).

Über die API überspringt eine Benutzervertretung (`/api/on-call-duty-policy-user-override`), die ohne `routeAlertsToUserId` angelegt wird, die Person in `overrideUserId` von `startsAt` bis `endsAt`, im Bereitschaftsplan in `onCallDutyPolicyScheduleId`, oder ohne ihn überall.

Die **Übersicht** eines Plans hat eine Karte **Verwendet von**: die Bereitschaftsrichtlinien, deren Eskalationsregeln alarmieren, wer gerade Bereitschaft hat, mit den Regeln, die das tun. Tut das keine, sagt die Karte es und verlinkt zu den Bereitschaftsrichtlinien. Wer den Plan löscht, auf seiner Seite oder aus der Liste, sieht zuerst, welche Richtlinien über ihn alarmieren. Richtlinien, die Sie nicht öffnen dürfen, werden gezählt, aber nicht genannt. Ein Plan, der noch aus der Zeit, bevor Namen verschieden sein mussten, denselben Namen wie ein anderer Plan hat, ist in der Liste **Bereitschaftspläne** mit **Gleicher Name wie ein anderer Bereitschaftsplan** markiert, und die Liste zeigt, wie viele es sind: Vergleichen Sie ihre Ebenen, und benennen Sie dann einen davon über **Umbenennen** in seiner Zeile um.

## Feiertage

Feiertage werden einmal in einem Feiertagskalender hinterlegt, statt für jede Person an jedem Feiertag eine Vertretung anzulegen:

:::steps
1. Öffnen Sie **Bereitschaft** > **Feiertagskalender** und klicken Sie auf **Feiertagskalender erstellen**. Geben Sie unter **Name** einen Namen ein, etwa „Dänemark“.
2. Klicken Sie auf der Seite des Kalenders für jeden Feiertag auf **Feiertag hinzufügen** und füllen Sie **Name** und **Erster Tag** aus, bei einem Feiertag über mehrere Tage auch **Letzter Tag**.
3. Klappen Sie auf der Seite **Ebenen** eines Bereitschaftsplans eine Ebene auf, wählen Sie den Kalender unter **Feiertage** und klicken Sie auf **Änderungen speichern**.
:::

Statt die Feiertage einzutragen, kann ein Kalender einem öffentlichen Feiertagskalender folgen: Klicken Sie auf seiner Seite unter **Kalenderlink** auf **Link hinzufügen** und fügen Sie den iCal-Link (.ics) dieses Kalenders ein. OneUptime liest ihn sofort und danach jeden Tag und übernimmt seine ganztägigen Ereignisse als Feiertage, sodass die des nächsten Jahres schon da sind, ohne dass jemand sie einträgt. Der Link wird verschlüsselt gespeichert und nie wieder angezeigt: Die Karte zeigt die Website, von der er gelesen wird, wann er zuletzt gelesen wurde und was schiefging, wenn ein Lesevorgang fehlschlug.

Ein Kalender gehört dem ganzen Projekt: Die Bereitschaftspläne jedes Teams können ihm folgen. Deshalb braucht es eine Berechtigung für Bereitschaftspläne [mit Geltungsbereich auf alle Ressourcen im Projekt](/docs/permissions/index#geltungsbereich-wie-weit-eine-erlaubt-berechtigung-reicht), um einen Kalender oder einen Feiertag darin anzulegen, zu bearbeiten oder zu löschen. Ist Ihre Rolle auf das beschränkt, was Ihnen gehört, oder auf einige Labels, sind die Schaltflächen gesperrt und nennen den Grund; Sie sehen weiterhin jeden Kalender und können einen für eine Ebene Ihrer eigenen Bereitschaftspläne auswählen.

An jedem Feiertag hat vom Beginn bis zum Ende des Tages, nach der Uhr des Bereitschaftsplans, niemand in der Ebene Bereitschaft:

- Die Ebenen darunter übernehmen, wie außerhalb ihrer aktiven Stunden. Gibt es keine Ebene darunter, wird niemand alarmiert.
- Die Schichten laufen wie gewohnt weiter: Ein Feiertag verschiebt niemandes Schicht.
- Wer der Ebene später beitritt, hat an den Feiertagen sofort frei, ohne dass für die Person etwas hinzugefügt werden muss.
- Die Karte der Ebene nennt den Kalender, und die Ebene, der endgültige Plan, die **Zeitachse der Bereitschaftspläne** und die Kalender-Feeds lassen die Feiertage aus.

Zum Beispiel hat eine Ebene, die montags bis freitags von 08:00 bis 16:00 in Europe/Copenhagen Bereitschaft hat und an den Feiertagen eines Kalenders mit dem 25. Dezember frei hat, am Freitag, dem 25. Dezember 2026, niemanden in Bereitschaft und ist ab Montag, dem 28. Dezember, um 08:00 wieder in Bereitschaft. Eine Bereitschaftsregel, die nur während der Arbeitszeiten alarmiert, kann dieselben Feiertage ausnehmen: siehe [Warnungsregeln & Einstellungen](/docs/alerts/settings) und [Vorfalleinstellungen & Automatisierung](/docs/incidents/settings). Das können auch die [Servicezeiten](/docs/slo/introduction#servicezeiten) eines SLO oder einer Statusseite.

## Bereitschaftszeiten

Ein Bereitschaftsplan deckt rund um die Uhr ab, solange nichts anderes eingestellt ist: Jede Zeit, in der niemand darin Bereitschaft hat, ist eine Abdeckungslücke. Für ein Team, das nur zu Bürozeiten Bereitschaft hat und dessen Ebenen montags bis freitags von 08:00 bis 16:00 aktiv sind, wird so jeder Abend und jedes Wochenende zur Lücke.

Damit nur während der aktiven Stunden der Ebenen jemand Bereitschaft hat, öffnen Sie die **Übersicht** des Bereitschaftsplans und schalten auf der Karte **Bereitschaftszeiten** den Schalter **Nur während der aktiven Stunden der Ebenen** ein. Er wird gespeichert, sobald Sie ihn umlegen, und ist für jeden Plan aus, bis Sie ihn einschalten. Die Bereitschaftszeiten des Plans sind dann die Stunden, in denen mindestens eine seiner Ebenen aktiv ist: die Zeiten unter **Aktive Stunden** jeder Ebene, ab dem Start der Ebene, ohne ihre **Feiertage**. Außerhalb davon ist bereitschaftsfreie Zeit, in der niemand Bereitschaft haben soll:

- Der endgültige Bereitschaftsplan zeigt **Bereitschaftsfrei** und bis wann, statt einer Lücke, und zählt nur die Bereitschaftszeiten, wenn er angibt, wie viel abgedeckt ist.
- Die **Zeitachse der Bereitschaftspläne** zeichnet außerhalb der Bereitschaftszeiten keine Lücke und zeigt unter dem Namen des Plans **Bereitschaftsfrei**.
- Die Liste **Bereitschaftspläne** und die Bereitschaftsrichtlinien, die über den Plan alarmieren, zeigen ebenfalls **Bereitschaftsfrei**, und der Einrichtungsstatus zählt ihn nicht als Plan, in dem niemand Bereitschaft hat.
- Eine Lücke innerhalb der Bereitschaftszeiten bleibt eine Lücke und wird wie bisher gemeldet.

Keine Alarmierung geht wegen bereitschaftsfreier Zeit verloren. Durchläuft eine Alarmierung alle Eskalationsregeln und erreicht niemanden, während ein Bereitschaftsplan, über den ihre Regeln alarmieren, bereitschaftsfrei ist, wartet ihr Lauf als **Wartet**, sagt, wann die Alarmierung beginnt, und alarmiert erneut ab der ersten Eskalationsregel, sobald die Bereitschaftszeiten des Plans beginnen. Wird der Vorfall oder die Warnung vorher bestätigt oder behoben, endet der Lauf ohne Alarmierung. Eine Testalarmierung wartet nicht: Sie zeigt, was eine Alarmierung jetzt tun würde.

Bereitschaftszeiten, die nicht innerhalb von 62 Tagen wieder beginnen, sind keine bereitschaftsfreie Zeit: Hat dann niemand Bereitschaft, ist das eine Lücke. Solange ein Bereitschaftsplan rund um die Uhr abdeckt, zeigen sein endgültiger Plan und seine Seite **Ebenen** an, wenn seine Lücken außerhalb der aktiven Stunden der Ebenen liegen, mit einem Link zum Schalter.

## Bereitschaftspläne mit der API oder Terraform anlegen

Bereitschaftspläne sind die Ressource `/api/on-call-duty-policy-schedule`; ihre Ebenen und die Personen darin sind die Ressourcen `/api/on-call-duty-schedule-layer` und `/api/on-call-duty-schedule-layer-user`.

- Wird ein Bereitschaftsplan mit `firstLayerUsers` (einer Liste von Benutzer-IDs in der Reihenfolge, in der sie sich abwechseln) in seinen `miscDataProps` angelegt, erhält er seine erste Ebene wie im Dashboard: **Layer 1**, ab sofort in Bereitschaft, rund um die Uhr. `firstLayerRotation` gibt an, wie lange jede Schicht dauert, als Rotation wie `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; ohne sie eine Woche. Jeder Benutzer muss Mitglied des Projekts sein und der Aufrufer muss Ebenen anlegen dürfen, sonst wird der Plan nicht angelegt.
- Ein Plan, der ohne sie angelegt wird, hat wie bisher keine Ebenen; die Plan-Ressource von Terraform sendet sie nicht.
- Eine Ebene, die ohne `rotation` angelegt wird, übergibt jede Woche, und eine ohne `restrictionTimes` hat rund um die Uhr Bereitschaft, so wie eine neue Ebene im Dashboard beginnt.
- Feiertagskalender sind die Ressource `/api/holiday-calendar` und ihre Feiertage die Ressource `/api/holiday`: `startsOn` und `endsOn` eines Feiertags sind Daten wie `2026-12-25`, und die `calendarUrl` eines Kalenders, sein iCal-Link, kann geschrieben, aber nie zurückgelesen werden. Die `holidayCalendarId` einer Ebene ist der Kalender, an dessen Feiertagen sie frei hat; `null` setzt sie auch an Feiertagen wieder in Bereitschaft.
- `coversOnlyActiveHours` eines Bereitschaftsplans ist ohne Angabe `false` und `true`, wenn nur während der aktiven Stunden seiner Ebenen jemand Bereitschaft haben soll. `rosterOffHoursUntil` ist schreibgeschützt: Solange der Plan bereitschaftsfrei ist, gibt es an, wann seine Bereitschaftszeiten beginnen.
- Die `restrictionTimes` einer Ebene, ihre aktiven Stunden, nennen ihre Art unter `restrictionType`: `None` (rund um die Uhr Bereitschaft), `Daily` oder `Weekly`. `restictionType`, die ältere Schreibweise ohne das zweite "r", wird ebenfalls gelesen, und jede Antwort enthält die Art unter beiden, sodass ein Client oder eine Terraform-Konfiguration mit einer der beiden weiter funktioniert; gespeichert wird die Ebene mit `restrictionType`. `restictionType` in Antworten ist veraltet: Antworten enthalten es bis zur ersten Hauptversion, die am oder nach dem 1. Juni 2027 erscheint, und Schreibvorgänge lesen es auch künftig immer. Schreiben Sie `restrictionType`.
- Ein `Weekly`-Fenster, `{"startDay", "startTime", "endDay", "endTime"}`, hat an den Tagen Bereitschaft, die es nennt: Seine `startTime` und `endTime` müssen in der Zeitzone des Bereitschaftsplans auf seinen `startDay` und `endDay` fallen. Ein Fenster, dessen Zeit auf einen anderen Tag fällt, wird mit einem `400` abgelehnt, der das Fenster nennt, den Tag, auf den seine Zeit fällt, und eine Zeit am genannten Tag, die stattdessen gesendet werden kann. Ein weggelassener Tag ist der Tag, auf den seine Zeit fällt. Ein Fenster, das genau so zurückgesendet wird, wie die Ebene es enthält, wird nicht erneut geprüft, sodass ein Client, der eine Ebene liest und zurückschreibt, deswegen nicht abgelehnt wird. In einem Plan ohne Zeitzone, dessen Zeiten in UTC gelesen werden, wird eine Zeit nur abgelehnt, wenn sie in keiner Zeitzone auf ihren Tag fällt.
- Ein Upgrade von OneUptime verschiebt jedes gespeicherte Fenster, dessen Zeiten auf andere Tage fallen als die, die es nennt, und in keiner Zeitzone auf diese Tage, zur selben Uhrzeit auf die Tage, die es nennt, und ermittelt erneut, wer Bereitschaft hat. Ein Fenster, dessen Zeiten in einer anderen Zeitzone auf seine Tage fallen, wie es bei einem in einer anderen Zone festgelegten oder vor der Änderung der Zeitzone seines Bereitschaftsplans gespeicherten Fenster sein kann, bleibt unverändert, sodass es weiter wie bisher alarmiert, und wird mit **Aktive Stunden zu prüfen** markiert.
- Wird die `timezone` eines Bereitschaftsplans von einer Zone in eine andere geändert, werden `startsAt`, `handOffTime` und `restrictionTimes` seiner Ebenen auf die Uhr der neuen Zone übertragen: Jeder dieser Werte zeigt dort dasselbe Datum, denselben Tag und dieselbe Uhrzeit wie zuvor. Erhält ein Plan seine erste Zeitzone oder wird sie ihm genommen, bleiben die Zeitpunkte, wie sie sind.
- Ein Schreiben, das eine Ebene zu keiner Zeit in Bereitschaft ließe, wird mit einem `400` abgelehnt, der den Schlüssel nennt: eine Art, die fehlt, unbekannt ist oder unter den beiden Schreibweisen verschieden ist (eine Aktualisierung nimmt die, die von der aktuellen Art der Ebene abweicht); ein `Daily`-Fenster, dessen `startTime` und `endTime` keine Datums- und Uhrzeitangaben sind (`"09:00"` allein wird abgelehnt); eine `Weekly`-Einschränkung ohne `weeklyRestrictionTimes`; oder ein Fenster, das zur selben Zeit beginnt und endet. Eine `rotation`, deren `intervalType` nicht `Hour`, `Day`, `Week`, `Month` oder `Year` ist, wird ebenso abgelehnt.
- Eine Ebene, die gespeichert wurde, bevor solche Schreibvorgänge abgelehnt wurden, und keine gelesene Art hatte, hatte nie Bereitschaft. Ein Upgrade von OneUptime liest jede solche Ebene nach den Stunden, die sie enthält, speichert sie so und ermittelt erneut, wer in ihrem Bereitschaftsplan Bereitschaft hat, sodass ihre Personen von da an alarmiert und darüber benachrichtigt werden.
- Eine Änderung an den Ebenen eines Bereitschaftsplans und an den Personen darin, die über die API oder Terraform vorgenommen wird, wird als eine Änderung mitgeteilt: Wer Bereitschaft hat, wird ermittelt, sobald die Ebenen eine halbe Minute lang nicht geändert wurden, und wer in die Bereitschaft kommt, sie abgibt oder als Nächstes dran ist, erfährt es einmal, nicht einmal pro geschriebener Ebene oder Person. Alarme gehen an die Person, die die Ebenen in Bereitschaft setzen, sobald jede Änderung gespeichert ist.
- Um auf einmal zu ändern, wer in den Ebenen eines Bereitschaftsplans an der Reihe ist, wie es **Änderungen speichern** auf der Seite **Ebenen** tut, lesen Sie die Ebenen mit `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` und senden sie geändert an `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers` zurück. Sie nennen jede Ebene, die der Plan behält, die mit der höchsten Priorität zuerst, jede mit ihren Personen in der Reihenfolge ihrer Schichten: wer schon in einer Ebene ist, über `layerUserId`, wer hinzukommt, nur über `userId`. `deletedLayerIds` nennt die Ebenen, die gelöscht werden.
- Eine Speicherung wird ganz oder gar nicht geschrieben, und wer Bereitschaft hat, wird einmal ermittelt, sofort. Eine, die gesendet wird, nachdem jemand anderes die Ebenen geändert hat, wird mit 409 abgelehnt, weil ihre `basedOnVersion` nicht mehr die der Ebenen ist: Lesen Sie die Ebenen erneut und nehmen Sie die Änderung an dem vor, was jetzt da ist. Die Terraform-Ressource `oneuptime_on_call_schedule_layers` speichert die Ebenen eines Bereitschaftsplans auf diese Weise.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Nächste Schritte

:::cards
- [Eskalationsregeln](/docs/on-call/escalation-rules): Diesen Bereitschaftsplan von einer Stufe einer Bereitschaftsrichtlinie alarmieren lassen.
- [Zeitachse der Bereitschaftspläne](/docs/on-call/schedule-timeline): Alle Pläne nebeneinander sehen, mit Abdeckungslücken.
- [Kalender-Feeds](/docs/on-call/calendar-feeds): Schichten in Google Kalender, Outlook oder Apple Kalender bringen.
- [Wie ich erreichbar bin](/docs/notifications/on-call-rules): Legen Sie fest, wie eine Alarmierung Sie erreicht, während Sie Bereitschaft haben.
:::
