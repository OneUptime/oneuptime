# Richtlinie für eingehende Anrufe

Eine Richtlinie für eingehende Anrufe gibt Ihrem Team eine Telefonnummer, über die man erreicht, wer gerade Bereitschaft hat. Ruft jemand sie an, lässt OneUptime nacheinander bei den Personen aus den Eskalationsregeln der Richtlinie klingeln, bis jemand abnimmt, und stellt den Anrufer durch. Die Nummern und die Anrufe laufen über Ihr eigenes Twilio-Konto.

```mermaid title="Vom Anruf zur Person in Bereitschaft"
flowchart TB
    caller["Anrufer wählt die Nummer der Richtlinie"] --> twilio["Twilio nimmt den Anruf an"]
    twilio --> greeting["OneUptime spielt die Begrüßung"]
    greeting --> ring["Bei der Person der nächsten Regel klingeln"]
    ring --> answered{"Rechtzeitig<br/>abgenommen?"}
    answered -->|"Ja"| connected["Anrufer wird durchgestellt"]
    answered -->|"Nein"| more{"Noch eine Regel?"}
    more -->|"Ja"| ring
    more -->|"Nein"| repeat{"Richtlinie wiederholen?"}
    repeat -->|"Ja"| ring
    repeat -->|"Nein"| missed["Keine-Antwort-Nachricht,<br/>dann auflegen"]
```

