# Einsatzbereitschaft & Berichte

Die Einsatzbereitschaft beantwortet eine Frage, bevor ein Vorfall es tut: Würde jetzt etwas ausgelöst, würde dann jede Person, die Ihre Bereitschaftsrichtlinien alarmieren, wirklich erreicht? Sie listet jeden Bearbeiter im Projekt, sagt, wer bereit ist und wer nicht, und lässt Sie Personen daran erinnern, ihre Einrichtung abzuschließen. Der Bericht **Bereitschaftszeit des Benutzers** zeigt dann, wie lange jede Person Bereitschaft hatte.

:::cards
- [Wie ein Status ermittelt wird](#wie-ein-status-ermittelt-wird): Bereit, Einrichtung erforderlich oder Nicht erreichbar, und warum.
- [Die Seite Einsatzbereitschaft](#die-seite-einsatzbereitschaft): Jeder Bearbeiter im Projekt, in einer Liste.
- [Personen ans Einrichten erinnern](#personen-ans-einrichten-erinnern): Eine E-Mail, die nennt, was fehlt.
- [Den Standardablauf anwenden](#den-standardablauf-anwenden): Der Standardablauf des Projekts, für die Personen, die Sie auswählen.
- [Bereitschaftszeit des Benutzers](#bereitschaftszeit-des-benutzers): Wie lange jede Person Bereitschaft hatte.
:::

## Wie ein Status ermittelt wird

```mermaid title="Wie der Status eines Bearbeiters ermittelt wird"
flowchart TB
    who["Jemand, den eine<br/>Richtlinie alarmieren kann"] --> member{"Mitglied des<br/>Projekts?"}
    member -->|"Nein"| unreachable["Nicht erreichbar"]
    member -->|"Ja"| usable{"Eine verifizierte Methode<br/>auf einem aktiven Kanal?"}
    usable -->|"Nein"| unreachable
    usable -->|Yes| delivered{"Were their last pages<br/>delivered?"}
    delivered -->|"Not on any method"| unreachable
    delivered -->|"Not on one method"| setup
    delivered -->|Yes| rules{"A rule for every<br/>severity?"}
    rules -->|"Nein"| setup["Einrichtung erforderlich"]
    rules -->|"Ja"| ready["Bereit"]
```

Ein Bearbeiter ist jede Person, die eine Bereitschaftsrichtlinie alarmieren kann: eine Person, die in einer Eskalationsregel genannt ist, ein Mitglied eines Teams, das eine Regel alarmiert, jemand in einer Ebene eines Plans, den eine Regel alarmiert, und die Vertretung in einer Benutzerüberschreibung, die noch nicht geendet hat. Ein Plan, den keine Richtlinie alarmiert, fügt niemanden hinzu.

| Status | Was er bedeutet |
| --- | --- |
| **Bereit** | Die Person hat eine verifizierte Methode auf einem Kanal, den das Projekt eingeschaltet hat, und eine Regel für jeden Schweregrad, auf jedem Tab ihrer Bereitschaftsregeln. |
| **Needs setup** | They can be reached, but some severities have no rule, or the last pages sent to one of their methods were not delivered. The row counts the gaps, or says **Not delivered**. |
| **Unreachable** | Nothing reaches them: no verified method, each verified method is on a channel the project has turned off or its last pages were not delivered, or they are not a member of the project. |

Eine Lücke ist ein Schweregrad ohne Regel, auf dem Tab für Vorfälle, Vorfallepisoden, Warnungen oder Warnungsepisoden. Eine Regel, die einen Schweregrad bewusst abschaltet, ist keine Lücke. Eine Warnung, der auf eine Lücke trifft, erreicht die Person trotzdem über ihre verifizierten Methoden, es sei denn, das Projekt hat diesen Rückfall ausgeschaltet: siehe [Wenn keine Regel passt](/docs/notifications/index#wenn-keine-regel-passt).

Readiness also looks at what became of the last pages sent to each SMS and WhatsApp number. When the last 3 in the past 30 days all failed for a reason that is the number's, such as Twilio error 30003 (the phone is off or out of reach), 30005 (the number is unknown) or 21610 (they replied STOP), that number no longer counts as reaching them. **Coverage** on their row marks it **Not delivered**, and says why, with the error code. Pages are still sent to it, and the next one that is delivered makes it count again. A failure that is not the number's, such as one of your Twilio account's, does not count. Calls, emails and push notifications are not judged this way.

Verlangt das Projekt unter **Telefon für Personen im Bereitschaftsdienst** von allen im Bereitschaftsdienst eine Telefonmethode, wird ein Bearbeiter ohne verifizierte Nummer für SMS, Telefonanrufe oder WhatsApp außerdem mit **Keine Telefonmethode** markiert, unabhängig von seinem Status, und der Einrichtungsstatus nennt ihn. Niemand wird ausgesperrt: Ein Alarm erreicht ihn weiterhin über die Methoden, die er hat.

Wo ein selbst gehosteter Server Alarme schon vor der Verifizierung an eine Nummer für SMS oder Anrufe sendet, die ein Administrator hinzugefügt hat, zählt die Einsatzbereitschaft diese Nummer als verifizierte Methode, und **Standardablauf anwenden** ebenso: siehe [Telefonnummern der Teammitglieder verifizieren](/docs/self-hosted/twilio-integration#5-telefonnummern-der-teammitglieder-verifizieren).

## Die Seite Einsatzbereitschaft

Öffnen Sie **Bereitschaft → Einsatzbereitschaft**. Die Karte **Bereitschaftsfähigkeit** listet jede Person, die eine Bereitschaftsrichtlinie im Projekt erreichen kann, die Personen mit Handlungsbedarf zuerst. Jede Person im Projekt kann sie öffnen.

Über der Liste zählen die Kacheln **Bearbeiter**, **Bereit**, **Einrichtung erforderlich** und **Nicht erreichbar**. Klicken Sie auf **Bereit**, **Einrichtung erforderlich** oder **Nicht erreichbar**, um nur diese Bearbeiter zu listen, und klicken Sie erneut darauf, um alle zu listen.

| Spalte | Was sie zeigt |
| --- | --- |
| **Bearbeiter** | Die Person, mit ihrer E-Mail-Adresse. |
| **Status** | **Ready**, **Unreachable**, how many gaps they have, or **Not delivered**. |
| **Kanäle** | Ein Segment pro Kanal: gefüllt für eine verifizierte Methode, hohl für eine, die noch nicht verifiziert ist. |
| **Abdeckung** | Wie viele Schweregrade eine Regel haben, auf jedem Tab, von allen. |
| **Erreicht über** | Wie die Richtlinien die Person erreichen: jedes Team, das sie über eine Eskalationsregel alarmiert, mit seinem Namen, oder **Direkt**, **Zeitplan** oder **Vertretung**. |

**Abdeckung** in einer Zeile zeigt die Benachrichtigungsmethoden der Person, warum sie ihren Status hat, und ein Raster aller Schweregrade mit oder ohne Regel. Der Trichter filtert die Liste nach **Bearbeiter**, **Status**, **Team** oder **Erreicht über**. Die Antwort kann eine Minute alt sein: **Aktualisieren** ermittelt sie neu.

## Personen ans Einrichten erinnern

Nur die Person selbst kann ihre Benachrichtigungsmethoden und Regeln hinzufügen und verifizieren, also besteht die Lösung darin, sie zu bitten.

:::steps
1. Markieren Sie auf der Seite Einsatzbereitschaft die Bearbeiter, die Sie erinnern möchten. Ein bereiter Bearbeiter wird nur erinnert, wenn er mit **Keine Telefonmethode** markiert ist: Es gibt sonst nichts, woran man ihn erinnern müsste.
2. Klicken Sie auf **Einrichtungserinnerung senden**. Die Bestätigung nennt jede Person, der gleich eine E-Mail geschickt wird.
3. Bestätigen Sie. Jede Person bekommt eine E-Mail, die nennt, was in ihrer eigenen Einrichtung fehlt, mit einem Link zu der Seite, auf der sie es behebt.
:::

Ein Banner sagt dann, wie viele Erinnerungen gesendet, übersprungen oder fehlgeschlagen sind, und warum, für jede, die nicht gesendet wurde. Niemand wird öfter als einmal in 24 Stunden erinnert, und ein Durchgang erinnert höchstens 250 Personen. Erinnerungen senden dürfen **Projektinhaber**, **Projektadministrator** oder **Bereitschafts-Administrator**, oder wer in einer eigenen Rolle **Edit On-Call Policy** hat.

## Den Standardablauf anwenden

Hat das Projekt einen Standardablauf (siehe [Der Standardablauf](/docs/notifications/on-call-rules#der-standardablauf)), können Sie ihn Personen geben, die bereits eigene Regeln haben.

:::steps
1. Markieren Sie auf der Seite Einsatzbereitschaft die Bearbeiter.
2. Klicken Sie auf **Standardablauf anwenden**. Die Bestätigung zeigt den Ablauf und nennt alle, die er ändert.
3. Bestätigen Sie. Die Regeln jeder Person für jeden Schweregrad werden durch den Ablauf ersetzt, über die Methoden, die sie verifiziert hat.
:::

Ein Weg, den jemand nicht verifiziert hat, wird ausgelassen, und an seiner Stelle behält die Person ihre eigenen Schritte; wer keinen der Wege des Ablaufs verifiziert hat, bleibt, wie er war. Ein Banner sagt dann für jede Person, was angewendet wurde oder warum nicht, nach Kanal: Niemandes Nummern oder Adressen werden gezeigt. Jede Person, deren Regeln sich geändert haben, erhält eine E-Mail, und jede Änderung steht im Audit-Log des Projekts. Anwenden dürfen **Projektinhaber** oder **Projektadministrator**, oder wer in einer eigenen Rolle **Edit User Notification Rules** hat.

## Einsatzbereitschaft auf anderen Seiten

- In der **Übersicht** einer Richtlinie listet **Einsatzbereitschaft der Bearbeiter** jede Person, die diese Richtlinie alarmieren kann und Handlungsbedarf hat, und **Erneut prüfen** liest sie neu. Ihre eigene Zeile hat eine Schaltfläche zu der Seite, die es behebt; die Zeile einer anderen Person öffnet in Ihrem eigenen Mailprogramm eine E-Mail an sie, mit der Lösung darin.
- Auf den **Eskalationsregeln** einer Richtlinie sagt eine Stufe auf ihrer Karte, wenn nicht alle ihre Bearbeiter alarmiert werden können. Siehe [Die Eskalationsübersicht](/docs/on-call/escalation-rules#die-eskalationsübersicht).
- Öffnen Sie unter **Benutzer** ein Mitglied, dann **Einsatzbereitschaft** im Abschnitt **Bereitschaft**: sein Status, seine Methoden und sein Abdeckungsraster.
- Für Ihre eigene Einrichtung führt Sie **Benutzereinstellungen → Einrichtungs-Checkliste** hindurch. Siehe [Die Einrichtungs-Checkliste](/docs/notifications/index#die-einrichtungs-checkliste).
- Wer in einer Richtlinie steht und die eigene Einrichtung nicht fertig hat, sieht in der Glocke oben auf jeder Seite **Richten Sie Ihre Benachrichtigungen fertig ein**, das die eigene Einrichtungs-Checkliste öffnet.

## Die wöchentliche E-Mail zur Einsatzbereitschaft

Once a week, OneUptime checks every project that has an on-call policy. When anyone in it is **Unreachable** or **Needs setup**, the Project Owners get one email that lists them in groups, who cannot be paged at all, who can be reached with gaps, and who can be reached but whose last pages to one method were not delivered, up to 20 names each, with a link to the Readiness page.

Eine Woche, in der alle bereit sind, verschickt nichts, also bedeutet die E-Mail immer, dass etwas zu beheben ist. Kann jemand gar nicht alarmiert werden, beginnt ihr Betreff mit `[Action Required]`.

## Bereitschaftszeit des Benutzers

**Bereitschaft → Berichte → Bereitschaftszeit des Benutzers** zeigt, wie lange jede Person Bereitschaft hatte, über einen Zeitraum, den Sie wählen: zu Beginn **Letzter Monat**.

| Spalte | Was sie zeigt |
| --- | --- |
| **Benutzer** | Die Person. |
| **Zeit, in der der Benutzer im Bereitschaftsdienst war** | Ihre Bereitschaftszeit im Zeitraum, in Stunden und Minuten. |

Die Zeit wird erfasst, während Personen in die Bereitschaft gehen und sie verlassen: ab dem Moment, in dem ein Plan, den eine Regel alarmiert, ihnen eine Schicht übergibt oder sie direkt oder über ein Team zu einer Regel hinzugefügt werden, bis zur Übergabe oder bis sie entfernt werden. Bereitschaft über zwei Richtlinien gleichzeitig zählt einmal, und Zeit, die noch läuft, zählt bis jetzt.

Die **Zeitachse der Bereitschaftspläne** und die Kalender-Feeds zeigen vergangene Schichten so, wie die Rotation heute eingerichtet ist. Dieser Bericht wird geschrieben, während es geschieht, nutzen Sie ihn also für faire Verteilung und die Vergütung der Bereitschaft.

> [!NOTE]
> In OneUptime Cloud braucht der Bericht den Plan **Growth**, und Zeit, die vor mehr als 200 Tagen endete, wird gelöscht. Eine selbst gehostete Installation behält sie vollständig.

## Fehlerbehebung

:::details Jemand ist nicht erreichbar, hat aber eine verifizierte Telefonnummer
Die Methoden der Person liegen vielleicht alle auf Kanälen, die das Projekt ausgeschaltet hat: SMS, Anrufe, WhatsApp und Telegram sind in einem neuen Projekt aus. Siehe [Einen Kanal für Ihr Projekt einschalten](/docs/notifications/notification-methods#einen-kanal-für-ihr-projekt-einschalten).

Or the last pages sent to the number were not delivered: **Coverage** on their row then says so, with the error code. The number may have changed hands, the phone may be off, or they may have replied STOP. Ask them to check it under **User Settings → Notification Methods**, or to add another method. The next page delivered to it makes it count again.
:::

:::details Jemand fehlt in der Liste
Die Liste enthält nur Personen, die eine Bereitschaftsrichtlinie alarmieren kann. Ein Teammitglied, das seine Einladung nicht angenommen hat, jemand in einem Plan, den keine Richtlinie alarmiert, und eine Vertretung, deren Überschreibung geendet hat, fehlen darin.
:::

:::details Die Eigentümer bekommen die wöchentliche E-Mail nie
Sie wird nur in einer Woche gesendet, in der jemand **Nicht erreichbar** oder **Einrichtung erforderlich** ist, und nur an die Projektinhaber.
:::

## Nächste Schritte

:::cards
- [Wie OneUptime Sie erreicht](/docs/notifications/index): Die Methoden, Regeln und der Rückfall hinter jedem Status.
- [Benachrichtigungsmethoden](/docs/notifications/notification-methods): Die Wege hinzufügen und verifizieren, auf denen OneUptime jemanden erreicht.
- [Wie ich erreichbar bin](/docs/notifications/on-call-rules): Die Lücken schließen, Schweregrad für Schweregrad.
:::
