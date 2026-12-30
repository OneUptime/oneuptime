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
    usable -->|"Ja"| delivered{"Letzte Alarmierungen<br/>zugestellt?"}
    delivered -->|"Auf keiner Methode"| unreachable
    delivered -->|"Auf einer Methode nicht"| setup
    delivered -->|"Ja"| rules{"Eine funktionierende Regel<br/>für jeden Schweregrad?"}
    rules -->|"Nein"| setup["Einrichtung erforderlich"]
    rules -->|"Ja"| ready["Bereit"]
```

Ein Bearbeiter ist jede Person, die eine Bereitschaftsrichtlinie alarmieren kann: eine Person, die in einer Eskalationsregel genannt ist, ein Mitglied eines Teams, das eine Regel alarmiert, jemand in einer Ebene eines Bereitschaftsplans, den eine Regel alarmiert, und die Vertretung in einer Benutzerüberschreibung, die noch nicht geendet hat. Ein Plan, den keine Richtlinie alarmiert, fügt niemanden hinzu.

| Status | Was er bedeutet |
| --- | --- |
| **Bereit** | Die Person hat eine verifizierte Methode auf einem Kanal, den das Projekt eingeschaltet hat, und eine funktionierende Regel für jeden Schweregrad, auf jedem Tab ihrer Seite „Wie ich erreichbar bin“. |
| **Einrichtung erforderlich** | Die Person ist erreichbar, aber manche Schweregrade haben keine funktionierende Regel, oder die letzten Alarmierungen an eine ihrer Methoden wurden nicht zugestellt. Die Zeile zählt die Lücken oder sagt **Nicht zugestellt**. |
| **Nicht erreichbar** | Nichts erreicht die Person: keine verifizierte Methode, jede verifizierte Methode liegt auf einem Kanal, den das Projekt ausgeschaltet hat, oder ihre letzten Alarmierungen wurden nicht zugestellt, oder sie ist kein Mitglied des Projekts. |

Eine Lücke ist ein Schweregrad ohne Regel, auf dem Tab für Vorfälle, Vorfallepisoden, Warnungen oder Warnungsepisoden. Ein Schweregrad ist auch dann eine Lücke, wenn keine seiner Regeln die Person alarmieren kann: Jede geht über einen Kanal, der ausgeschaltet ist, oder an ein Gerät, das keine Benachrichtigungen mehr empfängt. **Abdeckung** in ihrer Zeile nennt dann den Kanal und sagt, wer ihn einschalten kann. Eine solche Regel neben einer, die funktioniert, ist keine Lücke. Eine Regel, die einen Schweregrad bewusst abschaltet, ist keine Lücke. Eine Warnung, die auf eine Lücke trifft, erreicht die Person trotzdem über ihre verifizierten Methoden, es sei denn, das Projekt hat diesen Rückfall ausgeschaltet: siehe [Wenn keine Regel passt](/docs/notifications/index#wenn-keine-regel-passt).

Die Einsatzbereitschaft prüft auch, was aus den letzten Alarmierungen an jede SMS- und WhatsApp-Nummer wurde. Sind die letzten 3 in den vergangenen 30 Tagen alle aus einem Grund fehlgeschlagen, der bei der Nummer liegt, etwa Twilio-Fehler 30003 (das Telefon ist aus oder nicht erreichbar), 30005 (die Nummer ist unbekannt) oder 21610 (die Person hat mit STOP geantwortet), zählt diese Nummer nicht mehr als Weg, die Person zu erreichen. **Abdeckung** in ihrer Zeile markiert sie mit **Nicht zugestellt** und sagt warum, mit dem Fehlercode. Alarmierungen werden weiter an sie gesendet, und die nächste, die zugestellt wird, lässt sie wieder zählen. Ein Fehlschlag, der nicht bei der Nummer liegt, etwa einer Ihres Twilio-Kontos, zählt nicht. Anrufe und Push-Benachrichtigungen werden nicht so beurteilt.

E-Mail-Adressen werden genauso beurteilt, nach den E-Mails, die unzustellbar zurückkamen. Sind die letzten 3, die in den vergangenen 30 Tagen an eine Adresse gingen, alle aus einem Grund unzustellbar zurückgekommen, der bei der Adresse liegt, etwa SMTP-Fehler 550 5.1.1 (das Postfach gibt es nicht) oder 550 5.2.1 (das Postfach ist deaktiviert), zählt diese Adresse nicht mehr als Weg, die Person zu erreichen, und **Abdeckung** markiert sie mit **Nicht zugestellt**, mit dem Fehlercode. Alarmierungen werden weiter an sie gesendet, und die nächste, die nicht unzustellbar zurückkommt, lässt sie wieder zählen. Eine Unzustellbarkeit aus einem anderen Grund, etwa eine als Spam abgelehnte E-Mail, zählt nicht. Unzustellbarkeit meldet nur der eigene Maildienst des Servers, sobald er dafür eingerichtet ist: siehe [Unzustellbarkeitsmeldungen und Spam-Beschwerden lesen](/docs/emails/email-providers#unzustellbarkeitsmeldungen-und-spam-beschwerden-lesen). Über eine E-Mail, die über den eigenen SMTP-Server eines Projekts gesendet wurde, kommt nie eine Meldung, daher zählt sie als zugestellt.

Verlangt das Projekt unter **Telefon für Personen im Bereitschaftsdienst** von allen im Bereitschaftsdienst eine Telefonmethode, wird ein Bearbeiter ohne verifizierte Nummer für SMS, Telefonanrufe oder WhatsApp außerdem mit **Keine Telefonmethode** markiert, unabhängig von seinem Status, und der Einrichtungsstatus nennt ihn. Niemand wird ausgesperrt: Ein Alarm erreicht ihn weiterhin über die Methoden, die er hat.

Wo ein selbst gehosteter Server Alarme schon vor der Verifizierung an eine Nummer für SMS oder Anrufe sendet, die ein Administrator hinzugefügt hat, zählt die Einsatzbereitschaft diese Nummer als verifizierte Methode, und **Standardablauf anwenden** ebenso: siehe [Telefonnummern der Teammitglieder verifizieren](/docs/self-hosted/twilio-integration#5-telefonnummern-der-teammitglieder-verifizieren).

## Die Seite Einsatzbereitschaft

Öffnen Sie **Bereitschaft → Einsatzbereitschaft**. Die Karte **Bereitschaftsfähigkeit** listet jede Person, die eine Bereitschaftsrichtlinie im Projekt erreichen kann, die Personen mit Handlungsbedarf zuerst. Jede Person im Projekt kann sie öffnen.

Über der Liste zählen die Kacheln **Bearbeiter**, **Bereit**, **Einrichtung erforderlich** und **Nicht erreichbar**. Klicken Sie auf **Bereit**, **Einrichtung erforderlich** oder **Nicht erreichbar**, um nur diese Bearbeiter zu listen, und klicken Sie erneut darauf, um alle zu listen.

| Spalte | Was sie zeigt |
| --- | --- |
| **Bearbeiter** | Die Person, mit ihrer E-Mail-Adresse. |
| **Status** | **Bereit**, **Nicht erreichbar**, wie viele Lücken die Person hat, oder **Nicht zugestellt**. |
| **Kanäle** | Ein Segment pro Kanal: gefüllt für eine verifizierte Methode, hohl für eine, die noch nicht verifiziert ist. |
| **Abdeckung** | Wie viele Schweregrade eine Regel haben, auf jedem Tab, von allen. |
| **Erreicht über** | Wie die Richtlinien die Person erreichen: jedes Team, das sie über eine Eskalationsregel alarmiert, mit seinem Namen, oder **Direkt**, **Bereitschaftsplan** oder **Vertretung**. |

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

Einmal pro Woche prüft OneUptime jedes Projekt, das eine Bereitschaftsrichtlinie hat. Ist darin jemand **Nicht erreichbar** oder **Einrichtung erforderlich**, erhalten die Projektinhaber eine E-Mail, die diese Personen in Gruppen auflistet: wer gar nicht alarmiert werden kann, wer mit Lücken erreichbar ist und wer erreichbar ist, dessen letzte Alarmierungen an eine Methode aber nicht zugestellt wurden, bis zu 20 Namen je Gruppe, mit einem Link zur Seite Einsatzbereitschaft.

Eine Woche, in der alle bereit sind, verschickt nichts, also bedeutet die E-Mail immer, dass etwas zu beheben ist. Kann jemand gar nicht alarmiert werden, beginnt ihr Betreff mit `[Action Required]`.

## Bereitschaftszeit des Benutzers

**Bereitschaft → Berichte → Bereitschaftszeit des Benutzers** zeigt, wie lange jede Person Bereitschaft hatte, über einen Zeitraum, den Sie wählen: zu Beginn **Letzter Monat**.

| Spalte | Was sie zeigt |
| --- | --- |
| **Benutzer** | Die Person. |
| **Zeit, in der der Benutzer im Bereitschaftsdienst war** | Ihre Bereitschaftszeit im Zeitraum, in Stunden und Minuten. |

Die Zeit wird erfasst, während Personen in die Bereitschaft gehen und sie verlassen: ab dem Moment, in dem ein Bereitschaftsplan, den eine Regel alarmiert, ihnen eine Schicht übergibt oder sie direkt oder über ein Team zu einer Regel hinzugefügt werden, bis zur Übergabe oder bis sie entfernt werden. Bereitschaft über zwei Richtlinien gleichzeitig zählt einmal, und Zeit, die noch läuft, zählt bis jetzt.

Die **Zeitachse der Bereitschaftspläne** und die Kalender-Feeds zeigen vergangene Schichten so, wie die Rotation heute eingerichtet ist. Dieser Bericht wird geschrieben, während es geschieht, nutzen Sie ihn also für faire Verteilung und die Vergütung der Bereitschaft.

> [!NOTE]
> In OneUptime Cloud braucht der Bericht den Plan **Growth**, und Zeit, die vor mehr als 200 Tagen endete, wird gelöscht. Eine selbst gehostete Installation behält sie vollständig.

## Fehlerbehebung

:::details Jemand ist nicht erreichbar, hat aber eine verifizierte Telefonnummer
Die Methoden der Person liegen vielleicht alle auf Kanälen, die das Projekt ausgeschaltet hat: SMS, Anrufe, WhatsApp und Telegram sind in einem neuen Projekt aus. Siehe [Einen Kanal für Ihr Projekt einschalten](/docs/notifications/notification-methods#einen-kanal-für-ihr-projekt-einschalten).

Oder die letzten Alarmierungen an die Nummer wurden nicht zugestellt: **Abdeckung** in ihrer Zeile sagt das dann, mit dem Fehlercode. Die Nummer hat vielleicht den Besitzer gewechselt, das Telefon ist vielleicht aus, oder die Person hat mit STOP geantwortet. Bitten Sie sie, die Nummer unter **Benutzereinstellungen → Benachrichtigungsmethoden** zu prüfen oder eine weitere Methode hinzuzufügen. Die nächste Alarmierung, die an die Nummer zugestellt wird, lässt sie wieder zählen.
:::

:::details Jemand fehlt in der Liste
Die Liste enthält nur Personen, die eine Bereitschaftsrichtlinie alarmieren kann. Ein Teammitglied, das seine Einladung nicht angenommen hat, jemand in einem Bereitschaftsplan, den keine Richtlinie alarmiert, und eine Vertretung, deren Überschreibung geendet hat, fehlen darin.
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
