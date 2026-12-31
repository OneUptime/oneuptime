# Wie ich erreichbar bin

Ihre Bereitschaftsregeln entscheiden, wie eine Warnung Sie erreicht: welche Ihrer Benachrichtigungsmethoden OneUptime versucht, und wie lange nach dem Beginn der Warnung. Jede Art von Warnung hat eigene Regeln, ein Satz pro Schweregrad, sodass ein kritischer Vorfall Sie sofort anrufen kann, während eine Warnung mit niedrigem Schweregrad auf eine E-Mail wartet. Sie legen sie unter **Benutzereinstellungen → Wie ich erreichbar bin** fest.

> [!NOTE]
> Diese Regeln gehören nur Ihnen. Die **Bereitschaftsregeln** unter **Vorfälle → Regeln** und **Warnungen → Regeln** sind etwas anderes: Sie entscheiden, welche Bereitschaftsrichtlinien ein neuer Vorfall oder eine neue Warnung ausführt.

:::cards
- [Wie ein Alarm Sie erreicht](#wie-ein-alarm-sie-erreicht): Ihre Regeln für einen Alarm, Schritt für Schritt.
- [Ein Ablauf für alles](#ein-ablauf-für-alles): Die Schritte, die jeder Alarm versucht, einmal festgelegt.
- [Die Regeln, mit denen Sie starten](#die-regeln-mit-denen-sie-starten): Was jede verifizierte Methode hinzufügt, und wie Sie es kürzen.
- [Eine Regel hinzufügen](#eine-regel-hinzufügen): Eine Methode und eine Wartezeit für einen Schweregrad.
- [Push-Regeln](#push-regeln): Den Lautlosmodus durchbrechen und wiederholen, bis jemand bestätigt.
:::

## Wie ein Alarm Sie erreicht

Eine Bereitschaftsrichtlinie alarmiert Sie, wenn eine ihrer Eskalationsregeln Sie nennt, ein Team, in dem Sie sind, oder einen Bereitschaftsplan, in dem Sie gerade Bereitschaft haben. OneUptime arbeitet dann Ihre Regeln für diese Art von Warnung und seinen Schweregrad ab: Jede Regel löst über ihre eigene Methode aus, sobald ihre Wartezeit seit dem Beginn der Warnung vergangen ist. Den Vorfall oder die Warnung zu bestätigen, aus einer beliebigen Nachricht oder in OneUptime, stoppt jede Regel, die noch nicht ausgelöst hat.

```mermaid title="Ein kritischer Alarm, drei Regeln, bis Sie bestätigen"
flowchart TB
    page["Ein kritischer Vorfall<br/>alarmiert Sie"] --> first["Sofort:<br/>Push-Benachrichtigung"]
    first --> second["Nach 5 Minuten:<br/>SMS"]
    second --> third["Nach 10 Minuten:<br/>Telefonanruf"]
    ack["Sie bestätigen"] -.->|"stoppt den Rest"| third
```

Die meisten Nachrichten können den Alarm bestätigen: E-Mails, SMS und Nachrichten über WhatsApp, Telegram, Slack, Microsoft Teams und Mattermost enthalten einen Bestätigungslink, und ein Anruf bittet Sie, die 1 zu drücken. Können Sie einen Alarm nicht übernehmen, können Sie ihn über dieselben Nachrichten eskalieren, und ein Anruf bittet Sie, die 2 zu drücken: Die Richtlinie alarmiert sofort ihre nächste Stufe, und Sie werden dazu nicht mehr alarmiert. Siehe [Eine Alarmierung eskalieren](/docs/on-call/escalation-rules#eine-alarmierung-eskalieren). Jeder Alarm an Sie steht unter **Benutzereinstellungen → Alarmierung und Anrufe → Bereitschaftsprotokolle**, wo **Zeitachse anzeigen** jede gesendete Nachricht zeigt und was aus ihr wurde, so wie ihr Benachrichtigungsprotokoll es angibt: **Zugestellt** für eine SMS, die ihr Netzbetreiber zugestellt hat, **Gelesen** für eine WhatsApp-Nachricht, die Sie geöffnet haben, und **Wird angerufen**, solange ein Anruf noch klingelt.

Bei einer Flut von Warnungen kann Ihr Projekt SMS und Anrufe zurückhalten, sobald Sie so viele bekommen haben, wie es zulässt, und Ihnen stattdessen eine Zusammenfassung senden: siehe [SMS und Anrufe bei einer Flut von Warnungen begrenzen](/docs/on-call/policies#sms-und-anrufe-bei-einer-flut-von-warnungen-begrenzen).

### Was ein Anruf sagt

Ein Anruf sagt, von wem er kommt, was passiert ist, wie schwer es ist und welche Nummer es hat, dann welche Taste was bewirkt und zuletzt den Titel. Sie können jederzeit eine Taste drücken, auch während der Anruf noch spricht. Drücken Sie keine, sagt der Anruf die Einzelheiten und die Tasten noch einmal, wartet 10 Sekunden und legt auf, und der Alarm bleibt unbestätigt:

```text
This is a call from Acme Production.
A new Critical Incident has been created: I N C 42.
Press 1 to acknowledge, or 2 to escalate.
Checkout API is down for customers in Europe.
(5 seconds)
A new Critical Incident has been created: I N C 42.
Checkout API is down for customers in Europe.
Press 1 to acknowledge, or 2 to escalate.
(10 seconds)
You did not press a key, so this incident is not acknowledged. Good bye.
```

Drücken Sie eine Taste, die der Anruf nicht angeboten hat, etwa 3, # oder *, sagt der Anruf „That key does nothing.“ und fragt erneut nach einer Taste. Das geschieht höchstens zweimal, so oft, wie er die Tasten nennt, wenn Sie keine drücken; danach beendet eine falsche Taste den Anruf, und der Alarm bleibt unbestätigt. Die Tasten 1 und 2 funktionieren wie bisher. Ein Anruf über Ihr eigenes [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) bietet auch die 3 an, die das behebt, worum es in der Alarmierung geht.

Der Anruf nennt Ihr Projekt. Ein Anruf, der zu keinem Projekt gehört, etwa ein Verifizierungscode, nennt OneUptime oder den Namen, unter dem Ihre selbst gehostete Installation läuft. Ein Titel mit mehr als etwa 100 Zeichen wird nach einem ganzen Wort gekürzt, und OneUptime bewahrt den vollständigen Titel. Die Buchstaben einer Nummer wie `INC-42` werden einzeln gesprochen, damit die Stimme sie nie als Wort liest.

Ein Projektinhaber oder Projektadministrator kann festlegen, was Anrufe anstelle des Titels sagen, in **Nachricht für Anrufe**, eingeklappt unter **Weitere Einstellungen** auf **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle**. Eine Nachricht kann `{{title}}`, `{{severity}}`, `{{resourcesAffected}}`, `{{state}}`, `{{number}}` und `{{description}}` des Vorfalls oder der Warnung sagen: Mit `{{severity}} on {{resourcesAffected}}. {{title}}.` sagt der Anruf oben nach den Tasten und noch einmal mit ihnen „Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe.“ Alles andere, was der Anruf sagt, von wem er kommt bis zu den Tasten und der Verabschiedung, bleibt das von OneUptime, in der Sprache des Anrufs; die Nachricht wird gesprochen, wie Sie sie schreiben. Ein Satz, der etwas nennt, das der Vorfall oder die Warnung nicht hat, etwa eine Beschreibung, wird übersprungen, und bleibt nichts zu sagen, sagt der Anruf den Titel. Ein Anruf sagt bis zu 150 Zeichen der Nachricht und bis zu 100 eines einzelnen Werts, gekürzt nach einem ganzen Wort, und lässt Webadressen weg. Die Karte zeigt beim Schreiben den Anruf für einen Beispielvorfall. Über die API ist die Nachricht das Feld `callMessageTemplate` des Projekts.

Ein Anruf ist in der Sprache, in der Sie OneUptime nutzen, wenn das Twilio-Konto, über das er läuft, mit einer der Stimmen von OneUptime spricht: alles, was er sagt, die Antworten auf Ihre Tasten eingeschlossen, mit einer Stimme Ihrer Sprache, einer Frauenstimme, wenn die Stimme des Kontos eine Frauenstimme ist, und einer Männerstimme, wenn sie eine Männerstimme ist. Die Tasten bleiben dieselben: 1 zum Bestätigen, 2 zum Eskalieren. Ein Anruf über ein Konto, das seine Standardstimme behält, ist auf Englisch, ebenso ein Anruf an jemanden, der OneUptime auf Persisch nutzt, das keine Stimme spricht: siehe [Die Stimme, mit der Anrufe sprechen](/docs/self-hosted/twilio-integration#die-stimme-mit-der-anrufe-sprechen).

Auch der Anruf, der Ihre Telefonnummer verifiziert, ist in Ihrer Sprache: Er sagt seinen Code dreimal, Ziffer für Ziffer, mit einer Pause zwischen den Ziffern. Das gilt auch für die SMS mit Ihrem Verifizierungscode: Der Code steht an ihrem Ende in einfachen Ziffern, und sie passt in jeder Sprache in eine einzige SMS. Ein Anruf über das eigene [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway) Ihrer Installation erhält seine Worte in Ihrer Sprache, und das Gateway wählt die Stimme.

## Ein Ablauf für alles

**Benutzereinstellungen → Wie ich erreichbar bin** öffnet sich mit Ihrem Ablauf: nummerierten Schritten, die jede Warnung der Reihe nach versucht, für Vorfälle, Warnungen und Episoden jedes Schweregrads. Jeder Schritt ist ein Zeitpunkt, etwa sofort oder nach 5 Minuten, mit den Methoden, die dann zusammen hinausgehen. Ein späterer Schritt geht nur hinaus, wenn bis dahin noch niemand die Warnung bestätigt hat.

:::steps
### Eine Möglichkeit hinzufügen, Sie zu erreichen

Klicken Sie bei einem Schritt auf **Hinzufügen**, um eine Ihrer verifizierten Methoden zum Zeitpunkt dieses Schritts zu senden, oder auf **Schritt hinzufügen**, um nach dem letzten Schritt einen neuen zu beginnen. Eine Nummer oder Adresse, die noch auf ihren Code wartet, steht unter **Noch nicht verifiziert**, mit **Verifizieren**. Eine Nummer für SMS oder Anrufe, die ein Administrator für Sie hinzugefügt hat, kann schon vor Ihrer Verifizierung auf einem Schritt stehen, markiert als **Nicht verifiziert**, wenn Ihr Server das erlaubt: siehe [Regeln eines Teammitglieds](#regeln-eines-teammitglieds). Ohne die Seite zu verlassen, schickt **Telefon hinzufügen** unter den Schritten Ihrer Nummer einen Code, und sobald sie verifiziert ist, alarmiert die Nummer Sie per SMS und per Telefonanruf; **Diesen Browser verwenden** und **App herunterladen** fügen Push auf dieselbe Weise hinzu.

### Festlegen, wann sie verwendet wird

Klicken Sie auf den Zeitpunkt eines Schritts, etwa **Sofort**, und wählen Sie einen anderen, bis zu einer Stunde: Der ganze Schritt zieht mit. Ein Push-Schritt sagt außerdem, wie er klingt und ob er sich wiederholt: siehe [Push-Regeln](#push-regeln).

### Speichern

Klicken Sie auf **Änderungen speichern**, das erscheint, sobald sich etwas geändert hat. Das schreibt dieselben Regeln in jede Karte jedes Tabs: die Regeln, die Sie jeder Karte von Hand hinzufügen würden.
:::

**Ihre Alarmierungen testen**, am Fuß der Seite, sendet Ihnen einen Testalarm durch sie. Unter **Schweregrad** wählen Sie, welche davon Sie testen: die für Vorfälle, Vorfallsepisoden, Warnungen oder Warnungsepisoden eines Schweregrads.

Kann Ihr Server gerade keine E-Mails, SMS oder Telefonanrufe senden, ist ein Schritt dieser Art mit **Wird gerade nicht gesendet** markiert, und die Seite sagt einmal, wer es einrichten kann.

Verdient ein Schweregrad etwas anderes, öffnet **Für einige Schweregrade anders**, die Schaltfläche neben dem Titel, die unten beschriebenen Tabs und Karten. Eine Karte, die von Ihrem Ablauf abweicht, ist mit **Weicht vom Ablauf ab** markiert. Die Seite öffnet sich weiterhin mit Ihren Schritten und nennt darunter jede abweichende Karte und was sie stattdessen tut. **Änderungen speichern** lässt diese Karten, wie sie sind; **Diesen Ablauf für jeden Schweregrad verwenden** am Ende dieser Liste gibt auch ihnen Ihren Ablauf, nachdem es die Karten genannt hat, die ihre Abweichung verlieren. Ein Schweregrad, den Ihr Projekt archiviert hat, behält seine eigenen Regeln.

Eine Bereitschaftsrichtlinie entscheidet, wer alarmiert wird und wann ihre nächste Stufe kommt. Wie Sie erreicht werden, ist dieser Ablauf, für jede Richtlinie, die Sie alarmiert.

## Die vier Tabs

**Benutzereinstellungen → Wie ich erreichbar bin** hat einen Tab für jede Art von Alarm. Jeder Tab hat eine Karte pro Schweregrad, benannt und eingefärbt, wie Ihr Projekt es festgelegt hat:

| Tab | Alarme für | Karten für |
| --- | --- | --- |
| **Vorfälle** | Vorfälle | Schweregrade von Vorfällen |
| **Vorfallsepisoden** | Episoden, die Vorfälle bündeln | Schweregrade von Vorfällen |
| **Warnungen** | Warnungen | Schweregrade von Warnungen |
| **Warnungsepisoden** | Episoden, die Warnungen bündeln | Schweregrade von Warnungen |

Eine Episode alarmiert Sie über ihre eigenen Bereitschaftsrichtlinien, getrennt von den Vorfällen oder Warnungen darin, daher stehen ihre Regeln auf einem eigenen Tab. Die Adresse der Seite nennt den geöffneten Tab, etwa `/dashboard/{projectId}/user-settings/on-call-rules?type=alerts`; die anderen Werte sind `incident-episodes` und `alert-episodes`, und ohne `type` öffnet die Seite auf **Vorfälle**.

Ein Schweregrad, den Ihr Projekt archiviert hat, steht nach den anderen, markiert mit **Archiviert**, solange Sie Regeln dafür haben: Vorfälle und Warnungen, die ihn noch haben, alarmieren Sie danach. Sie können diese Regeln ändern oder entfernen, aber keine neuen hinzufügen.

## Die Regeln, mit denen Sie starten

Jede Methode, die Sie verifizieren, erhält eine Regel auf jeder Karte jedes Tabs, die gesendet wird, sobald Sie alarmiert werden. Ihre Anmelde-E-Mail hat sie seit dem Tag Ihres Beitritts, damit ein Alarm Sie immer erreicht. Verifizieren Sie eine Telefonnummer für SMS, und jeder Alarm schickt Ihnen auch eine SMS. Ein Schweregrad, den Sie bewusst ausgeschaltet haben, bleibt aus. Hat Ihr Projekt einen Standardablauf, folgt eine Methode, die Sie verifizieren, stattdessen ihm: siehe [Der Standardablauf](#der-standardablauf).

Das ist ein sicherer Start und meist zu viel. Kürzen Sie es auf das, was jeder Schweregrad verdient:

| Schweregrad | Eine sinnvolle Auswahl |
| --- | --- |
| Kritisch | Sofort Push, nach 5 Minuten ein Anruf |
| Hoch | Sofort Push, nach 10 Minuten eine SMS |
| Gering oder niedrig | Sofort eine E-Mail |

Ihre eigenen Regeln haben keine Ruhezeiten: Lassen Sie niedrige Schweregrade bei E-Mail, oder bei einer Push-Regel auf **Normal**, damit sie Sie nie wecken. Damit eine Alarmierung mit niedrigem Schweregrad für alle auf die Arbeitszeiten wartet, stellen Sie die Bereitschaftsregel, die sie auslöst, auf **Nur während der Arbeitszeiten**: siehe [Bereitschaftsregeln](/docs/alerts/settings#bereitschaftsregeln).

## Der Standardablauf

Ein Projekt kann einen Standardablauf haben: wie ein Mitglied alarmiert wird, sobald es einen Weg verifiziert, über den es erreichbar ist. Ein Projektinhaber oder Projektadministrator legt ihn in **Standardablauf für neue Mitglieder** fest, eingeklappt unter **Weitere Einstellungen** auf **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle**, mit Kanälen statt mit den Geräten einzelner Personen: zum Beispiel sofort Push und nach 5 Minuten ein Telefonanruf.

Mit einem Standardablauf erhält eine Methode, die Sie verifizieren, eine Regel bei jedem Schritt ihres Kanals, auf jeder Karte jedes Tabs, und ein Kanal, den der Ablauf auslässt, erhält keine. Regeln, die Sie bereits haben, werden nie geändert, und ein Alarm, der keine Regel findet, fällt weiterhin auf Ihre verifizierten Methoden zurück.

Um ihn Mitgliedern zu geben, die bereits Regeln haben, verwendet ein Administrator **Standardablauf anwenden** auf der Seite Einsatzbereitschaft: siehe [Den Standardablauf anwenden](/docs/on-call/readiness#den-standardablauf-anwenden). Jedes von ihnen erhält eine E-Mail.

Um ihm selbst zu folgen, klicken Sie auf **Mit dem Standardablauf beginnen**, neben **Für einige Schweregrade anders**. Ihre Schritte werden die des Standardablaufs, mit Ihren eigenen verifizierten Methoden oder einer Nummer, die als **Nicht verifiziert** markiert ist, wenn Ihr Server das erlaubt: Ein Weg, der Sie noch nicht erreichen kann, wird ausgelassen und genannt, und an seiner Stelle behalten Sie Ihre eigenen Schritte. Nichts ändert sich, bevor Sie auf **Änderungen speichern** klicken.

**Telefon für Personen im Bereitschaftsdienst**, daneben, verlangt von allen im Bereitschaftsdienst eine verifizierte Nummer für SMS, Telefonanrufe oder WhatsApp oder eine Nummer für SMS oder Anrufe, die als **Nicht verifiziert** markiert ist, wenn Ihr Server das erlaubt. Solange Sie keine haben, sagt diese Seite es über **Telefon hinzufügen**, und Einsatzbereitschaft und Einrichtungsstatus nennen Sie. Niemand wird ausgesperrt.

## Eine Regel hinzufügen

:::steps
### Die Karte öffnen

Gehen Sie zu **Benutzereinstellungen → Wie ich erreichbar bin**, öffnen Sie den Tab für die Art von Alarm und suchen Sie die Karte des Schweregrads.

### Die Methode wählen

Klicken Sie auf **Benachrichtigungsregel hinzufügen**. Wählen Sie unter **Benachrichtigungsmethode** eine Ihrer verifizierten Methoden; eine Methode, die Sie nicht verifiziert haben, wird nicht angeboten, außer einer Nummer für SMS oder Anrufe, die ein Administrator hinzugefügt hat, wenn Ihr Server das erlaubt: Unter ihrem Namen steht **Vom Administrator hinzugefügt · Aktiv (Nicht verifiziert)**.

### Den Klang eines Push wählen

Wählen Sie für ein Telefon unter **Push-Benachrichtigung** **Kritische Warnung** oder **Normal**. Wählen Sie für jedes Push-Gerät **Wiederholen bis zur Bestätigung**. Siehe [Push-Regeln](#push-regeln).

### Die Wartezeit festlegen

Wählen Sie **Mich benachrichtigen nach**: **Sofort**, **5 Minuten**, **10 Minuten**, **15 Minuten**, **30 Minuten** oder **1 Stunde**. Klicken Sie dann im Dialog auf **Benachrichtigungsregel hinzufügen**.
:::

Die Karte listet ihre Regeln in der Reihenfolge ihrer Wartezeit, jeweils mit **Benachrichtigungsmethode** und **Benachrichtigen nach**.

## Eine Regel ändern oder löschen

- **Bearbeiten** in der Zeile einer Regel ändert ihre Wartezeit. Um eine Regel an eine andere Methode zu senden, löschen Sie sie und fügen Sie eine neue hinzu.
- Klicken Sie bei einer Push-Regel auf die Markierung unter der Methode, um zwischen **Kritische Warnung** und **Normal** zu wechseln oder zu ändern, wie oft sie wiederholt. Das wird sofort gespeichert.
- **Löschen** fragt zuerst nach und sagt, ob der Schweregrad ohne Regel bleibt. Ein Schweregrad ohne Regel fällt auf Ihre verifizierten Methoden zurück; siehe [Wenn ein Schweregrad keine Regel hat](#wenn-ein-schweregrad-keine-regel-hat).

## Push-Regeln

Eine Regel, die ein Telefon alarmiert, legt fest, wie ihr Push klingt:

| Auswahl | Was das Telefon tut |
| --- | --- |
| **Kritische Warnung** | Klingelt auch, wenn das Telefon lautlos ist oder „Nicht stören“ an ist, sobald Critical On-Call Alerts in der App OneUptime On-Call eingeschaltet ist. Eine neue Telefonregel beginnt hier. |
| **Normal** | Folgt den Ton-, Lautlos- und „Nicht stören“-Einstellungen des Telefons. |

Eine Push-Regel, für ein Telefon oder einen Browser, kann ihren Push auch wiederholen, bis jemand bestätigt: **Nicht wiederholen**, die Voreinstellung, oder **Jede Minute**, **Alle 2 Minuten**, **Alle 3 Minuten**, **Alle 5 Minuten**, **Alle 10 Minuten**, **Alle 15 Minuten** oder **Alle 30 Minuten**. Sie wiederholt bis zu 10 weitere Male und stoppt, sobald der Vorfall, die Warnung oder die Episode bestätigt ist. Eine Alarmierung, die nach einer Bestätigung weitergeht, etwa eine erneute Alarmierung, wiederholt sich, bis jemand antwortet, den sie alarmiert hat, oder bis der Vorfall, die Warnung oder die Episode behoben ist: [Wenn mehrere Richtlinien alarmieren](/docs/on-call/policies#wenn-mehrere-richtlinien-alarmieren) nennt sie. Siehe [Kritische Bereitschaftswarnungen](/docs/self-hosted/push-notifications#kritische-bereitschaftsalarme-stummmodus-durchbrechen).

## Wenn ein Schweregrad keine Regel hat

Ein Schweregrad, den Ihr Projekt später hinzufügt, erhält innerhalb weniger Minuten Regeln, gebildet aus dem, was Sie auf diesem Tab bereits gewählt haben: dieselben Methoden, nach denselben Wartezeiten, und ein Push, der genauso klingt und sich genauso wiederholt. Hatten Sie auf diesem Tab keine Regeln, erhält er Ihre verifizierte E-Mail, sofort. Hat Ihr Projekt einen Standardablauf, folgt Ihre E-Mail stattdessen ihm: siehe [Der Standardablauf](#der-standardablauf).

Ein Alarm, der trotzdem keine Regel findet, geht dennoch an Ihre verifizierten Methoden, und Sie erhalten darüber eine E-Mail; siehe [Wenn keine Regel passt](/docs/notifications/index#wenn-keine-regel-passt).

:::details Einen Schweregrad bewusst ausschalten
Die API kann eine Opt-out-Regel speichern, mit gesetztem `isOptOut` und ohne Methode: Sie werden dann für diese Art von Alarm und diesen Schweregrad gar nicht alarmiert, und nichts springt ein. Die Zeile zeigt **Stummgeschaltet – Benachrichtigungen für diese Regel sind aus**, und sie zu löschen schaltet die Alarme wieder ein. Solange sie besteht, erhält eine Methode, die Sie später verifizieren, dort keine Regel. Auch ein später hinzugefügter Schweregrad bleibt stumm, wenn jede Regel, die Sie auf diesem Tab haben, eine Opt-out-Regel ist.
:::

:::details Den Rückfall für ein ganzes Projekt ausschalten
Ein Projektinhaber oder jemand mit **Manage Billing** kann über die API `disableOnCallNotificationFallback` des Projekts setzen. Ein Alarm, der keine Regel findet, wird dann nicht zugestellt, und sein Protokoll sagt, dass der Benutzer Regeln unter **Benutzereinstellungen → Wie ich erreichbar bin** hinzufügen sollte.
:::

## Regeln eines Teammitglieds

Projektinhaber und Projektadministratoren können dieselbe Seite für jeden im Projekt ansehen und ändern: Unter **Benutzer** öffnen sie die Person und dann **Wie ich erreichbar bin** im Abschnitt **Bereitschaft**. **Einsatzbereitschaft** daneben zeigt, ob jeder Schweregrad die Person erreicht. Wenn jemand anderes Ihre Regeln hinzufügt, ändert oder löscht, erhalten Sie darüber eine E-Mail, und jede Änderung steht im Audit-Log des Projekts.

Daneben, unter **Benachrichtigungsmethoden**, können sie auch eine Nummer für SMS oder Anrufe für die Person hinzufügen. Nur ihr Inhaber kann sie verifizieren, aber der Admin eines selbst gehosteten Servers kann erlauben, dass ein Alarm sie schon vorher erreicht: siehe [Telefonnummern der Teammitglieder verifizieren](/docs/self-hosted/twilio-integration#5-telefonnummern-der-teammitglieder-verifizieren). Die Nummer kann dann ohne Warten auf einem Schritt stehen, markiert als **Nicht verifiziert**, wo sie gewählt wird und in ihrem Schritt, und sobald ihr Inhaber sie verifiziert, verschwindet die Markierung, und die Schritte, die sie nennen, bleiben, wie sie sind. Ist diese Einstellung aus, wie immer in OneUptime Cloud, erreicht ein Alarm eine Nummer erst, wenn sie verifiziert ist, und ein Schritt, der noch eine nicht verifizierte Nummer nennt, ist ebenfalls als **Nicht verifiziert** markiert, mit dem Grund, warum er nicht gesendet wird.

## Fehlerbehebung

:::details Mein Telefon blieb bei einem kritischen Alarm stumm
Prüfen Sie, ob der Push der Regel **Kritische Warnung** ist und nicht **Normal**, und ob **Kritische Warnungen** für das Telefon eingeschaltet ist, unter **Benutzereinstellungen → Benachrichtigungsmethoden** auf dem Tab **Push-Benachrichtigungen**.
:::

:::details Ich werde bei jedem Vorfall zweimal alarmiert
Jede verifizierte Methode hat für jeden Schweregrad eine Regel, die sofort gesendet wird. Löschen Sie die Regeln, die Sie nicht wollen, oder geben Sie ihnen eine Wartezeit. Ein Vorfall in einer Episode kann Sie einmal für den Vorfall und einmal für die Episode alarmieren, über zwei Richtlinien.
:::

:::details Ich habe eine E-Mail bekommen, obwohl meine Regel SMS sagt
Der Alarm fand keine Regel für seine Art oder seinen Schweregrad und fiel auf Ihre kostenlosen Methoden zurück: Fügen Sie die Regel auf dem richtigen Tab und der richtigen Karte hinzu. Oder die E-Mail war eine Neuigkeit zu einem Datensatz, der Ihnen gehört, und folgt den **Benachrichtigungseinstellungen**, nicht Ihren Regeln. Ihre **Bereitschaftsprotokolle** listen nur Alarme.
:::

## Nächste Schritte

:::cards
- [Benachrichtigungsmethoden](/docs/notifications/notification-methods): Fügen Sie die Methoden hinzu, auf die Ihre Regeln zeigen, und verifizieren Sie sie.
- [Eskalationsregeln](/docs/on-call/escalation-rules): Wie eine Bereitschaftsrichtlinie Personen Stufe für Stufe alarmiert.
- [Push-Benachrichtigungen](/docs/self-hosted/push-notifications): Kritische Warnungen, Alarmtöne und Wiederholungen auf Telefonen.
- [Wie OneUptime Sie erreicht](/docs/notifications/index): Wie Methoden, Regeln und Einstellungen zusammenpassen.
:::
