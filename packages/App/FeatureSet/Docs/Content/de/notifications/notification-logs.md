# Benachrichtigungsprotokolle

Benachrichtigungsprotokolle listen jede Nachricht auf, die OneUptime für Ihr Projekt gesendet hat, mit einem Tab pro Kanal, und zeigen, was aus jeder wurde: ob sie hinausging, ob sie ankam und, falls nicht, warum. Sie finden sie unter **Projekteinstellungen → Benachrichtigungen → Benachrichtigungsprotokolle** oder unter **Benachrichtigungsprotokolle** bei einem Vorfall, einer Warnung, einem Wartungsereignis, einer Statusseite oder einer Bereitschaftsrichtlinie, für das, was dazu gesendet wurde. In der Nachricht einer Alarmierung steht `[link]` anstelle der Links, die sie bestätigen und eskalieren: Sie sind nur für die Person bestimmt, an die sie ging.

:::cards
- [Einen Status lesen](#einen-status-lesen): Seine Farbe zeigt, wo die Nachricht ist, und wenn Sie darauf zeigen, sagt er, was er bedeutet.
- [SMS](#sms): Wird gesendet, dann Gesendet, dann Zugestellt, wie der Netzbetreiber es meldet.
- [Anrufe](#anrufe): Wird angerufen, dann wie der Anruf endete.
- [WhatsApp und Telegram](#whatsapp-und-telegram): Was jede App meldet, nachdem sie eine Nachricht angenommen hat.
- [E-Mail, Push, Webhooks und Arbeitsbereiche](#e-mail-push-webhooks-und-arbeitsbereiche): Erfolg oder Fehler und warum, und ob eine E-Mail unzustellbar war.
- [Wenn eine SMS auf Gesendet bleibt](#wenn-eine-sms-auf-gesendet-bleibt): Netzbetreiber, die sich nie zurückmelden, und Meldungen, die nie ankommen.
:::

## Einen Status lesen

Jeder Status ist eine Pille, deren Farbe zeigt, wo die Nachricht ist:

| Farbe | Wo die Nachricht ist |
| --- | --- |
| Grau | Übergeben oder für eine Zusammenfassung zurückgehalten, und es ist noch nichts zurückgekommen, etwa **Wird gesendet**. |
| Blau | Der Anbieter hat sie und muss noch sagen, wie sie endete, etwa **Gesendet** bei einer SMS oder **Wird angerufen** bei einem Anruf. |
| Grün | Sie hat die Person erreicht, etwa **Zugestellt**, oder dies ist der letzte Status, den sie haben wird. |
| Gelb | Sie hat das Telefon erreicht und niemand hat abgenommen, etwa **Verpasster Anruf**, sie ging mit einer Warnung hinaus, oder sie wurde zurückgehalten und dann nicht mehr gebraucht. |
| Rot | Sie hat die Person nicht erreicht, etwa **Nicht zugestellt**, **Fehlgeschlagen**, **Fehler** oder **Guthaben zu niedrig**. |

Zeigen Sie auf einen Status, tippen Sie ihn an oder gehen Sie mit der Tabulatortaste zu ihm, und er sagt, was er bedeutet und was als Nächstes kommt. **Statusmeldung anzeigen** im Menü der Zeile zeigt, was der Anbieter gesagt hat, etwa die ID der Nachricht oder warum sie fehlschlug. Der Filter **Status** jedes Tabs listet jeden Status auf, den der Tab zeigen kann, in der Reihenfolge, in der eine Nachricht sie durchläuft. Die Tabs für SMS, Anrufe, WhatsApp, Telegram und Webhooks können außerdem eine Spalte **Versuche** zeigen: wie viele Versuche die Übergabe der Nachricht gebraucht hat. Ein Versuch, der den Anbieter nie erreicht hat, weil sein Name nicht aufgelöst wurde oder er die Verbindung abgelehnt hat, wird ein oder zwei Sekunden später wiederholt. Ein Versuch, der ihn erreicht haben könnte, wird nie wiederholt, damit keine Nachricht zweimal gesendet wird.

Die Karte **Wer benachrichtigt wurde** in der Übersicht eines Vorfalls oder einer Warnung, das Ergebnis einer Test-Alarmierung und Ihre **Bereitschaftsprotokolle** zeigen den Status jeder Nachricht auf dieselbe Weise, in denselben Farben: Ein Anruf, bei dem es noch klingelt, zeigt auch dort **Wird angerufen**, nie **Gesendet**, eine SMS, die ihr Netzbetreiber zugestellt hat, zeigt **Zugestellt**, und eine WhatsApp-Nachricht, die geöffnet wurde, zeigt **Gelesen**. Unter einer Nachricht, die fehlschlug oder nicht angenommen wurde, sagen die Karte „Wer benachrichtigt wurde“ und das Ergebnis einer Test-Alarmierung in Ihrer Sprache, warum: was ihr Fehlercode bedeutet und was zu tun ist, mit dem Code als Link zur Seite von Twilio, oder wie der Anruf endete.

## SMS

```mermaid title="Die Status einer SMS, von OneUptime bis zum Telefon"
flowchart TB
    sending["Wird gesendet:<br/>unterwegs zum<br/>Netzbetreiber"] --> sent["Gesendet:<br/>beim Netzbetreiber"]
    sent --> delivered["Zugestellt:<br/>am Telefon angekommen"]
    sent --> undelivered["Nicht zugestellt:<br/>der Netzbetreiber<br/>konnte sie<br/>nicht zustellen"]
    sending --> failed["Fehlgeschlagen:<br/>sie konnte nicht<br/>gesendet werden"]
```

| Status | Was er bedeutet |
| --- | --- |
| **Wird gesendet** | OneUptime hat die SMS an Twilio übergeben, das sie an den Netzbetreiber weiterleitet. |
| **Gesendet** | Der Netzbetreiber hat die SMS angenommen. Sie wechselt zu **Zugestellt** oder **Nicht zugestellt**, sobald sich der Netzbetreiber zurückmeldet. |
| **Zugestellt** | Der Netzbetreiber hat bestätigt, dass die SMS das Telefon erreicht hat. Dies ist der letzte Status einer SMS, die angekommen ist. |
| **Nicht zugestellt** | Der Netzbetreiber konnte sie nicht zustellen. **Fehlercode** nennt den Grund und was der Code bedeutet. |
| **Fehlgeschlagen** | Twilio konnte sie nicht senden. **Fehlercode** nennt den Grund. |
| **Fehler** | Sie wurde nicht gesendet, zum Beispiel weil SMS für das Projekt ausgeschaltet sind oder Twilio die Nummer abgelehnt hat. **Statusmeldung anzeigen** nennt den Grund. |
| **Guthaben zu niedrig** | Sie wurde nicht gesendet: Das Guthaben des Projekts reichte dafür nicht aus. |
| **Erfolg** | Sie wurde gesendet, bevor OneUptime die Zustellung verfolgte, und Twilio hat sie angenommen. |
| **Zurückgehalten** | Die Person hatte das [Limit](/docs/on-call/policies#sms-und-anrufe-bei-einer-flut-von-warnungen-begrenzen) des Projekts erreicht, daher ging die Nachricht nicht einzeln hinaus. Statt aller zurückgehaltenen geht eine Zusammenfassung hinaus: **Statusmeldung anzeigen** sagt, wann. |
| **In Zusammenfassung gesendet** | Die Nachricht wurde zurückgehalten, und eine Zusammenfassung hat die Person über alle zurückgehaltenen informiert. **Statusmeldung anzeigen** sagt, wann. |
| **Übersprungen** | Die Nachricht wurde zurückgehalten, und keine Zusammenfassung musste davon berichten: Niemand brauchte sie mehr, oder die Alarmierung selbst ging stattdessen hinaus. |

Eine SMS, die das eigene SMS- und Anruf-Gateway des Servers angenommen hat, bleibt **Gesendet**, in Grün: Das Gateway meldet keine Zustellung, also ist das ihr letzter Status.

Twilio meldet OneUptime jede Änderung, sobald sie geschieht, signiert mit dem Auth-Token des Kontos, über das die SMS hinausging, und OneUptime lehnt jede Meldung ab, die nicht von Twilio stammt. Dafür muss Twilio Ihren Server erreichen können: siehe [Twilio-Integration](/docs/self-hosted/twilio-integration).

### Fehlercodes

Jeder Code unter **Fehlercode** öffnet die Seite von Twilio zu diesem Code, die auflistet, was ihn verursachen kann. Unter den Codes, mit denen eine SMS am häufigsten fehlschlägt, sagt das Protokoll in einer Zeile, was sie bedeuten, und die Karte „Wer benachrichtigt wurde“ und das Ergebnis einer Test-Alarmierung sagen auch, was zu tun ist:

| Code | Was er bedeutet | Was zu tun ist |
| --- | --- | --- |
| `20003` | Twilio hat die Anmeldedaten des Kontos nicht akzeptiert. | Prüfen Sie Account SID und Auth Token des für den Versand verwendeten Twilio-Kontos. |
| `21211` | Die Nummer ist keine gültige Telefonnummer. | Prüfen Sie die Nummer samt Ländervorwahl in den Benachrichtigungsmethoden des Empfängers. |
| `21408` | Das Twilio-Konto darf keine SMS in dieses Land senden. | Erlauben Sie SMS in dieses Land in den geografischen Berechtigungen des Twilio-Kontos. |
| `21606` | Die Absendernummer kann für dieses Twilio-Konto keine SMS senden. | Senden Sie von einer Nummer des Twilio-Kontos, die SMS senden kann. |
| `21608` | Ein Twilio-Testkonto kann nur an Nummern senden, die darin verifiziert sind. | Verifizieren Sie die Nummer im Twilio-Konto oder führen Sie ein Upgrade des Kontos durch. |
| `21610` | Der Empfänger hat mit STOP geantwortet, daher sendet Twilio ihm von dieser Nummer keine SMS mehr. | Der Empfänger kann der Absendernummer mit START antworten, um wieder SMS von ihr zu erhalten. |
| `21612` | Die Absendernummer kann diese Nummer nicht erreichen. | Senden Sie von einer Nummer, die diese Nummer erreichen kann, etwa von einer aus demselben Land. |
| `21614` | Die Nummer ist keine Mobilfunknummer, sondern zum Beispiel ein Festnetzanschluss. | Verwenden Sie für SMS eine Mobilfunknummer oder erreichen Sie den Empfänger per Anruf. |
| `30001` | Es wurden zu viele SMS auf einmal gesendet, und die Warteschlange von Twilio ist übergelaufen. | Versuchen Sie es in Kürze erneut oder senden Sie weniger SMS auf einmal. |
| `30002` | Das Twilio-Konto wurde gesperrt, bevor die SMS hinausging. | Bitten Sie Twilio, das Konto wiederherzustellen. |
| `30003` | Das Telefon ist ausgeschaltet oder nicht erreichbar. | Erreichen Sie den Empfänger auf anderem Weg oder versuchen Sie es erneut, sobald das Telefon wieder an ist. |
| `30004` | Die Nummer ist für den Empfang der SMS gesperrt. | Bitten Sie den Empfänger, die Absendernummer zu entsperren, oder erreichen Sie ihn auf anderem Weg. |
| `30005` | Die Nummer ist unbekannt und existiert möglicherweise nicht mehr. | Prüfen Sie die Nummer in den Benachrichtigungsmethoden des Empfängers. |
| `30006` | Die Nummer kann keine SMS empfangen, zum Beispiel bei einem Festnetzanschluss. | Verwenden Sie für SMS eine Mobilfunknummer oder erreichen Sie den Empfänger per Anruf. |
| `30007` | Twilio oder der Netzbetreiber hat die SMS als Spam gefiltert. | Registrieren Sie die Absendernummer bei Twilio für das Zielland, damit Netzbetreiber ihr vertrauen. |
| `30008` | Der Netzbetreiber konnte die SMS nicht zustellen und hat keinen Grund genannt. | Versuchen Sie es erneut. Wenn es weiter fehlschlägt, wenden Sie sich an den Twilio-Support. |
| `30032` | Die gebührenfreie Absendernummer ist noch nicht verifiziert. | Verifizieren Sie die gebührenfreie Nummer in der Twilio-Konsole. |
| `30034` | Die Absendernummer ist nicht für A2P 10DLC registriert, was Netzbetreiber in den USA verlangen. | Registrieren Sie die Absendernummer in der Twilio-Konsole für A2P 10DLC. |

Ein Code, der nicht von Twilio stammt, etwa der HTTP-Status, mit dem Ihr SMS- und Anruf-Gateway geantwortet hat, wird so angezeigt, wie er ist.

## Anrufe

| Status | Was er bedeutet |
| --- | --- |
| **Wird angerufen** | Der Anbieter hat den Anruf getätigt. Der Status ändert sich, sobald der Anbieter meldet, wie der Anruf endete. |
| **Erfolg** | Der Anruf wurde angenommen, und **Statusmeldung anzeigen** zeigt, wie lange er dauerte. Ein Anruf, den das eigene SMS- und Anruf-Gateway des Servers angenommen hat, ist **Erfolg**, sobald das Gateway ihn annimmt, es sei denn, das Gateway meldet, wie Anrufe enden. |
| **Verpasster Anruf** | Es klingelte ohne Antwort: Niemand hat abgenommen. |
| **Besetzt** | Die Leitung war besetzt, oder der Anruf wurde abgelehnt. |
| **Mailbox** | Die Mailbox hat einen Bereitschaftsanruf angenommen. **Statusmeldung anzeigen** zeigt, ob eine Nachricht hinterlassen wurde. |
| **Fehler** | Der Anruf konnte nicht getätigt oder verbunden werden. |
| **Guthaben zu niedrig** | Er wurde nicht getätigt: Das Guthaben des Projekts reichte dafür nicht aus. |
| **Zurückgehalten** | Die Person hatte das [Limit](/docs/on-call/policies#sms-und-anrufe-bei-einer-flut-von-warnungen-begrenzen) des Projekts erreicht, daher wurde der Anruf nicht einzeln getätigt. Statt aller zurückgehaltenen geht eine Zusammenfassung hinaus: **Statusmeldung anzeigen** sagt, wann. |
| **In Zusammenfassung gesendet** | Der Anruf wurde zurückgehalten, und eine Zusammenfassung hat die Person über alle zurückgehaltenen informiert. **Statusmeldung anzeigen** sagt, wann. |
| **Übersprungen** | Der Anruf wurde zurückgehalten, und keine Zusammenfassung musste davon berichten: Niemand brauchte ihn mehr, oder die Alarmierung selbst ging stattdessen hinaus. |

## WhatsApp und Telegram

Eine WhatsApp-Nachricht ist **In der Warteschlange**, während OneUptime sie übergibt, **Gesendet**, sobald WhatsApp sie annimmt, **Zugestellt**, sobald sie das Telefon erreicht, und **Gelesen**, sobald sie geöffnet wird, sofern die Person Lesebestätigungen teilt. **Fehlgeschlagen** ist eine Nachricht, die WhatsApp nicht zustellen konnte, und **Warnung** eine, die es mit einer Warnung gesendet hat: **Statusmeldung anzeigen** zeigt, was WhatsApp gemeldet hat. **Fehler** und **Guthaben zu niedrig** bedeuten, dass sie nicht gesendet wurde, wie bei einer SMS.

Telegram meldet nichts mehr, nachdem es eine Nachricht angenommen hat, daher ist **Gesendet** bei einer Telegram-Nachricht grün: Telegram hat sie im Chat veröffentlicht, und das ist ihr letzter Status.

## E-Mail, Push, Webhooks und Arbeitsbereiche

Diese Tabs zeigen **Erfolg** oder **Fehler**, und eine E-Mail kann mehr sagen, wie unten beschrieben. **Erfolg** bedeutet, dass der Mailserver die E-Mail angenommen hat, der Push-Dienst die Benachrichtigung angenommen hat, die Adresse des Webhooks geantwortet hat, dass sie die Anfrage angenommen hat, oder der Arbeitsbereich getan hat, worum er gebeten wurde; eine Push-Benachrichtigung wechselt zu **Fehler**, wenn der Push-Dienst später meldet, dass sie nicht zugestellt wurde.

Wo der Server die Unzustellbarkeitsmeldungen und Spam-Beschwerden seines Maildienstes liest (siehe [Unzustellbarkeitsmeldungen und Spam-Beschwerden lesen](/docs/emails/email-providers#unzustellbarkeitsmeldungen-und-spam-beschwerden-lesen)), geht eine über die eigenen Einstellungen des Servers gesendete E-Mail über **Erfolg** hinaus: zu **Zugestellt**, sobald der Mailserver des Empfängers sie annimmt, zu **Unzustellbar**, wenn dieser Server sie endgültig abgelehnt hat, oder zu **Als Spam markiert**, wenn der Empfänger sie so markiert hat. Eine E-Mail, die der Maildienst nicht gesendet hat oder nicht länger zuzustellen versucht, geht zu **Fehler** über. Anderswo, und für eine über den eigenen Mailserver Ihres Projekts gesendete E-Mail, ist **Erfolg** ihr letzter Status.

**Statusmeldung anzeigen** sagt, warum eine Nachricht **Fehler** oder **Unzustellbar** ist, wie es **Grund** auf dem Tab **Arbeitsbereich** tut.

## Wenn eine SMS auf Gesendet bleibt

**Gesendet** bedeutet, dass der Netzbetreiber die SMS hat und sich noch nicht zurückgemeldet hat. Die meisten Netzbetreiber melden sich innerhalb von Sekunden oder Minuten, manche aber nie: Dann belässt auch Twilio die SMS auf `sent`, wie seine Nachrichtenprotokolle zeigen, und OneUptime kann nicht wissen, ob sie angekommen ist.

Eine SMS, die auf **Wird gesendet** bleibt, ist etwas anderes: Die Meldungen von Twilio erreichen OneUptime nicht. Prüfen Sie, ob Twilio Ihren Server erreichen kann, und suchen Sie im Log des Servers nach Zeilen, die mit `Twilio callback refused` beginnen: siehe [Twilio-Integration](/docs/self-hosted/twilio-integration).

## Nächste Schritte

:::cards
- [Twilio-Integration](/docs/self-hosted/twilio-integration): Twilio verbinden, damit seine Zustellmeldungen OneUptime erreichen.
- [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway): SMS und Anrufe über ein eigenes Gateway senden.
- [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics): Zählen, was in der ganzen Installation zugestellt wurde.
:::
