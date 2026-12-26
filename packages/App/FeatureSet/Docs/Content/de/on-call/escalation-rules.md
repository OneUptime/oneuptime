# Eskalationsregeln

Eine Bereitschaftsrichtlinie alarmiert Personen in Stufen. Jede Eskalationsregel ist eine Stufe: wer alarmiert wird und wie lange auf eine Bestätigung gewartet wird, bevor die nächste Stufe alarmiert wird. Die Regeln einer Richtlinie stehen der Reihe nach auf ihrer Seite **Eskalationsregeln**.

> [!TIP]
> Neu hier? Folgen Sie zuerst der Anleitung: [Per Anruf, SMS oder Push alarmiert werden](/docs/guides/paging).

```mermaid title="Eine Bereitschaftsrichtlinie alarmiert Stufe für Stufe, bis jemand bestätigt"
flowchart TB
    trigger["Vorfall oder Warnung"] --> level1["Level 1 alarmiert"]
    level1 --> ack1{"Rechtzeitig<br/>bestätigt?"}
    ack1 -->|"Ja"| stop["Alarmierung endet"]
    ack1 -->|"Nein"| level2["Level 2 alarmiert"]
    level2 --> ack2{"Rechtzeitig<br/>bestätigt?"}
    ack2 -->|"Ja"| stop
    ack2 -->|"Nein, letzte Stufe"| repeat{"Richtlinie wiederholen?"}
    repeat -->|"Ja"| level1
    repeat -->|"Nein"| done["Richtlinie endet"]
```