:::cards
- [Eine Richtlinie einrichten](#eine-richtlinie-einrichten): Vom Twilio-Konto bis zum Testanruf, in sieben Schritten.
- [Wie ein Anruf geleitet wird](#wie-ein-anruf-geleitet-wird): Bei wem es klingelt, wie lange und was der Anrufer hört.
- [Verpasste Anrufe](#verpasste-anrufe): Wer davon erfährt und wie Sie in einem Workflow darauf reagieren.
- [Fehlerbehebung](#fehlerbehebung): Anrufe, die nie ankommen oder nie jemanden erreichen.
:::

## Bevor Sie beginnen

| Sie brauchen | Warum |
| --- | --- |
| Ein Twilio-Konto mit seiner Account SID und seinem Auth Token | Die Nummern und Anrufe der Richtlinie laufen darüber, und Twilio rechnet sie darüber ab. |
| Den Tarif **Growth** in OneUptime Cloud | Ein Projekt braucht ihn für eine eigene Twilio-Konfiguration. |
| Einen OneUptime-Server, den Twilio erreicht, wenn Sie selbst hosten | Twilio sendet jeden Anruf an `https://<your host>/notification/incoming-call/voice`, das Ergebnis jedes Klingelns an `https://<your host>/notification/incoming-call/dial-status/...` und das Ende eines Anrufs an `https://<your host>/notification/incoming-call/ended`. |
| **SMS** im Projekt eingeschaltet | Die Nummer jeder Person wird mit einem per SMS gesendeten Code verifiziert. |
| Eine verifizierte Nummer für jede Person | Eine Regel lässt bei einer Person auf der Nummer klingeln, die sie im Projekt für eingehende Anrufe verifiziert hat, sonst auf der, die sie für Bereitschaftsanrufe verifiziert hat. Wer keine von beiden hat, wird übersprungen. |

## Eine Richtlinie einrichten

:::steps
### Ihr Twilio-Konto hinzufügen

Öffnen Sie **Projekteinstellungen** > **Benachrichtigungen** > **Benachrichtigungskanäle** und dort **Weitere Einstellungen**. Klicken Sie in der Karte **Twilio-Konfiguration** auf **Twilio-Konfiguration erstellen** und füllen Sie das Formular aus:

- **Name** und **Beschreibung**: wofür das Konto da ist, etwa „Support-Hotline“.
- **Dieses Konto verwenden für**: **Anrufe und SMS** oder **Nur Anrufe**, wenn die Nummern des Kontos keine SMS senden können. Eingehende Anrufe funktionieren mit beidem.
- **Twilio Account SID**: aus der Twilio-Konsole. Sie beginnt mit `AC`.
- **Twilio Auth Token**: aus der Twilio-Konsole.
- **Twilio-Primärrufnummer**: eine Nummer dieses Kontos für die Anrufe, die es tätigt, und für seine SMS, wenn es welche sendet. Unter **Weitere Felder**, optional: Nummern für Empfänger in anderen Ländern und Nummern für SMS, wenn die Nummern des Kontos nur Anrufe tätigen können (siehe [Getrennte Nummern für Anrufe und SMS](/docs/self-hosted/twilio-integration#getrennte-nummern-für-anrufe-und-sms)).
- **Als Projektstandard festlegen**: für die erste Twilio-Konfiguration des Projekts eingeschaltet, sodass auch Anrufe an die Mitglieder des Projekts über dieses Konto laufen, und ihre SMS, wenn es für **Anrufe und SMS** verwendet wird. Schalten Sie es aus, wenn dieses Konto nur für eingehende Anrufe gedacht ist.

### Die Richtlinie anlegen

Öffnen Sie **Bereitschaft** > **Richtlinien für eingehende Anrufe** und klicken Sie auf **Richtlinie für eingehende Anrufe erstellen**. Geben Sie ihr einen **Name**, etwa „Support-Hotline“; **Beschreibung** und **Beschriftungen** sind optional, unter **Weitere Felder**. Die neue Richtlinie öffnet sich in ihrer **Übersicht**.

### Das Twilio-Konto wählen

Die **Übersicht** der Richtlinie zeigt eine Karte **Einrichtung** mit drei nummerierten Schritten. Klicken Sie im ersten auf **Auswählen**, wählen Sie das Konto unter **Twilio-Konfiguration** und klicken Sie auf **Speichern**. Die Liste bietet nur Konfigurationen an, die für **Anrufe und SMS** oder **Nur Anrufe** verwendet werden. Eine Richtlinie, deren Konfiguration später auf **Nur SMS** gestellt wird, behält sie, und ihre Karte sagt, was zu ändern ist.

### Eine Telefonnummer hinzufügen

Klicken Sie im zweiten Schritt auf **Telefonnummer hinzufügen**. Wählen Sie **Vorhandene Telefonnummer verwenden**, um eine Nummer zu nutzen, die Ihr Twilio-Konto schon hat, oder **Neue Telefonnummer reservieren**, um eine neue zu bekommen. OneUptime richtet die Nummer auf sich selbst aus, in Twilio ist also nichts einzustellen. Siehe [Telefonnummern](#telefonnummern).

### Eskalationsregeln hinzufügen

Klicken Sie im dritten Schritt auf **Regeln verwalten**. Fügen Sie für jeden Bereitschaftsplan und jede Person, bei der es klingeln soll, eine Regel hinzu, in der Reihenfolge, in der es klingeln soll. Siehe [Eskalationsregeln](#eskalationsregeln).

### Die Nummer jeder Person verifizieren

Jede Person, bei der eine Regel klingeln lassen kann, fügt ihre eigene Nummer für eingehende Anrufe hinzu und verifiziert sie. Siehe [Telefonnummern der Bereitschaft](#telefonnummern-der-bereitschaft).

### Die Nummer anrufen

Sind alle drei Schritte erledigt, wird die Karte zu **Telefonnummern & Twilio-Konfiguration**. Rufen Sie die Nummer von einem beliebigen Telefon an und öffnen Sie dann die **Anrufprotokolle** der Richtlinie, um zu sehen, bei wem es geklingelt hat.
:::

## Wie ein Anruf geleitet wird

1. Twilio sendet den Anruf an OneUptime, das die **Begrüßungsnachricht** der Richtlinie vorliest.
2. OneUptime lässt bei der Person klingeln, die die erste Eskalationsregel nennt: bei dieser Person oder bei der, die im Bereitschaftsplan der Regel gerade Bereitschaft hat, Benutzervertretungen eingeschlossen. Ihr Telefon zeigt die Nummer der Richtlinie als Anrufer.
3. Nimmt sie innerhalb der **Klingeldauer** der Regel ab, wird der Anrufer durchgestellt, und das Anrufprotokoll hält fest, wer abgenommen hat.
4. Wenn nicht, hört der Anrufer „Connecting you to the next available engineer.“, und es klingelt bei der Person der nächsten Regel.
5. Nach der letzten Regel entscheidet die **Wiederholungsrichtlinie** der Richtlinie: **Erneut ab der ersten Regel klingeln** lässt jede Regel erneut klingeln, so oft, wie dort angegeben, **Anruf beenden** nicht. Danach hört der Anrufer die **Keine-Antwort-Nachricht**, und der Anruf endet.

```mermaid title="Die Anfragen hinter einem Anruf"
sequenceDiagram
    participant Caller as Anrufer
    participant Twilio
    participant OneUptime
    participant Engineer as Person in<br/>Bereitschaft
    Caller->>Twilio: Wählt die<br/>Nummer der<br/>Richtlinie
    Twilio->>OneUptime: POST …/voice
    OneUptime-->>Twilio: Begrüßung,<br/>dann bei der<br/>Person der<br/>ersten Regel<br/>klingeln
    Twilio->>Engineer: Klingelt<br/>für die<br/>Klingeldauer<br/>der Regel
    Note over Twilio,Engineer: Niemand nimmt<br/>rechtzeitig ab
    Twilio->>OneUptime: POST …/dial-status
    OneUptime-->>Twilio: Bei der Person<br/>der nächsten<br/>Regel klingeln
    Twilio->>Engineer: Klingelt bei<br/>der nächsten<br/>Person
    Engineer-->>Twilio: Nimmt ab
    Twilio-->>Caller: Stellt den<br/>Anrufer durch
```

Eine Regel wird übersprungen, ohne dass es klingelt, wenn für sie gerade niemand angerufen werden kann: Ihr Plan hat niemanden in Bereitschaft, die Person hat in diesem Projekt keine verifizierte Nummer, weder für eingehende Anrufe noch für Bereitschaftsanrufe, oder sie ist nicht mehr Mitglied des Projekts. Hat keine Regel jemanden, bei dem es klingeln kann, hört der Anrufer die **Niemand-verfügbar-Nachricht**. Ist **Anrufe annehmen** ausgeschaltet, beantwortet die Richtlinie jeden Anruf mit „Sorry, this service is currently disabled.“ und legt auf.

OneUptime prüft bei jeder Anfrage die Signatur von Twilio mit dem Auth Token der Twilio-Konfiguration und lehnt eine Anfrage ab, die es nicht verifizieren kann.

> [!TIP]
> Speichern Sie die Nummer der Richtlinie als Kontakt auf Ihrem Telefon, etwa als „Support-Hotline“, damit Sie einen weitergeleiteten Anruf erkennen, wenn es klingelt.

## Eskalationsregeln

Eskalationsregeln legen fest, bei wem es klingelt, wenn jemand die Nummer der Richtlinie anruft, von oben nach unten durch die Liste. Öffnen Sie die Richtlinie, wählen Sie im Seitenmenü **Eskalationsregeln** und klicken Sie auf **Eskalationsregel hinzufügen**. Eine Regel ist ein kurzer Schritt:

- **Wer angerufen wird**: ein Bereitschaftsplan oder eine Person. Ein Plan lässt bei der Person klingeln, die gerade Bereitschaft hat, wenn der Anruf kommt. Personen sind die Mitglieder Ihres Projekts.
- **Klingeldauer (in Sekunden)**: wie lange das Telefon klingelt, bevor der Anruf zur nächsten Regel weitergeht. Der Wert beginnt bei 20 Sekunden, und Twilio nimmt 5 bis 600.
- **Name** und **Beschreibung** sind optional, unter **Weitere Felder**. Eine Regel ohne Namen erscheint nach ihrem Platz in der Liste: **Level 1**, **Level 2**.

Regeln werden von oben nach unten angerufen, und eine neue Regel kommt ans Ende. Um die Reihenfolge zu ändern, ziehen Sie eine Regel an dem Griff oben links. Mit der Tastatur fokussieren Sie den Griff, drücken die Leertaste, verschieben die Regel mit den Pfeiltasten und drücken erneut die Leertaste.

> [!WARNING]
> **Achten Sie auf die Mailbox**: Halten Sie die **Klingeldauer** kürzer als die Zeit, nach der das Telefon der Person einen unbeantworteten Anruf an die Mailbox gibt. Nimmt die Mailbox zuerst ab, wird der Anrufer mit ihr verbunden, und der Anruf geht nicht zur nächsten Regel weiter. Twilio fügt jedem Klingeln ein paar eigene Sekunden hinzu. Deshalb beginnt eine neue Regel bei 20 Sekunden. Regeln, die angelegt wurden, als der Standard 30 Sekunden war, behalten ihre 30: Enden deren Anrufe in der Mailbox, senken Sie die **Klingeldauer** dieser Regeln.

Zum Beispiel drei Regeln, die zwei Rotationen und dann eine Teamleitung versuchen:

| Level | Wer angerufen wird | Klingeldauer |
| --- | --- | --- |
| Level 1 | Primärer Bereitschaftsplan | 20 Sekunden |
| Level 2 | Sekundärer Bereitschaftsplan | 20 Sekunden |
| Level 3 | Engineering-Leitung (eine Person) | 20 Sekunden |

## Telefonnummern

Eine Richtlinie kann mehrere Nummern haben, und jede davon lässt nach denselben Regeln klingeln. Jede Nummer gehört zu einer Richtlinie. Fügen Sie sie mit **Telefonnummer hinzufügen** in der **Übersicht** der Richtlinie hinzu:

:::tabs
@tab Eine vorhandene Nummer verwenden
1. Klicken Sie auf **Telefonnummer hinzufügen** und dann auf **Vorhandene Telefonnummer verwenden**. OneUptime listet die Nummern des Twilio-Kontos der Richtlinie.
2. Klicken Sie neben der Nummer auf **Auswählen** und dann auf **Nummer zuweisen**.

Eine Nummer, deren Anrufe schon woandershin gehen, sagt „Currently has a webhook configured“. Wird sie zugewiesen, gehen ihre Anrufe stattdessen an OneUptime.
@tab Eine neue Nummer reservieren
1. Klicken Sie auf **Telefonnummer hinzufügen**, dann auf **Neue Telefonnummer reservieren** und **Nach Nummern suchen**.
2. Wählen Sie ein **Land**. Füllen Sie optional **Vorwahl (optional)** aus, etwa 415, oder **Enthält (optional)** mit Ziffern, die die Nummer enthalten soll. Klicken Sie auf **Suchen**: Bis zu 10 lokale Nummern werden gelistet.
3. Klicken Sie neben einer Nummer auf **Reservieren** und bestätigen Sie mit **Reservieren**. Twilio berechnet die Nummer Ihrem Twilio-Konto.
:::

OneUptime setzt den Sprach-Webhook der Nummer auf `https://<your host>/notification/incoming-call/voice` und ihren Webhook für Änderungen des Anrufstatus auf `https://<your host>/notification/incoming-call/ended`, bei einer selbst gehosteten Installation beide gebildet aus `HOST` und `HTTP_PROTOCOL`. Um eine Richtlinie auf ein anderes Twilio-Konto umzustellen, geben Sie zuerst ihre Nummern frei: Das Konto lässt sich nur ändern, solange die Richtlinie keine hat.

Um eine Nummer freizugeben, klicken Sie daneben auf **Nummer freigeben** und bestätigen mit **Nummer freigeben**.

> [!CAUTION]
> Eine freigegebene Nummer geht an Twilio zurück, auch eine, die Sie mit **Vorhandene Telefonnummer verwenden** eingebracht haben, und Sie bekommen sie womöglich nicht wieder. Wird eine Richtlinie oder die Twilio-Konfiguration gelöscht, die sie nutzt, werden ihre Nummern ebenfalls freigegeben.

## Telefonnummern der Bereitschaft

Eine Regel lässt bei einer Person auf der Nummer klingeln, die sie in diesem Projekt für eingehende Anrufe verifiziert hat. Wer keine hat, wird auf der Nummer angerufen, die er für Bereitschaftsanrufe verifiziert hat, unter **Telefonnummern für Anrufbenachrichtigungen**. Wer keine von beiden hat, wird übersprungen. Jede Person fügt ihre eigene hinzu:

:::steps
1. Öffnen Sie **Benutzereinstellungen** > **Alarmierung und Anrufe** > **Eingehende Telefonnummern**. **Alarmierung und Anrufe** ist ein Abschnitt des Seitenmenüs, der eingeklappt beginnt.
2. Die Karte **Telefonnummer für eingehende Anrufe** sagt, welches Ihrer Telefone klingelt. Klicken Sie auf **Telefonnummer hinzufügen** oder, wenn zurzeit Ihre Nummer für Bereitschaftsanrufe klingelt, auf **Andere Nummer verwenden**, und geben Sie die Nummer mit Ländervorwahl ein, etwa `+15551234567`.
3. Geben Sie den 6-stelligen Code, den OneUptime per SMS in der Sprache, in der Sie OneUptime nutzen, an die Nummer sendet, unter **Verifizierungscode** ein und klicken Sie auf **Verifizieren**. **Neuen Code senden** sendet einen weiteren. Eine Nummer, die Sie bereits für Bereitschaftsanrufe verifiziert haben, braucht keinen Code.
:::

Jede Person kann pro Projekt eine verifizierte Nummer haben. Um sie zu ändern, löschen Sie zuerst die alte Nummer. Diese Nummern sind getrennt von den Telefonnummern unter **Benachrichtigungsmethoden**, die die Bereitschaftsalarmierung nutzt. Siehe [Benachrichtigungsmethoden](/docs/notifications/notification-methods).

Nummern für eingehende Anrufe werden per SMS verifiziert, deshalb muss **SMS** im Projekt zuerst eingeschaltet sein. Ein Projektinhaber oder jemand mit der Rolle **Abrechnungs-Administrator** oder der Berechtigung **Manage Billing** schaltet es in der Karte **Benachrichtigungskanäle** unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** ein.

## Sprachnachrichten und Richtlinieneinstellungen

Öffnen Sie die Richtlinie und wählen Sie im Seitenmenü **Einstellungen** unter **Erweitert**. Die Seite hat drei Karten:

- **Anrufe annehmen**: **Anrufe an die Nummern dieser Richtlinie annehmen** speichert, sobald Sie den Schalter umlegen. Ausgeschaltet hören Anrufer, dass die Leitung nicht verfügbar ist, und niemand wird angerufen; Nummern, Regeln und Anrufprotokolle bleiben erhalten. Vor dem Ausschalten fragt die Seite nach, mit **Keine Anrufe mehr annehmen**. Solange er aus ist, sagt die **Übersicht** der Richtlinie das, mit **Anrufe wieder annehmen** zum Wiedereinschalten.
- **Wiederholungsrichtlinie**: was passiert, wenn nach der letzten Regel niemand annimmt. **Bearbeiten** fragt **Wenn nach der letzten Regel niemand annimmt**: **Anruf beenden** oder **Erneut ab der ersten Regel klingeln** und **Wie oft noch?**.
- **Sprachnachrichten**: was Anrufer hören, und die Sprache, in der sie geschrieben sind. **Nachrichten bearbeiten** ändert sie.

| Einstellung | Was sie bewirkt | Bei einer neuen Richtlinie |
| --- | --- | --- |
| **Begrüßungsnachricht** | Wird vorgelesen, wenn jemand anruft, bevor jemand angerufen wird. | "Please wait while we connect you to the on-call engineer." |
| **Keine-Antwort-Nachricht** | Wird vorgelesen, wenn jede Regel geklingelt hat und niemand angenommen hat, bevor der Anruf endet. | "No one is available. Please try again later." |
| **Niemand-verfügbar-Nachricht** | Wird vorgelesen, wenn niemand angerufen werden kann, etwa weil niemand Bereitschaft hat. | "We are sorry, but no on-call engineer is currently available. Please try again later or contact support." |
| **Sprache** | Die Sprache, in der die Nachrichten geschrieben sind und in der Anrufer sie hören. Unter **Weitere Felder** in **Nachrichten bearbeiten**. | Englisch |
| **Anrufe an die Nummern dieser Richtlinie annehmen** | Ausgeschaltet hört jeder Anrufer "Sorry, this service is currently disabled.", und der Anruf endet. | An |
| **Wenn nach der letzten Regel niemand annimmt** | **Anruf beenden** oder **Erneut ab der ersten Regel klingeln**. | **Anruf beenden** |

Twilio liest die Nachrichten mit einer Sprachausgabe vor; schreiben Sie sie also so, wie sie klingen sollen. Eine leer gelassene Nachricht wird mit den eigenen Worten von OneUptime vorgelesen, die die Karte an ihrer Stelle zeigt. Diese Worte und eine Nachricht, die Sie seit dem Anlegen der Richtlinie nicht geändert haben, sind mit **Standard** markiert.

### Nachrichten in Ihrer Sprache

Schreiben Sie die Nachrichten in der Sprache Ihres Teams und wählen Sie diese unter **Sprache**: Anrufer hören sie mit einer Stimme dieser Sprache, einer Frauenstimme, wenn die Twilio-Konfiguration der Richtlinie mit einer Frauenstimme spricht, und einer Männerstimme, wenn sie mit einer Männerstimme spricht. Auch die eigenen Worte von OneUptime im Anruf werden in ihr gesprochen: eine leer gelassene Nachricht, „Sie werden mit dem nächsten verfügbaren Ingenieur verbunden.“, bevor es bei der nächsten Person klingelt, und der Satz einer Richtlinie, die keine Anrufe annimmt. Unter der Sprache nennt die Karte die Stimme, die sie spricht, etwa **Gesprochen von Vicki · Amazon Polly.**

Eine Twilio-Konfiguration, die die Standardstimme ihres Kontos behält, spricht nur Englisch, daher sind ihre Anrufe unabhängig von der Sprache auf Englisch, und die Karte sagt das. Wählen Sie für sie eine Stimme in **Stimme für Anrufe**: siehe [Die Stimme, mit der Anrufe sprechen](/docs/self-hosted/twilio-integration#die-stimme-mit-der-anrufe-sprechen). Jede Sprache, in der ein Anruf gesprochen werden kann, wird angeboten; Persisch nicht, weil keine Stimme es spricht. Eine Richtlinie, deren Sprache Englisch ist, was jede Richtlinie ist, bis Sie eine andere wählen, klingt wie bisher.

## Anrufprotokolle

Jeder Anruf steht auf der Seite **Anrufprotokolle** der Richtlinie, unter **Grundlegend** im Seitenmenü: der **Anrufer**, die **Angerufene Nummer**, sein **Status**, wer abgenommen hat (**Beantwortet von**), die **Dauer** und wann er begann (**Gestartet am**). Klicken Sie bei einem Anruf auf **Zeitachse anzeigen**, um seinen **Anrufverlauf** zu sehen: jede Person, bei der es geklingelt hat, auf welcher Nummer und wie jeder Versuch endete.

| Status | Was passiert ist |
| --- | --- |
| **Eingeleitet**, **Eskaliert** | Der Anruf läuft noch: Er ist eingegangen und ein Telefon klingelt, oder er ist zu einer späteren Regel weitergegangen. |
| **Abgeschlossen** | Jemand hat abgenommen, und der Anrufer wurde durchgestellt. |
| **Keine Antwort** | Jede Eskalationsregel wurde versucht, und niemand hat abgenommen. Der Anrufer hat Ihre **Keine-Antwort-Nachricht** gehört. |
| **Anrufer hat aufgelegt** | Der Anrufer hat aufgelegt, bevor jemand abgenommen hat. |
| **Fehlgeschlagen** | Bei niemandem konnte es klingeln: Keine Eskalationsregel hatte eine Person in Bereitschaft mit einer verifizierten Nummer für eingehende Anrufe oder Bereitschaftsanrufe (der Anrufer hat Ihre **Niemand-verfügbar-Nachricht** gehört), oder **Anrufe annehmen** ist ausgeschaltet. |

## Verpasste Anrufe

Ein Anruf ist verpasst, wenn er endet, ohne jemanden zu erreichen: Sein Status ist **Keine Antwort**, **Anrufer hat aufgelegt** oder **Fehlgeschlagen**.

### Wer benachrichtigt wird

Wird ein Anruf verpasst, benachrichtigt OneUptime die Eigentümer der Richtlinie: die Benutzer und die Mitglieder der Teams, die auf der Seite **Eigentümer** der Richtlinie eingetragen sind. Hat die Richtlinie keine Eigentümer, werden stattdessen die Projektinhaber benachrichtigt.

Die Benachrichtigung sagt, wer angerufen hat, welche Nummer gewählt wurde, warum niemand abgenommen hat und bei wem es geklingelt hat und wie jeder Versuch endete. Sie verlinkt den Anruf im Anrufprotokoll.

Eigentümer erhalten standardmäßig eine E-Mail. Jede Person kann andere Kanäle wählen (SMS, Anruf, Push und mehr) oder sie in **Benutzereinstellungen** > **Benachrichtigungseinstellungen** ausschalten, unter **Bereitschaft** > **Richtlinien für eingehende Anrufe** > **Verpasster Anruf**. Siehe [Benachrichtigungseinstellungen](/docs/notifications/notification-settings).

### In einem Workflow auf verpasste Anrufe reagieren

Protokolle eingehender Anrufe stehen als Workflow-Auslöser zur Verfügung:

- **Bei Erstellung: Eingangsanruf-Protokoll** läuft, wenn ein Anruf eingeht.
- **Bei Aktualisierung: Eingangsanruf-Protokoll** läuft, während der Anruf fortschreitet. Die Aktualisierung, die **Ended At** setzt, ist das Ende des Anrufs.

Um nur auf verpasste Anrufe zu reagieren, etwa um sie in Slack oder Microsoft Teams zu posten oder ein Ticket zu eröffnen:

:::steps
1. Fügen Sie den Auslöser **Bei Aktualisierung: Eingangsanruf-Protokoll** hinzu. Setzen Sie **Beobachtete Felder** auf **Ended At** und wählen Sie die Felder, die Sie nutzen möchten, etwa **Status**, **Caller Phone Number** und **Routing Phone Number**.
2. Fügen Sie einen Schritt **Wenn / Sonst** hinzu. Prüfen Sie den **Status** des Auslösers mit dem Vergleich **ist ungleich** und `Completed`.
3. Verbinden Sie Ihre Schritte mit dem Port **Ja**.
:::

Ein Workflow kann Anrufprotokolle mit **Find One** und **Find Many** lesen, aber keine anlegen oder ändern.

## Wer Telefonnummern hinzufügen und freigeben darf

Die Telefonnummern einer Richtlinie folgen denselben Rollen wie die Richtlinie selbst:

- **Nummern nachschlagen** - bei Twilio nach einer Nummer zum Reservieren suchen oder die Nummern auflisten, die Ihr Twilio-Konto schon hat - braucht die Berechtigung, Richtlinien für eingehende Anrufe zu lesen und Anruf- und SMS-Konfigurationen zu lesen, weil dabei Ihr Twilio-Konto über eine solche gelesen wird. **Projektinhaber**, **Projektadministrator**, **Projektmitglied**, **Betrachter**, **Einstellungs-Administrator**, **Einstellungs-Mitglied** und **Einstellungs-Betrachter** haben beide. In einer benutzerdefinierten Rolle sind das **Read Incoming Call Policy** und **Read Call and SMS**.
- **Eine Nummer reservieren, eine vorhandene verwenden und eine freigeben** brauchen die Berechtigung, Richtlinien für eingehende Anrufe zu bearbeiten: **Projektinhaber**, **Projektadministrator**, **Projektmitglied**, **Einstellungs-Administrator** und **Einstellungs-Mitglied** oder **Edit Incoming Call Policy** in einer benutzerdefinierten Rolle. Sie ändern die Nummern einer Richtlinie, die Sie bearbeiten dürfen: bei einer auf bestimmte Beschriftungen beschränkten Rolle die Richtlinien mit diesen Beschriftungen.

Ein Teamblock ohne Beschriftungen auf einer dieser Berechtigungen nimmt sie weg. Für alle anderen bleiben **Telefonnummer hinzufügen** und **Nummer freigeben** gesperrt auf der Seite, und ihr Tooltip sagt, was nötig ist. Die API lehnt ihre Anfrage mit einem Satz ab, der sagt, was nötig ist: "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." oder "Adding or releasing a phone number needs permission to edit incoming call policies." Eine Nummer zu reservieren, belastet Ihr eigenes Twilio-Konto, nicht Ihr OneUptime-Guthaben, und braucht deshalb keine Abrechnungsberechtigung.

## Richtlinien mit der API oder Terraform anlegen

| Ressource | API-Route |
| --- | --- |
| Richtlinien für eingehende Anrufe | `/api/incoming-call-policy` |
| Ihre Eskalationsregeln | `/api/incoming-call-policy-escalation-rule` |
| Ihre Telefonnummern, nur lesend | `/api/incoming-call-policy-phone-number` |
| Anrufprotokolle, nur lesend | `/api/incoming-call-log` |

Eine über die API ohne `escalateAfterSeconds` angelegte Regel klingelt 20 Sekunden lang, ebenso eine, die Terraform ohne `escalate_after_seconds` anlegt.

Die Nachrichten einer Richtlinie sind ihre Felder `greetingMessage`, `noAnswerMessage` und `noOneAvailableMessage`, und ihre Sprache ist ihr Feld `greetingLanguage`: `de`, `ja`, `zh-TW` oder eine andere Sprache, in der ein Anruf gesprochen werden kann, oder leer für Englisch. Eine Sprache, in der kein Anruf gesprochen werden kann, wird abgelehnt.

### Einstellungen einer Eskalationsregel

| Einstellung | API-Feld | Was es enthält |
| --- | --- | --- |
| Wer angerufen wird | `onCallDutyPolicyScheduleId` oder `userId` | Eines davon, nie beide: der Bereitschaftsplan, bei dessen Person in Bereitschaft es klingelt, oder die Person. |
| Klingeldauer (in Sekunden) | `escalateAfterSeconds` | Wie lange das Telefon klingelt, bevor der Anruf weitergeht (Standard: 20; von 5 bis 600). |
| Name und Beschreibung | `name`, `description` | Optional. Eine Regel ohne Namen erscheint als Level 1, Level 2 und so weiter, nach ihrem Platz in der Liste. |
| Reihenfolge | `order` | Wo die Regel in der Liste steht: Regeln werden von oben nach unten angerufen. Eine neue Regel ohne Angabe kommt ans Ende. |

## Fehlerbehebung

:::details Anrufe erreichen OneUptime nicht
- Öffnen Sie die Nummer in der Twilio-Konsole: **A call comes in** muss der Webhook `https://<your host>/notification/incoming-call/voice` mit HTTP POST sein. OneUptime setzt ihn, wenn die Nummer hinzugefügt wird, aus `HOST` und `HTTP_PROTOCOL`. Haben sich diese seitdem geändert, korrigieren Sie den Webhook in Twilio.
- Ein selbst gehostetes OneUptime muss aus dem Internet über https erreichbar sein. Das Anrufprotokoll der Nummer in der Twilio-Konsole und der **Debugger** von Twilio zeigen, was OneUptime geantwortet hat.
- Eine Antwort `403` bedeutet, dass die Signatur der Anfrage nicht stimmte. Prüfen Sie, dass die Twilio-Konfiguration das aktuelle **Twilio Auth Token** des Kontos enthält und dass ein Proxy vor OneUptime den Host und das Schema weitergibt, die Twilio aufgerufen hat (`X-Forwarded-Host` und `X-Forwarded-Proto`).
:::

:::details Der Anruf wird angenommen, aber bei niemandem klingelt es
Das Anrufprotokoll zeigt **Fehlgeschlagen**. Prüfen Sie, dass **Anrufe annehmen** in den **Einstellungen** der Richtlinie eingeschaltet ist, dass im Bereitschaftsplan jeder Regel gerade jemand Bereitschaft hat und dass die Personen, bei denen die Regeln klingeln lassen, unter **Benutzereinstellungen** > **Alarmierung und Anrufe** > **Eingehende Telefonnummern** oder, für Bereitschaftsanrufe, unter **Benutzereinstellungen** > **Benachrichtigungsmethoden** eine verifizierte Nummer in diesem Projekt haben. Regeln lassen nur bei Mitgliedern des Projekts klingeln.
:::

:::details Ein Anrufer hat aufgelegt, und das Anrufprotokoll sagt es erst einen Tag später
Die Nummer wurde hinzugefügt, bevor OneUptime Twilio darum bat, das Ende eines Anrufs zu melden. Öffnen Sie die Nummer in der Twilio-Konsole und setzen Sie **Call status changes** auf `https://<your host>/notification/incoming-call/ended`, mit HTTP POST. Ohne das bleibt ein Anruf, dessen Anrufer beim Vorlesen einer Nachricht auflegt, 26 Stunden lang auf **Eingeleitet** oder **Eskaliert**. Dann beendet OneUptime ihn im Anrufprotokoll und benachrichtigt die Eigentümer der Richtlinie.
:::

:::details Anrufe landen in der Mailbox
Enden Anrufe in der Mailbox einer Person, setzen Sie die **Klingeldauer** der Regel unter die Zeit, nach der ihr Telefon zur Mailbox wechselt. Eine Mailbox, die abnimmt, zählt als Annahme, und der Anruf endet dort.
:::

:::details Eine neue Nummer lässt sich nicht reservieren
Twilio braucht in vielen Ländern ein genehmigtes Regulatory Bundle, bevor es lokale Nummern verkauft, und manche Nummern brauchen ein positives Twilio-Guthaben. Richten Sie das in der Twilio-Konsole ein, oder besorgen Sie die Nummer dort und fügen Sie sie mit **Vorhandene Telefonnummer verwenden** hinzu.
:::

:::details Das Twilio-Konto der Richtlinie lässt sich nicht ändern
Das Konto lässt sich nur ändern, solange die Richtlinie keine Telefonnummern hat: Die Seite sagt „Remove all phone numbers to change“. Das Freigeben der Nummern gibt sie an Twilio zurück, planen Sie den Wechsel also vorher.
:::

:::details Der Code für die Nummer einer Person kommt nicht an
SMS muss im Projekt eingeschaltet sein. In OneUptime Cloud bezahlt ein Projekt ohne eigene Standard-Twilio-Konfiguration die SMS von seinem Guthaben, das über 1 USD liegen muss. Codes können eine Minute brauchen; klicken Sie auf **Neuen Code senden**, um einen weiteren zu senden, und **Projekteinstellungen** > **Benachrichtigungen** > **Benachrichtigungsprotokolle** zeigt, was mit ihm passiert ist. Wer diese Protokolle lesen darf, bekommt im Dialog **Benachrichtigungsprotokolle öffnen**, das ihren SMS-Reiter öffnet.
:::

## Nächste Schritte

:::cards
- [Eskalationsregeln](/docs/on-call/escalation-rules): Wie eine Bereitschaftsrichtlinie Personen Stufe für Stufe alarmiert.
- [Bereitschaftspläne](/docs/on-call/schedules): Die Rotationen aufbauen, bei denen Ihre Regeln klingeln lassen.
- [Workflows](/docs/workflows/index): Auf verpasste Anrufe reagieren: sie in einem Kanal posten oder ein Ticket eröffnen.
- [Twilio-Integration für SMS und Anrufe](/docs/self-hosted/twilio-integration): Twilio für eine selbst gehostete Installation einrichten.
:::
