# Bereitschaft – Übersicht

Bereitschaft ist der Weg, auf dem OneUptime zu jeder Stunde eine Person an ein Problem bringt. Braucht ein Vorfall, eine Warnung oder eine Episode jemanden, alarmieren ihre Bereitschaftsrichtlinien Personen Stufe für Stufe, bis jemand bestätigt, und jede Person wird so erreicht, wie sie es gewählt hat: per Push-Benachrichtigung, SMS, Anruf, E-Mail oder Chat-Nachricht. Diese Seite zeigt, wie die Teile zusammenpassen und wo jedes zu finden ist. Das [Glossar](/docs/introduction/glossary#bereitschaftsrichtlinie) erklärt jedes Wort, das die Bereitschaft verwendet, in ein oder zwei Sätzen.

> [!TIP]
> Neu hier? Folgen Sie zuerst der Anleitung: [Per Anruf, SMS oder Push alarmiert werden](/docs/guides/paging).

:::cards
- [Wie ein Alarm jemanden erreicht](#wie-ein-alarm-jemanden-erreicht): Von einem neuen Vorfall bis zur Person, die antwortet.
- [Die Bausteine](#die-bausteine): Richtlinien, Eskalationsregeln, Bereitschaftspläne, Überschreibungen und persönliche Regeln.
- [Bereitschaft einrichten](#bereitschaft-einrichten): In fünf Schritten von null zu einem Team, das alarmiert wird.
- [Wo die Bereitschaft zu finden ist](#wo-die-bereitschaft-zu-finden-ist): Das Menü des Bereitschaftsdiensts, Abschnitt für Abschnitt.
:::

## Wie ein Alarm jemanden erreicht

```mermaid title="Von einem neuen Vorfall bis zur Person, die antwortet"
flowchart TB
    record["Vorfall, Warnung<br/>oder Episode"] --> policy["Seine Bereitschafts-<br/>richtlinien"]
    policy --> level["Die nächste<br/>Eskalationsregel"]
    level --> people["Wer Bereitschaft hat,<br/>Teams und Personen"]
    people --> rules["Ihre persönlichen<br/>Bereitschaftsregeln"]
    rules --> ack{"Rechtzeitig<br/>bestätigt?"}
    ack -->|"Ja"| stop["Alarmierung endet"]
    ack -->|"Nein"| level
```

1. Ein neuer Vorfall, eine neue Warnung oder Episode führt ihre Bereitschaftsrichtlinien sofort aus: die bei ihr gewählten und die, die ihre Bereitschaftsregeln hinzufügen. Jede Richtlinie läuft für sich. Eine Bereitschaftsregel mit **Nur während der Arbeitszeiten** lässt die Richtlinien, die sie hinzufügt, warten, bis diese Zeiten beginnen.
2. Die erste Eskalationsregel einer Richtlinie alarmiert sofort: wer in ihren Bereitschaftsplänen gerade Bereitschaft hat, jedes Mitglied ihrer Teams und die Personen, die sie nennt.
3. Ist eine davon abwesend, schickt eine Benutzerüberschreibung ihren Alarm an die Person, die sie vertritt, oder überspringt sie.
4. Jede Person wird so erreicht, wie es bei ihr unter „Wie ich erreichbar bin“ steht: welche ihrer Methoden versucht wird und nach welcher Zeit. Ein Alarm ohne passende Regel erreicht sie trotzdem über die Methoden, die sie verifiziert hat.
5. Bestätigt niemand, bevor die Wartezeit der Regel abläuft, alarmiert die nächste Regel. Nach der letzten beginnt die Richtlinie von vorn, wenn sie sich wiederholt, und hört sonst auf.

Bestätigen oder Beheben des Vorfalls, der Warnung oder der Episode stoppt jede Richtlinie, die dafür noch alarmiert. OneUptime bringt laufende Richtlinien jede Minute einen Schritt weiter und hält jeden Lauf, Regel für Regel, unter **Ausführungsprotokolle** fest.

Wenn eine Warnung zum ersten Mal jemanden erreicht, hält OneUptime das am Vorfall, an der Warnung oder an der Episode als `First Paged At` fest. Eine Messung kann ab diesem Zeitpunkt zählen: Die **Zeit bis zur Bestätigung nach der Alarmierung** misst, wie lange Personen zum Antworten brauchten, nachdem sie alarmiert wurden, nicht wie lange gewartet wurde, bevor überhaupt jemand alarmiert war. Siehe [Zeit bis zur Bestätigung nach der Alarmierung](/docs/incidents/settings#zeit-bis-zur-bestätigung-nach-der-alarmierung).

> [!NOTE]
> Ein Vorfall, eine Warnung oder Episode, die bereits bestätigt oder behoben erstellt wird, führt keine ihrer Richtlinien aus, und ihr Feed sagt das. Siehe [Bereits bestätigt oder behoben erstellt](/docs/alerts/index#bereits-bestätigt-oder-behoben-erstellt).

## Die Bausteine

Die Wörter, die in ganz OneUptime verwendet werden, stehen im [Glossar](/docs/introduction/glossary).

| Baustein | Was er entscheidet | Mehr dazu |
| --- | --- | --- |
| Bereitschaftsrichtlinie | Wer zu einem Vorfall oder einer Warnung alarmiert wird, Stufe für Stufe | [Bereitschaftsrichtlinien](/docs/on-call/policies) |
| Eskalationsregel | Eine Stufe einer Richtlinie: wen sie alarmiert und wie lange sie auf eine Bestätigung wartet | [Eskalationsregeln](/docs/on-call/escalation-rules) |
| Bereitschaftsplan | Wer in jedem Moment Bereitschaft hat, wenn sich Personen abwechseln | [Bereitschaftspläne](/docs/on-call/schedules) |
| Benutzerüberschreibung | Wer jemanden vertritt, solange er abwesend ist | [Benutzerüberschreibungen](/docs/on-call/user-overrides) |
| Wie ich erreichbar bin | Wie eine Person erreicht wird: über welche Methode und nach welcher Zeit | [Wie ich erreichbar bin](/docs/notifications/on-call-rules) |
| Richtlinie für eingehende Anrufe | Eine Telefonnummer, unter der klingelt, wer Bereitschaft hat | [Richtlinie für eingehende Anrufe](/docs/on-call/incoming-call-policy) |

Richtlinien, Eskalationsregeln, Bereitschaftspläne und Überschreibungen gehören zum Projekt, unter **Bereitschaft**. Benachrichtigungsmethoden und „Wie ich erreichbar bin“ gehören jeder Person selbst, unter **Benutzereinstellungen**: Ein Admin kann sich die Einrichtung einer Person ansehen, aber nur sie selbst kann ihr Telefon oder ihre E-Mail verifizieren. Siehe [Wie OneUptime Sie erreicht](/docs/notifications/index).

## Bereitschaft einrichten

:::steps
### Einen Bereitschaftsplan anlegen

Öffnen Sie **Bereitschaft** über das Menü **Produkte** und gehen Sie zu **Bereitschaftspläne**. Klicken Sie auf **Bereitschaftsplan erstellen**, geben Sie ihm einen Namen und wählen Sie unter **Wer wechselt sich ab?** die Personen in der Reihenfolge, in der sie sich abwechseln. Siehe [Bereitschaftspläne](/docs/on-call/schedules).

### Eine Richtlinie anlegen

Gehen Sie zu **Bereitschaftsrichtlinien** und klicken Sie auf **Bereitschaftsrichtlinie erstellen**. Wählen Sie unter **Wer wird zuerst alarmiert?** den Bereitschaftsplan. Er wird zur ersten Eskalationsregel der Richtlinie, **Level 1**, die 30 Minuten auf eine Bestätigung wartet.

### Die nächsten Stufen hinzufügen

Klicken Sie auf der Seite **Eskalationsregeln** der Richtlinie für jede weitere Stufe auf **Eskalationsregel hinzufügen**: die nächste Person in der Rotation desselben Bereitschaftsplans, eine Teamleitung, eine Führungskraft. Siehe [Eskalationsregeln](/docs/on-call/escalation-rules).

### Die Richtlinie automatisch ausführen

Die erste Richtlinie eines Projekts kann das schon beim Anlegen: Lassen Sie **Bei jedem neuen Vorfall und jeder neuen Warnung auslösen** eingeschaltet. Eine weitere Richtlinie wird dasselbe gefragt, anfangs ausgeschaltet. Um eine Richtlinie nur für manche Vorfälle oder Warnungen auszuführen, etwa für jede kritische, gehen Sie zu **Vorfälle → Regeln → Bereitschaftsregeln** oder **Warnungen → Regeln → Bereitschaftsregeln** und fügen eine Regel hinzu, die auf sie zutrifft. Siehe [Was eine Richtlinie ausführt](/docs/on-call/policies#was-eine-richtlinie-ausführt).

### Prüfen, ob alle erreichbar sind

Öffnen Sie **Bereitschaft → Einsatzbereitschaft**. Jede Person, die Ihre Richtlinien alarmieren können, steht dort als **Bereit**, **Einrichtung erforderlich** oder **Nicht erreichbar**, mit dem, was fehlt. Siehe [Einsatzbereitschaft & Berichte](/docs/on-call/readiness).
:::

> [!NOTE]
> In OneUptime Cloud sind Bereitschaftsrichtlinien und Eskalationsregeln in jedem Plan enthalten. Bereitschaftspläne, Benutzerüberschreibungen, Ausführungsprotokolle und der Bericht zur Bereitschaftszeit brauchen den Plan **Growth**.

## Wo die Bereitschaft zu finden ist

Öffnen Sie **Bereitschaft** über das Menü **Produkte** in der oberen Leiste. Er öffnet sich auf **Bereitschaftsrichtlinien**, unter `/dashboard/{projectId}/on-call-duty/policies`, und sein Seitenmenü enthält den Rest:

| Abschnitt | Seiten |
| --- | --- |
| **Richtlinien** | **Bereitschaftsrichtlinien**, **Einsatzbereitschaft**: wen Ihre Richtlinien wirklich erreichen, und **Richtlinien für eingehende Anrufe**: eine Telefonnummer, unter der klingelt, wer Bereitschaft hat |
| **Bereitschaftspläne** | **Bereitschaftspläne**, **Zeitachse der Bereitschaftspläne**, **Benutzerüberschreibungen**: wer jemanden vertritt, solange er abwesend ist, **Feiertagskalender**: Feiertage, einmal hinterlegt für die Ebenen und Arbeitszeiten, die sie auslassen, und **Kalender-Feeds** |
| **Erweitert** | **Ausführungsprotokolle** und **Archivierte Richtlinien** |
| **Berichte** | **Bereitschaftszeit des Benutzers**: wie lange jede Person Bereitschaft hatte |
| **Arbeitsbereich** | **Slack**, **Microsoft Teams**, **Mattermost** und **Matrix**: Regeln, die Bereitschaftsereignisse in einem Kanal posten |
| **Einstellungen** | **Benutzerdefinierte Felder**, **Beschriftungsregeln**, **Eigentümerregeln** und **SMS- und Anruflimits**: wie viele SMS und Anrufe eine Flut von Warnungen an eine Person sendet |
| **Entwickler** | **Terraform**, **Crossplane**, **API**, **CLI** und **KI-Assistenten**: Bereitschaft als Code einrichten |

**Richtlinien** und **Bereitschaftspläne** sind geöffnet; die anderen Abschnitte starten eingeklappt, und ein Abschnitt öffnet sich von selbst, wenn Sie auf einer seiner Seiten sind. **Arbeitsbereich** listet die Chat-Werkzeuge, die das Projekt verbunden hat, oder **Arbeitsbereich verbinden**, wenn es keines hat.

Solange Sie für eine Richtlinie Bereitschaft haben, in irgendeinem Ihrer Projekte, steht **Im Dienst** in der oberen Leiste. Auf einem kleinen Bildschirm ist es ein grüner Telefonhörer. Klicken Sie darauf, um **Meine Bereitschaftsrichtlinien** zu öffnen: jede Richtlinie, für die Sie Bereitschaft haben, in all Ihren Projekten, und ob Sie direkt darin genannt sind, über ein Team oder über einen Bereitschaftsplan.

## Fehlerbehebung

:::details Bei einem neuen Vorfall wurde niemand alarmiert
Öffnen Sie die Seite **Bereitschaftsausführungen** des Vorfalls. Ist sie leer, hatte der Vorfall keine Bereitschaftsrichtlinie: Bei ihm wurde keine gewählt, und keine Bereitschaftsregel hat gepasst. Ein Lauf mit **Ausführung abgeschlossen - niemand benachrichtigt** ist durch jede Eskalationsregel gegangen und hat niemanden gefunden: meist ein Bereitschaftsplan, in dem niemand Bereitschaft hat. Siehe [Ausführungsprotokolle](/docs/on-call/policies#ausführungsprotokolle). Ein Lauf mit **Wartet** wartet für eine Bereitschaftsregel mit **Nur während der Arbeitszeiten** auf die Arbeitszeiten und alarmiert niemanden, bis sie beginnen. Ein Lauf, der niemanden gefunden hat, während ein Plan bereitschaftsfrei war, wartet stattdessen auf die [Bereitschaftszeiten](/docs/on-call/schedules#bereitschaftszeiten) dieses Plans.
:::

:::details Jemand wurde auf dem falschen Kanal alarmiert, oder gar nicht
Öffnen Sie **Bereitschaft → Einsatzbereitschaft** und klicken Sie in seiner Zeile auf **Abdeckung**. Dort stehen die Methoden, die die Person verifiziert hat, und jeder Schweregrad, für den sie keine Regel hat. Beheben kann das nur sie selbst, unter **Benutzereinstellungen**: Schicken Sie ihr von derselben Seite eine Einrichtungserinnerung. Siehe [Einsatzbereitschaft & Berichte](/docs/on-call/readiness). In OneUptime Cloud kann ein Telefon, das unbekannte Anrufer blockiert, eine Alarmierung stummschalten: Nehmen Sie [die Nummern von OneUptime](/docs/on-call/phone-number-whitelist) in seine Zulassungsliste auf.
:::

:::details Eine Person im Urlaub wird weiter alarmiert
Fügen Sie eine Benutzerüberschreibung mit ihr unter **Wer ist abwesend?** hinzu. Eine auf der Seite **Überschreibungen** eines Plans gilt nur für diesen Plan, eine unter **Bereitschaft → Bereitschaftspläne → Benutzerüberschreibungen** für jede Richtlinie, eine auf der Seite **Benutzerüberschreibungen** einer Richtlinie nur für diese Richtlinie. Siehe [Benutzerüberschreibungen](/docs/on-call/user-overrides).
:::

## Nächste Schritte

:::cards
- [Bereitschaftsrichtlinien](/docs/on-call/policies): Eine Richtlinie anlegen, festlegen, was sie ausführt, und nachlesen, was sie getan hat.
- [Eskalationsregeln](/docs/on-call/escalation-rules): Personen Stufe für Stufe alarmieren, bis jemand reagiert.
- [Bereitschaftspläne](/docs/on-call/schedules): Rotationen, Ebenen und Übergaben.
- [Wie OneUptime Sie erreicht](/docs/notifications/index): Die Methoden und Regeln, die entscheiden, wie jede Person erreicht wird.
:::