:::cards
- [Wer zuerst alarmiert wird](#wer-zuerst-alarmiert-wird): Eine Richtlinie mit ihrer ersten Stufe anlegen.
- [Eine Eskalationsregel hinzufügen](#eine-eskalationsregel-hinzufügen): Die nächste Stufe hinzufügen, Schritt für Schritt.
- [Wie die Stufen Personen alarmieren](#wie-die-stufen-personen-alarmieren): Zeiten, Wiederholungen und wie jede Person erreicht wird.
- [Die nächste Person in der Rotation](#zur-nächsten-person-in-der-rotation-eskalieren): Das Backup der Person in Bereitschaft aus derselben Rotation alarmieren.
- [Eine Alarmierung eskalieren](#eine-alarmierung-eskalieren): Sie können eine Alarmierung nicht übernehmen? Lassen Sie sofort die nächste Stufe alarmieren.
- [API und Terraform](#regeln-mit-der-api-oder-terraform-anlegen): Richtlinien und Regeln als Code anlegen.
:::

## Wer zuerst alarmiert wird

Wenn Sie auf der Seite **Bereitschaftsrichtlinien** eine Bereitschaftsrichtlinie anlegen, fragt das Formular nach ihrem **Name** und **Wer wird zuerst alarmiert?**. Die Frage nutzt dieselbe Auswahl wie **Benachrichtigen**: Bereitschaftspläne, Teams und Personen, so viele Sie brauchen. Die Ausgewählten bilden die erste Eskalationsregel der Richtlinie, **Level 1**, die **30 Minuten** auf eine Bestätigung wartet, bevor die nächste Stufe alarmiert wird.

:::steps
1. Öffnen Sie **Bereitschaft** > **Bereitschaftsrichtlinien** und klicken Sie auf **Bereitschaftsrichtlinie erstellen**.
2. Geben Sie einen **Name** ein.
3. Klicken Sie unter **Wer wird zuerst alarmiert?** auf **Empfänger hinzufügen** und wählen Sie die Bereitschaftspläne, Teams und Personen, die zuerst alarmiert werden.
4. Klicken Sie auf **Bereitschaftsrichtlinie erstellen**. Die neue Richtlinie öffnet sich danach auf ihrer Seite **Eskalationsregeln**, wo Sie weitere Stufen hinzufügen können.
:::

**Wer wird zuerst alarmiert?** ist optional. Bleibt die Frage leer, beginnt die Richtlinie ohne Eskalationsregeln: Sie alarmiert niemanden, bis Sie eine hinzufügen, und ihre Übersicht weist darauf hin. Beschreibung und Beschriftungen liegen unter **Weitere Felder**. Gefragt wird nur, wer Eskalationsregeln hinzufügen darf.

## Eine Eskalationsregel hinzufügen

:::steps
### Die Eskalationsregeln der Richtlinie öffnen

Öffnen Sie die Bereitschaftsrichtlinie, wählen Sie im Seitenmenü **Eskalationsregeln** und klicken Sie auf **Eskalationsregel hinzufügen**. Der Dialog ist eine kurze Seite. Er nennt die Stufe der Richtlinie, die die Regel hinzufügt.

### Wählen, wer benachrichtigt wird

Klicken Sie unter **Benachrichtigen** auf **Empfänger hinzufügen**, suchen Sie und wählen Sie so viele Bereitschaftspläne, Teams und Personen, wie diese Stufe alarmieren soll. Mindestens einer ist nötig.

| Empfänger | Wer alarmiert wird, wenn die Stufe ausgelöst wird |
| --- | --- |
| Ein **Bereitschaftsplan** | Wer gerade Bereitschaft hat, wenn die Stufe ausgelöst wird, nicht eine feste Person. |
| Die **Nächste in der Rotation** eines Plans | Die Person nach der, die darin gerade Bereitschaft hat, aus derselben Rotation. Siehe [Zur nächsten Person in der Rotation eskalieren](#zur-nächsten-person-in-der-rotation-eskalieren). |
| Ein **Team** | Jedes Mitglied des Teams. |
| Eine **Person** | Diese Person, direkt. |

### Festlegen, wie lange gewartet wird

**Eskalieren nach (in Minuten)** ist die Wartezeit auf eine Bestätigung, bevor die nächste Stufe alarmiert wird. Der Wert beginnt bei **30 Minuten**; ändern Sie ihn so, wie es zur Stufe passt.

![Der Dialog „Eskalationsregel hinzufügen“ einer Richtlinie mit einer Stufe, „Alarmiert nach (in Minuten)“ ist markiert](screen:escalation-rule-paged-after)

Eine Regel, die nach der ersten hinzukommt, fragt stattdessen **Alarmiert nach (in Minuten)**: wie lange die Stufe davor auf eine Bestätigung wartet, bevor diese alarmiert wird. Der Wert beginnt bei der Wartezeit dieser Stufe und wird als ihre Wartezeit gespeichert; die neue Stufe selbst wartet 30 Minuten, bis Sie eine weitere nach ihr hinzufügen. Wer Regeln hinzufügen, aber nicht ändern darf, wird nach **Eskalieren nach (in Minuten)** gefragt, und der Dialog sagt, wann die neue Stufe alarmiert wird.

### Die Regel benennen, wenn Sie möchten

Alles andere liegt unter **Weitere Felder**, eingeklappt, bis Sie es öffnen:

- **Name**: optional. Eine Regel ohne Namen heißt nach ihrer Stufe: Die erste Regel einer Richtlinie ist **Level 1**, die zweite **Level 2** und so weiter. Das Namensfeld zeigt den Namen, den die Regel bekommt.
- **Beschreibung**: optionale Notizen, etwa wen diese Stufe alarmiert und warum.

Eingeklappt nennt die Kopfzeile von **Weitere Felder** die beiden und zeigt, welche davon die Regel hat: eine Beschreibung oder einen eigenen Namen.

### Die Regel erstellen

Klicken Sie auf **Regel erstellen**. Die Regel wird unter den anderen angefügt, als nächste Stufe der Richtlinie.
:::

## Wie die Stufen Personen alarmieren

Erreicht ein Vorfall oder eine Warnung die Richtlinie, alarmiert **Level 1** seine Empfänger sofort. Bestätigt niemand innerhalb der Wartezeit, wird **Level 2** alarmiert, und so weiter die Liste hinunter. Ist die Wartezeit der letzten Stufe ohne Bestätigung verstrichen, beginnt die Richtlinie wieder bei **Level 1**, wenn ihre **Wiederholungsrichtlinie** (unter den Regeln) eine Wiederholung vorsieht, so oft wie dort erlaubt, und hört sonst auf. Wird der Vorfall oder die Warnung bestätigt oder behoben, endet die Alarmierung auf jeder Stufe. Wer alarmiert wird und die Alarmierung nicht übernehmen kann, kann sie eskalieren, und die nächste Stufe wird ohne Wartezeit alarmiert: siehe [Eine Alarmierung eskalieren](#eine-alarmierung-eskalieren).

Ein Vorfall, eine Warnung oder eine Episode, die bereits bestätigt oder behoben erstellt wird – also nachträglich erfasst –, führt keine ihrer Richtlinien aus: Niemand wird alarmiert, und ihr Feed vermerkt das und nennt die Richtlinien. Siehe [Bereits bestätigt oder behoben gemeldet](/docs/incidents/declaring-incidents#bereits-bestätigt-oder-behoben-gemeldet).

Eine Stufe, die beim Erreichen niemanden zu alarmieren hat, wird sofort übersprungen: Die nächste Stufe wird gleich alarmiert, ohne die Wartezeit abzuwarten. Das ist eine Stufe ohne Empfänger und eine, bei der über ihre Empfänger in diesem Moment niemand zu alarmieren ist: ein Team ohne Mitglieder, ein Plan, in dem niemand Bereitschaft hat, oder Personen, die abwesend sind, ohne dass jemand sie vertritt, die das Projekt verlassen haben oder gar nicht erreichbar sind. Hat keine Stufe jemanden zu alarmieren, hört die Richtlinie sofort auf und wird nicht wiederholt.

Eine Stufe, von deren Alarmierungen keine zugestellt wurde, wird ebenfalls sofort übersprungen. Meldet der Netzbetreiber, der Push-Dienst oder der Maildienst, dass jede Alarmierung einer Stufe fehlgeschlagen ist (eine nicht zugestellte SMS, ein fehlgeschlagener Anruf, eine Push-Benachrichtigung, die das Telefon nie bekam, eine unzustellbar zurückgekommene E-Mail), und haben die alarmierten Personen nichts mehr zu senden, wird die nächste Stufe gleich alarmiert, ohne die Wartezeit der Stufe abzuwarten. Der Feed des Vorfalls oder der Warnung vermerkt das. Die Stufe wartet wie bisher, solange eine ihrer Alarmierungen noch jemanden erreichen kann:

- eine Alarmierung, die noch nicht gemeldet ist oder noch gesendet wird;
- eine E-Mail, die der Mailserver angenommen hat, es sei denn, der eigene Maildienst des Servers meldet sie als unzustellbar, was er tut, sobald er dafür eingerichtet ist: siehe [Unzustellbarkeitsmeldungen und Spam-Beschwerden lesen](/docs/emails/email-providers#unzustellbarkeitsmeldungen-und-spam-beschwerden-lesen). Über eine E-Mail, die über den eigenen SMTP-Server eines Projekts gesendet wurde, kommt nie eine Meldung, daher zählt sie als zugestellt;
- ein Anruf, bei dem es klingelte, der aber nicht angenommen wurde: Er hat das Telefon erreicht;
- eine Person, deren Regeln noch etwas zu senden haben, etwa einen Anruf nach 5 Minuten oder eine Benachrichtigung, die sich bis zur Bestätigung wiederholt.

Auch eine Nachricht, die nicht hinausgeht, weil ihr Anbieter nicht antwortet, gilt als fehlgeschlagen: Die Richtlinie geht weiter, und OneUptime versucht weiterhin, sie zu senden, bis die Alarmierung beantwortet ist, höchstens einen Tag lang. Die letzte Stufe der Richtlinie wartet immer ihre Wartezeit ab, bevor die Richtlinie wieder beginnt oder aufhört, damit ein ausgeschaltetes Telefon nicht innerhalb einer Minute erneut alarmiert wird. Die Alarmierung endet wie gewohnt, sobald der Vorfall oder die Warnung bestätigt oder behoben ist.

Um eine Richtlinie zu wiederholen, klicken Sie auf der Karte **Wiederholungsrichtlinie** auf **Bearbeiten**, wählen **Erneut bei Level 1 beginnen** und legen **Wie oft noch?** fest.

### Die Eskalationsübersicht

Die Übersicht oben auf der Seite **Eskalationsregeln** zeigt die ganze Leiter: wann jede Stufe alarmiert wird, wen sie alarmiert und was nach der letzten passiert. Eine Stufe, deren Empfänger nicht alle alarmiert werden können, sagt das auf ihrer Karte; klicken Sie auf die Markierung, um zu sehen, wer betroffen ist und warum. Eine Stufe ohne Empfänger zeigt **Sofort übersprungen**, und ihre Wartezeit zählt nicht mit, wenn die nächste Stufe alarmiert wird.

### Wie jede Person erreicht wird

Wie jede Person erreicht wird, die eine Stufe alarmiert, bestimmen ihre eigenen Bereitschaftsregeln: **Benutzereinstellungen** > **Wie ich erreichbar bin**, mit je einem Tab für Vorfälle, Vorfallsepisoden, Warnungen und Warnungsepisoden und einer Karte pro Schweregrad, die zeigt, welche Benachrichtigungsmethode nach welcher Wartezeit verwendet wird. Projektadministratoren sehen und ändern die Regeln eines Mitglieds unter **Benutzer** > das Mitglied > **Wie ich erreichbar bin**. Siehe [Wie ich erreichbar bin](/docs/notifications/on-call-rules).

```mermaid title="Wen eine Stufe alarmiert und wie jede Person erreicht wird"
flowchart TB
    subgraph notify["Benachrichtigen"]
        direction LR
        schedule["Bereitschaftsplan"]
        team["Team"]
        user["Person"]
    end
    schedule -->|"wer Bereitschaft hat"| person["Alarmierte Person"]
    team -->|"jedes Mitglied"| person
    user -->|"direkt"| person
    person --> rules["Ihre Bereitschaftsregeln"]
    rules --> methods["Ihre Benachrichtigungsmethoden"]
```

Ist für eine Person eine Benutzervertretung wirksam, gehen ihre Alarmierungen stattdessen an die Person, die sie vertritt. Nennt sie niemanden als Vertretung, wird die Person übersprungen: Sie wird nicht alarmiert, der Lauf der Richtlinie vermerkt, dass sie abwesend ist und bis wann, und in einem Bereitschaftsplan geht jede ihrer Schichten an die nächste Person in der Rotation. Siehe [Benutzerüberschreibungen](/docs/on-call/user-overrides).

Jede Nachricht ist eine, die ihr Anbieter annimmt, damit eine Alarmierung immer hinausgeht. So viel trägt jeder Kanal:

| Kanal | Die längste Nachricht, die er trägt |
| --- | --- |
| SMS | 1.600 Zeichen |
| Telefonanruf | Was in das Anrufskript von Twilio mit 4.000 Zeichen passt |
| Push-Benachrichtigung | 4 KB, davon höchstens 3 KB für Titel, Text und Daten |
| WhatsApp | 1.024 Zeichen |
| Telegram | 4.096 Zeichen |

Eine längere Nachricht, mit einem langen Titel oder einer langen Beschreibung, die eine Vorlage eingefügt hat, wird gekürzt und endet mit einem Hinweis, dass der vollständige Text in OneUptime steht: „… (truncated — see OneUptime for the full text)“. Der Wortlaut einer WhatsApp-Nachricht ist eine feste Vorlage, daher werden dort stattdessen die längsten Werte gekürzt, jeder mit „…“ am Ende. Die Links in einer Nachricht werden nie gekürzt.

### Was die SMS einer Alarmierung sagt

Eine SMS wird in Teilen zu 160 Zeichen gesendet und abgerechnet. Eine Alarmierung per SMS ist so geschrieben, dass sie wo immer möglich in einen Teil passt, und sagt nur, was Sie auf einem gesperrten Telefon brauchen: wer sie sendet, was passiert ist und den einen Link, um die Alarmierung zu bestätigen oder zu eskalieren. Auf einem Telefon sieht sie so aus:

```text
OneUptime: Critical Incident INC-42 in Acme Prod: Checkout API is down.
Ack or escalate: https://oneuptime.com/l/XJlaZRsd
```

Sie nennt den Schweregrad und was passiert ist (ein Vorfall, eine Warnung oder eine Episode davon), die Nummer, das Projekt und den Titel, in dieser Reihenfolge. Passt nicht alles in einen Teil:

1. Zuerst wird das Projekt weggelassen.
2. Dann wird der Titel gekürzt und endet mit `...`.

Schweregrad, Nummer und Link werden nie gekürzt. Ein Titel behält mindestens 20 Zeichen: Passt selbst das nicht, etwa bei einer sehr langen Adresse oder einem sehr langen Produktnamen, belegt die SMS einen zweiten Teil und sagt alles.

Alarmiert eine Richtlinie erneut, weil ein bestätigter Vorfall oder eine bestätigte Warnung noch nicht behoben ist, sagt die SMS das nach der Nummer und dem Projekt, und auch diese Worte werden nie gekürzt:

```text
OneUptime: Critical Incident INC-42 in Acme Prod is still not resolved:
Checkout API is down. Ack or escalate: https://oneuptime.com/l/XJlaZRsd
```

Alarmiert Sie jemand aus Slack oder Microsoft Teams, sagt die SMS nach `OneUptime:`, wer wen alarmiert hat, und auch diese Worte werden nie gekürzt:

```text
OneUptime: Alice Kim paged Platform about Critical Incident INC-42
in Acme Prod: Checkout API is down.
Ack or escalate: https://oneuptime.com/l/XJlaZRsd
```

Ein einziges Zeichen außerhalb des einfachen SMS-Alphabets lässt die ganze SMS in Teilen zu 70 Zeichen hinausgehen. Deshalb werden typografische Anführungszeichen und Gedankenstriche als `"`, `'` und `-` geschrieben, `…` als `...`, und Buchstaben wie `ç` und `ł` verlieren ihre Akzente; Emojis werden weggelassen. Ein Titel in einer anderen Schrift, etwa Japanisch oder Russisch, wird so gesendet, wie er geschrieben ist, und belegt zwei Teile oder mehr.

Die anderen SMS, die OneUptime Ihnen sendet, etwa zu einer Änderung an einem Vorfall, der Ihnen gehört, oder zum Beginn Ihrer Bereitschaftsschicht, beginnen ebenfalls mit `OneUptime:` und enden mit `Turn off in User Settings > Notification Settings.`, einem Satz, der weggelassen wird, wenn die SMS erst dadurch in einen Teil passt.

### Wenn eine Alarmierung nicht gesendet wird

Eine nicht gesendete Alarmierung sagt unter **Bereitschaftsprotokolle** in den Benutzereinstellungen der Person, warum: Ihre Zeile zeigt **Fehler**, und ihre Statusmeldung nennt den Grund. Sie bleibt nicht mehr bei **Wird gesendet** stehen. Die Meldung sagt eines davon:

- das Guthaben des Projekts konnte sie nicht bezahlen, und wer Guthaben aufladen kann;
- der Kanal ist im Projekt ausgeschaltet, und wer ihn einschalten kann.

Die Projektinhaber erhalten dazu einmal eine E-Mail, bis das Guthaben aufgeladen oder der Kanal wieder eingeschaltet ist.

Eine Alarmierung, die den Benachrichtigungsdienst von OneUptime nicht erreichen konnte, sagt `Could not reach the Notification service to send this (ECONNREFUSED).`, mit dem Code des Netzwerkfehlers in den Klammern. Eine Alarmierung, deren Versand nie fertig wurde, etwa weil ein Server während des Versands neu gestartet ist, sagt `Sending did not finish within 15 minutes, so this notification may not have been sent.` Wird der Versand doch noch fertig, ersetzt sein Ergebnis diese Meldung.

In OneUptime Cloud wird jede SMS, jeder Anruf, jede WhatsApp- und Telegram-Nachricht vom Guthaben des Projekts unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** bezahlt: Ihre genauen Kosten werden abgebucht, wenn der Anbieter sie annimmt, egal wie viele Nachrichten gleichzeitig hinausgehen.

- Ist dort **Automatisches Aufladen** eingeschaltet, lädt die Nachricht, die das Guthaben unter dem Schwellenwert vorfindet, zuerst den eingestellten Betrag auf und belastet die Karte des Projekts; Nachrichten, die es im selben Moment niedrig vorfinden, belasten die Karte nur einmal.
- Schlägt diese Belastung fehl (es gibt keine Zahlungsmethode oder die Karte wurde abgelehnt), versucht es das automatische Aufladen eine Stunde später erneut, und **Benachrichtigungskanäle** zeigt das bis dahin oben an. Guthaben von Hand aufzuladen oder das automatische Aufladen erneut zu speichern, versucht es sofort.
- Alarmierungen gehen mit dem verbleibenden Guthaben weiter hinaus, solange das automatische Aufladen die Karte nicht belasten kann.

> [!IMPORTANT]
> SMS, Telefonanrufe, WhatsApp und Telegram sind in einem neuen Projekt ausgeschaltet: In OneUptime Cloud wird jede Nachricht vom Guthaben des Projekts bezahlt, und eine selbst gehostete Installation braucht zuerst ein Twilio-Konto, ein SMS- und Anruf-Gateway oder einen Telegram-Bot. Solange ein Kanal aus ist, kann niemand im Projekt eine Methode dafür hinzufügen. Nur ein Projektinhaber oder jemand mit der Rolle **Abrechnungs-Administrator** oder der Berechtigung **Manage Billing** kann einen Kanal einschalten, in der Karte **Benachrichtigungskanäle** unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** — ein Projektadministrator kann es nicht. Alle anderen erfahren überall, wo ein Kanal aus ist, genau, wer ihn einschalten kann: über ihrer eigenen Liste der Methoden dafür, in ihrer Einrichtungs-Checkliste und in der Meldung, die sie bekommen, wenn etwas den Kanal braucht.

## Zur nächsten Person in der Rotation eskalieren

Eine Stufe kann die nächste Person in der Rotation eines Bereitschaftsplans alarmieren: die Person nach der, die darin gerade Bereitschaft hat. So kann eine Richtlinie zuerst die Person in Bereitschaft alarmieren, dann ihr Backup aus derselben Rotation und dann ein Team oder eine Führungskraft, alles aus einem einzigen Plan.

| Stufe | Benachrichtigen | Wer alarmiert wird |
| --- | --- | --- |
| **Level 1** | Der Plan Payments primary | Wer darin gerade Bereitschaft hat, etwa Alex |
| **Level 2** | Die **Nächste in der Rotation** desselben Plans | Die Person nach Alex in der Rotation, etwa Sam |
| **Level 3** | Das Team Platform | Jedes Mitglied des Teams |

:::steps
1. Stellen Sie sicher, dass die erste Stufe der Richtlinie, **Level 1**, den Bereitschaftsplan benachrichtigt.
2. Klicken Sie auf **Eskalationsregel hinzufügen**, dann auf **Empfänger hinzufügen**, und wählen Sie denselben Plan unter **Nächste in der Rotation**. Legen Sie **Alarmiert nach (in Minuten)** fest und klicken Sie auf **Regel erstellen**.
3. Fügen Sie eine weitere Stufe für das Team oder die Führungskraft hinzu, die als Nächstes Bescheid bekommen soll.
:::

Die nächste Person wird ermittelt, wenn die Stufe ausgelöst wird, und zwar aus dem Plan, wie er in diesem Moment ist:

- Es ist die Person nach der, die gerade Bereitschaft hat, in der Reihenfolge, in der sich die Personen der Rotation abwechseln. Nach der letzten Person kommt wieder die erste.
- Abwesende Personen werden übersprungen, ob jemand sie vertritt oder nicht, ebenso wer gerade für jemand anderen Bereitschaft hat.
- Es ist immer jemand aus derselben Rotation: bei mehreren Ebenen aus der Ebene, aus der die Person in Bereitschaft kommt. Eine Rotation, in der sonst niemand ist oder alle anderen abwesend sind, hat keine nächste Person; die Stufe alarmiert dort dann niemanden und vermerkt das.
- Hat im Plan überhaupt niemand Bereitschaft, gibt es auch keine nächste Person, und die Stufe alarmiert dort niemanden.

Die Nachricht des Laufs in Slack und Microsoft Teams, der Feed des Vorfalls und die **Zeitachse der Ausführung** zeigen, wer als nächste Person in der Rotation alarmiert wurde und aus welchem Plan: „Sam Lee (next in the Payments primary rotation)“.

> [!TIP]
> Ein Plan genügt: Es gibt keinen zweiten Backup-Plan, den Sie mit dem ersten abgleichen müssen, und die Abwesenheiten, die seine Personen eintragen, gelten für beide Stufen.

## Eine Alarmierung eskalieren

Wer alarmiert wird und die Alarmierung nicht übernehmen kann, weil er schläft, im Flugzeug sitzt oder schon an einem anderen Vorfall arbeitet, kann sie eskalieren, statt sie auslaufen zu lassen. Die Richtlinie alarmiert dann sofort ihre nächste Stufe, ohne das **Eskalieren nach (in Minuten)** der Stufe abzuwarten, und die Person wird dazu nicht mehr alarmiert.

```mermaid title="Eine eskalierte Alarmierung bringt die Richtlinie sofort zur nächsten Stufe"
flowchart TB
    page["Level 1 alarmiert Alex"] --> take{"Kann Alex<br/>übernehmen?"}
    take -->|"Ja"| ack["Alex bestätigt:<br/>Alarmierung endet"]
    take -->|"Nein"| pass["Alex eskaliert sie"]
    pass --> others{"Wird auf Level 1<br/>noch jemand alarmiert?"}
    others -->|"Ja"| wait["Die Richtlinie wartet<br/>wie bisher auf sie"]
    others -->|"Nein"| next["Level 2 wird<br/>jetzt alarmiert"]
```

Jede Alarmierung lässt sich dort eskalieren, wo sie Sie erreicht hat:

| Wo | So eskalieren Sie sie |
| --- | --- |
| E-Mail | Die Schaltfläche **Escalate**, dann **Escalate** auf der Seite, die sie öffnet |
| SMS und WhatsApp | Der Link in der Nachricht öffnet die Bestätigungsseite, auf der auch **Escalate** steht |
| Telegram, Slack, Microsoft Teams und Mattermost | Der Link "Can't take it? Escalate", dann **Escalate** auf der Seite, die er öffnet |
| Anruf | Drücken Sie die 2. Der Anruf sagt danach, was geschehen ist |
| Push-Benachrichtigung | Tippen Sie darauf: Der Vorfall, die Warnung oder die Episode öffnet sich in der OneUptime On-Call App, mit **Escalate** darunter |
| OneUptime | **Eskalieren** oben im Vorfall, in der Warnung oder in der Episode, nach den Statusschaltflächen |

Jeder Weg außer dem Anruf fragt nach, bevor er etwas tut, und sagt, was geschehen wird, etwa „This will immediately page Platform leads (Level 2 of 3), without waiting.“; bei einem Anruf ist das Drücken der 2 die Antwort. Nur die alarmierte Person kann ihre Alarmierung eskalieren: Die Schaltfläche in OneUptime sieht nur sie, und der Link in einer Nachricht eskaliert nur die Alarmierung, um die es darin geht, nur für die Person, an die sie ging, und nur 7 Tage lang.

Gibt es nach Ihrer Stufe zwei oder mehr Stufen, fragen OneUptime und die Seiten, die die Links einer Nachricht öffnen, auch, welche Stufe alarmiert werden soll, unter **Eskalieren auf**, mit der nächsten Stufe ausgewählt. Lassen Sie es so, um wie immer die nächste Stufe zu alarmieren, oder wählen Sie eine spätere Stufe, um stattdessen sofort sie zu alarmieren: Die Stufen dazwischen werden übersprungen, und die Richtlinie geht von der gewählten Stufe aus weiter. Ein Anruf und die App OneUptime On-Call alarmieren die nächste Stufe.

Was danach geschieht, hängt davon ab, wer sonst noch alarmiert wird:

- Andere auf derselben Stufe werden noch alarmiert: Die Richtlinie wartet wie bisher auf sie. Sie geht weiter, wenn die Wartezeit der Stufe abläuft, oder sobald auch der Letzte von ihnen die Alarmierung eskaliert.
- Auf der Stufe ist sonst niemand mehr übrig: Die nächste Stufe wird sofort alarmiert.
- Es war die letzte Stufe: Sieht die **Wiederholungsrichtlinie** eine Wiederholung vor, beginnt die Richtlinie sofort wieder bei **Level 1**. Sonst endet die Alarmierung, und jemand muss sich darum kümmern.

Eine Alarmierung zu eskalieren bestätigt sie nicht: Der Vorfall oder die Warnung wartet weiter darauf, dass jemand bestätigt, und wer sie eskaliert hat, kann sie trotzdem selbst bestätigen. Dieser Lauf alarmiert die Person dazu nicht mehr: Eine spätere Stufe oder eine Wiederholung, die sie nennt, übergeht sie. Haben alle, die er alarmiert hat, eskaliert und ist niemand mehr zu alarmieren, endet die Alarmierung, und der Feed des Vorfalls vermerkt das.

Eine Alarmierung, die ein Workflow direkt an Personen sendet, hat keine Stufen: Wenn Sie sie eskalieren, werden Sie nicht mehr alarmiert, und sobald alle, die sie alarmiert hat, sie eskaliert haben, endet die Alarmierung.

Jedes Eskalieren wird festgehalten. Die **Zeitachse der Ausführung** des Laufs markiert die Zeile der Person mit **Eskaliert**, der Feed des Vorfalls sagt „Alex Kim escalated the page from on-call policy Payments at Level 1 of 3.“, die Nachricht des Laufs in Slack und Microsoft Teams sagt, dass die Person sie eskaliert hat, und ihre **Bereitschaftsprotokolle** zeigen die Alarmierung als **Eskaliert**. Eine Stufe, die für eine spätere übersprungen wurde, ist in der **Zeitachse der Ausführung** mit **Übersprungen** markiert, und der Feed sagt „On-call policy Payments skipped Platform leads (Level 2 of 3): the page was escalated past it.“

## Regeln bearbeiten, umsortieren und löschen

Die Karte jeder Regel hat **Regel bearbeiten** und ein **⋯**-Menü mit den übrigen Aktionen:

- **Regel bearbeiten** öffnet denselben einseitigen Dialog, ausgefüllt mit der Regel, wie sie ist: ihre Empfänger, ihre Wartezeit sowie Name und Beschreibung unter **Weitere Felder**. Fügen Sie Empfänger hinzu oder entfernen Sie sie und klicken Sie auf **Änderungen speichern**. Wird der Name geleert, bekommt die Regel wieder den Namen ihrer Stufe.
- **Nach oben verschieben** und **Nach unten verschieben** im **⋯**-Menü einer Regel ändern ihre Stufe. Eine Regel, die nach ihrer Stufe heißt, behält einen Namen, der zu ihrem Platz passt: Wenn **Level 3** an **Level 2** vorbei nach oben rückt, tauschen beide ihre Namen. Ein selbst gewählter Name wie **Manager** bleibt, wohin die Regel auch geht.
- **Regel löschen** fragt zuerst nach und sagt, wen die Stufe alarmiert. Wird eine Stufe gelöscht, rücken die Stufen darunter nach oben, und Regeln, die nach ihrer Stufe heißen, werden passend umbenannt.

## Regeln mit der API oder Terraform anlegen

Eskalationsregeln sind die Ressource `/api/on-call-duty-policy-escalation-rule`; die Personen, Teams und Pläne, die eine Regel alarmiert, sind die Ressourcen `/api/on-call-duty-policy-escalation-rule-user`, `-team` und `-schedule`.

- Eine ohne `name` angelegte Regel heißt wie im Dashboard nach ihrer Stufe: **Level 3** für eine Regel, die die dritte Stufe ihrer Richtlinie wird. Die Terraform-Ressource für Eskalationsregeln verlangt weiterhin einen Namen.
- `escalateAfterInMinutes` hat außerhalb des Dashboards keinen Standardwert. Eine ohne diesen Wert angelegte Regel wartet nicht: Die nächste Stufe wird alarmiert, sobald diese gelaufen ist. Setzen Sie ihn ausdrücklich — 30 ist der Vorschlag des Dashboards.
- Eine Regel, die mit `onCallSchedules`, `teams` oder `users` (Listen von IDs) in ihren `miscDataProps` angelegt wird, bekommt diese Empfänger; so sendet sie auch die Auswahl **Benachrichtigen** des Dashboards. Eine Regel ohne diese Angaben alarmiert niemanden, bis Sie über die obigen Ressourcen Empfänger hinzufügen.
- Eine Regel, die mit `nextInRotationSchedules` (einer Liste von Plan-IDs) in ihren `miscDataProps` angelegt wird, alarmiert die nächste Person in der Rotation jedes dieser Pläne. In der Ressource `-schedule` bewirkt eine Zeile, deren `pageNextInRotation` auf `true` steht, dasselbe; der Wert wird beim Anlegen der Zeile gesetzt.
- Eine Regel alarmiert jede Person, jedes Team und jeden Plan einmal, und einen Plan einmal für jede Art, wie sie ihn alarmiert. Fügen Sie über die obigen Ressourcen oder Terraform einen Empfänger hinzu, den die Regel schon alarmiert, wird das mit einem Fehler abgewiesen, der den Empfänger und die Regel nennt, und nichts ändert sich. Eine ID, die zweimal in einer Liste in `miscDataProps` steht, wird einmal hinzugefügt.
- Regeln, die nach ihrer Stufe heißen, werden umbenannt, wenn Sie Regeln im Dashboard verschieben oder löschen. Eine Änderung von `order` über die API oder Terraform ändert nur die Reihenfolge.
- Wird eine Bereitschaftsrichtlinie über `/api/on-call-duty-policy` mit `onCallSchedules`, `teams` oder `users` (Listen von IDs) in ihren `miscDataProps` angelegt, bekommt sie wie im Dashboard ihre erste Eskalationsregel: **Level 1**, die diese alarmiert, mit einem `escalateAfterInMinutes` von 30. Jede ID muss zum Projekt gehören, und der Aufrufer muss Eskalationsregeln anlegen dürfen, sonst wird die Richtlinie nicht angelegt. Ohne diese Angaben hat die Richtlinie wie bisher keine Regeln; die Terraform-Ressource für Richtlinien sendet sie nicht.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Production on-call"
    },
    "miscDataProps": {
      "onCallSchedules": ["<schedule-id>"],
      "users": ["<user-id>"]
    }
  }'
```

## Nächste Schritte

:::cards
- [Bereitschaftspläne](/docs/on-call/schedules): Die Rotationen aufbauen, die eine Stufe alarmiert.
- [Zeitachse der Bereitschaftspläne](/docs/on-call/schedule-timeline): Sehen, wer in allen Plänen Bereitschaft hat, und Abdeckungslücken finden.
- [Richtlinie für eingehende Anrufe](/docs/on-call/incoming-call-policy): Anrufer per Telefon zur Bereitschaft durchstellen.
:::
