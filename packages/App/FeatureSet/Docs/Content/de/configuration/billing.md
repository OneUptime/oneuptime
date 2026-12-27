# Abrechnung & Nutzung

In OneUptime Cloud bezahlt ein Projekt seinen Tarif, pro Benutzer, und was es nutzt: Telemetrie, aktive Monitore sowie die Nachrichten und die KI-Arbeit, die es aus vorausbezahltem Guthaben bezahlt. Diese Seite zeigt, wo Sie all das sehen und ändern, und wer es darf. Eine selbst gehostete Installation hat keine Abrechnung und keine dieser Seiten.

:::cards
- [Ihr Tarif und Ihre Plätze](#ihr-tarif-und-ihre-plätze): Was der Tarif kostet und wer als Platz zählt.
- [Zahlungsmethoden](#zahlungsmethoden): Die Karte, mit der Ihre Rechnungen bezahlt werden.
- [Rechnungen](#rechnungen): Bezahlen, herunterladen und prüfen, was Sie genutzt haben.
- [Vorausbezahltes Guthaben](#vorausbezahltes-guthaben): Nachrichten und KI, von Hand oder automatisch aufgeladen.
:::

## Wofür ein Projekt bezahlt

```mermaid title="Wofür ein Projekt in OneUptime Cloud bezahlt"
flowchart TB
    project["Ihr Projekt"] --> plan["Der Tarif:<br/>ein Preis<br/>pro Benutzer<br/>und Monat"]
    project --> usage["Nutzungsbasiert:<br/>Telemetrie<br/>und Monitore"]
    project --> balances["Vorausbezahltes<br/>Guthaben:<br/>Nachrichten<br/>und KI"]
    plan --> invoices["Rechnungen,<br/>belastet auf<br/>Ihre Zahlungsmethode"]
    usage --> invoices
    balances --> recharge["Aufgeladen von<br/>derselben Karte"]
```

| Was | Wie es berechnet wird |
| --- | --- |
| Der Tarif | Ein Preis pro Benutzer und Monat, monatlich oder jährlich abgerechnet. Jede Person im Projekt ist ein Platz. |
| Telemetrie | $0.10 pro aufgenommenem GB, mit 15 Tagen Aufbewahrung. Längere Aufbewahrung kostet mehr, und Aufbewahrung unter 7 Tagen wird als 7 Tage abgerechnet: siehe [Was Aufbewahrung kostet](/docs/telemetry/data-retention#was-aufbewahrung-kostet). |
| Session Replays | $2 pro GB, mit 15 Tagen Aufbewahrung. Nur ab dem Growth-Tarif: In einem niedrigeren Tarif wird nichts aufgezeichnet und nichts berechnet. |
| Aktive Monitore | $1 pro Monitor und Monat. Jeder Monitor außer einem manuellen ist aktiv, auch wenn er ausgeschaltet ist. |
| SMS, Anrufe, WhatsApp und Telegram | Aus dem Guthaben des Projekts bezahlt, sobald jede Nachricht gesendet wird. |
| OneUptime AI | Aus dem KI-Guthaben des Projekts bezahlt, außer sie läuft auf Ihrem eigenen LLM-Anbieter. |

Die [Preisseite](https://oneuptime.com/pricing) vergleicht die Tarife.

## Bevor Sie beginnen

- **OneUptime Cloud.** Der Abschnitt **Abrechnung und Rechnungen** der **Projekteinstellungen** gibt es nur in OneUptime Cloud, und er ist anfangs eingeklappt: Klicken Sie auf seinen Titel, um ihn zu öffnen.
- **Eine Rolle, die die Abrechnung lesen darf.** Projektinhaber, Personen mit **Manage Billing** und die drei Abrechnungsrollen lesen jede Abrechnungsseite. Siehe [Wer was darf](#wer-was-darf).

## Ihr Tarif und Ihre Plätze

Gehen Sie zu **Projekteinstellungen → Abrechnung und Rechnungen → Abrechnung**. Die Karte **Aktueller Tarif** zeigt den Tarif des Projekts und seinen Preis pro Benutzer, und **Plätze**: einen für jede Person im Projekt.

Eine Person zählt als Platz ab dem Moment, in dem Sie sie einladen, schon vor der Annahme, bis Sie sie entfernen. Um die Zahl der Plätze zu ändern, laden Sie Personen ein oder entfernen Sie sie: siehe [Personen einladen](/docs/permissions/inviting-people).

## Den Tarif ändern

:::steps
### Zuerst eine Zahlungsmethode hinzufügen

Ein Tarifwechsel braucht eine Zahlungsmethode. Ohne eine öffnet **Tarif ändern** stattdessen **Zahlungsmethode hinzufügen**: siehe [Zahlungsmethoden](#zahlungsmethoden).

### Auf Tarif ändern klicken

Klicken Sie auf der Karte **Aktueller Tarif** auf **Tarif ändern**. Die Tarife öffnen sich mit dem Zeitraum, für den das Projekt abgerechnet wird; wechseln Sie zwischen **Monatlich** und **Jährlich**, um die anderen Preise zu sehen.

### Den Tarif wählen

Jeder Tarif zeigt seinen Preis pro Benutzer, und **Aktueller Tarif** markiert den Tarif, auf dem das Projekt ist. Der Hinweis unter den Tarifen sagt, was mit Ihrer Testphase geschieht: **Ihre kostenlose Testphase bleibt bestehen**, solange das Projekt noch in seiner Testphase ist, und **Ein Tarifwechsel startet keine kostenlose Testphase**, sobald nicht mehr.

### Die Änderung speichern

Klicken Sie auf **Änderungen speichern**. Ein kostenpflichtiger Tarif wird ab dem Moment des Wechsels abgerechnet, und jede Person, die Sie in diesem Tarif einladen, wird bei der Einladung abgerechnet.
:::

API-Schlüssel funktionieren erst ab dem Growth-Tarif, und unterhalb des Scale-Tarifs entfernen SCIM-Verbindungen nur noch Personen. Ein Tarif, der sie stoppt, sagt vor der Wahl, wie viele es betrifft, und die Seite **Abrechnung** zeigt **In diesem Tarif nicht enthalten**, solange sie gestoppt sind. Nichts wird gelöscht: In einem Tarif, der sie enthält, funktionieren sie wieder.

Aufbewahrungs-Überschreibungen, die noch gesetzt sind, gelten unterhalb des Scale-Tarifs weiter, und Telemetrie wird für die Tage abgerechnet, die sie festlegen. Sie können sie in jedem Tarif [entfernen](/docs/telemetry/data-retention#wenn-plan-oder-lizenz-keine-überschreibungen-mehr-umfassen).

> [!NOTE]
> Haben Sie OneUptime über einen Wiederverkäufer oder einen Cloud-Marketplace gekauft (AWS Marketplace, Microsoft Marketplace, Google Cloud Marketplace oder Vercel Marketplace)? Die Seite **Abrechnung** sagt es. Ein Wiederverkäufer ändert Ihren Tarif für Sie, und ein Marketplace rechnet Tarif und Nutzung des Projekts über Ihre Cloud-Rechnung ab.

## Zahlungsmethoden

Die Karte **Zahlungsmethoden** listet die Karten des Projekts. Rechnungen werden automatisch der Standardkarte belastet.

:::steps
### Auf Zahlungsmethode hinzufügen klicken

Klicken Sie auf der Karte **Zahlungsmethoden** auf **Zahlungsmethode hinzufügen**.

### Die Karte eingeben

Geben Sie die Zahlungsdaten ein und klicken Sie auf **Zahlungsmethode speichern**. Die hinzugefügte Methode wird zum Standard, und mit ihr wird die nutzungsbasierte Abrechnung eingeschaltet. Ihren Tarif ändert sie nicht.
:::

- **Als Standard festlegen** macht eine andere Methode der Liste zu der, die Rechnungen und Abonnementverlängerungen belastet.
- Das Projekt behält mindestens eine Zahlungsmethode: Fügen Sie eine weitere hinzu, bevor Sie die letzte löschen.

## Rechnungsadresse und Rechnungs-E-Mail

Die Karte **Geschäftsdaten / Rechnungsadresse** enthält, was Ihre Rechnungen über Sie sagen. Klicken Sie auf **Aktualisieren** und füllen Sie zwei Schritte aus:

| Schritt | Felder |
| --- | --- |
| **Rechnungsadresse** | **Geschäftsdaten / Rechnungsadresse**: der rechtliche Name Ihres Unternehmens, seine Adresse und Steuer- oder USt-IdNr. **Land**: Ihr Rechnungsland. |
| **Rechnungen** | **E-Mail für Finanzen / Buchhaltung**: wohin Rechnungen, Belege und Abrechnungshinweise gehen, mehrere Adressen durch Kommas getrennt. **Rechnungen per E-Mail senden**: jede Rechnung bei Ausstellung dorthin senden, die einer Aufladung, sobald sie bezahlt ist. |

## Rechnungen

**Projekteinstellungen → Abrechnung und Rechnungen → Rechnungen** listet die Rechnungen des Projekts, jede mit **Rechnungsnummer**, **Rechnungsdatum**, **Betrag** und **Rechnungsstatus**.

- **Rechnung bezahlen** bezahlt eine Rechnung, die noch offen ist.
- **Herunterladen** öffnet die Rechnung als PDF. Bei einer noch offenen Rechnung steht es im Menü **⋯** der Zeile.

Wenn Ihre Bank eine Zahlung noch verarbeitet, sagt OneUptime das: Manche Banken brauchen bis zu 2 Tage, um eine Kartenzahlung zu bestätigen, und die Rechnung aktualisiert sich von selbst. Bezahlen Sie sie nicht noch einmal.

## Nutzungsverlauf

**Projekteinstellungen → Telemetrie & APM → Nutzung** zeigt, wie viel Telemetrie das Projekt gesendet hat, nach Tag, Signal und Ressource: siehe [Telemetrie-Nutzung](/docs/telemetry/usage). In OneUptime Cloud sagt die Liste **Telemetrie-Nutzungsverlauf** dort auch, was jeder Tag gekostet hat, eine Zeile pro Produkt, Dienst und Tag:

| Spalte | Was sie zeigt |
| --- | --- |
| **Produkt** | Protokolle, Traces, Metriken und die anderen Arten von Telemetrie. |
| **Tag** | Der Tag, an dem sie gesendet wurde. |
| **Dienst** | Der Dienst, oder der Host, Cluster oder die andere Ressource, die sie gesendet hat. |
| **Aufgenommene Daten (in GB)** | Wie viel ankam. |
| **Datenaufbewahrung (in Tagen)** | Wie lange sie aufbewahrt wird: der Durchschnitt, wenn ein Teil davon länger aufbewahrt wird als der Rest. Jeder Datensatz wird für die Tage abgerechnet, die er aufbewahrt wird. |
| **Gesamtkosten** | Was sie gekostet hat, in US-Dollar. |

Die Nutzung eines Tages erscheint, sobald der Tag vorbei ist, bis etwa 08:00 UTC am nächsten Tag. Filtern Sie nach **Produkt**, **Tag** oder **Dienst**, um zu finden, was gewachsen ist.

Um weniger zu senden, verwirft ein [Drop-Filter](/docs/telemetry/drop-filters-and-scrub-rules) die Protokolle und Spans, die Sie nie lesen, bevor sie gespeichert werden, und was er verwirft, wird nicht abgerechnet. Bevor Sie einen speichern, sagt sein Formular, wie viel der Telemetrie des letzten Tages er trifft und was er den Monitoren, Dashboards, SLOs und Sicherheitsereignissen wegnehmen würde, die dieselben Datensätze lesen: siehe [Was ein Filter wegnehmen würde](/docs/telemetry/drop-filters-and-scrub-rules#was-ein-filter-wegnehmen-würde).

## Vorausbezahltes Guthaben

SMS-, Telefon-, WhatsApp- und Telegram-Nachrichten werden aus dem Guthaben des Projekts bezahlt, OneUptime AI aus seinem KI-Guthaben. Sie laden beides im Voraus auf:

| Guthaben | Wo |
| --- | --- |
| SMS, Anrufe, WhatsApp und Telegram | **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle** |
| OneUptime AI | **Projekteinstellungen → KI → KI-Guthaben** |

:::steps
### Jetzt aufladen

Klicken Sie auf der Karte **Aktuelles Guthaben** der Seite auf **Guthaben aufladen**. Geben Sie einen Betrag von $20 bis $1,000 ein und klicken Sie auf **Guthaben aufladen**. Der Betrag wird der Karte des Projekts belastet.

### Oder automatisch aufladen lassen

Klicken Sie auf der Karte **Automatisches Aufladen** auf **Automatische Aufladung bearbeiten** und schalten Sie **Automatisches Aufladen aktivieren** ein. Anfangs ist es aus. Ist es eingeschaltet, lädt OneUptime $20 auf, sobald das Guthaben auf $10 fällt, oder die Beträge, die Sie wählen.
:::

Wenn ein Guthaben nicht ausreicht, wird die Nachricht nicht gesendet oder OneUptime AI hält an, und die Projektinhaber erhalten eine E-Mail. Siehe [Wenn eine Alarmierung nicht gesendet wird](/docs/on-call/escalation-rules#wenn-eine-alarmierung-nicht-gesendet-wird) und [Wenn das KI-Guthaben aufgebraucht ist](/docs/ai/ai-sre#wenn-das-ki-guthaben-aufgebraucht-ist).

## Wer was darf

| Um | Es braucht |
| --- | --- |
| Die Abrechnungsseiten lesen: Tarif, Rechnungen, Nutzung, Guthaben und Zahlungsmethoden | Projektinhaber, **Manage Billing**, **Abrechnungs-Administrator**, **Abrechnungs-Mitglied** oder **Abrechnungs-Betrachter** |
| Eine Rechnung herunterladen | Projektinhaber, Projektadministrator, **Manage Billing**, **Read Invoices**, **Abrechnungs-Administrator** oder **Abrechnungs-Mitglied** |
| Rechnungsadresse und Rechnungs-E-Mail ändern | Projektinhaber, **Manage Billing**, **Abrechnungs-Administrator** oder **Abrechnungs-Mitglied** |
| SMS, Anrufe, WhatsApp oder Telegram ein- oder ausschalten | Projektinhaber, **Manage Billing** oder **Abrechnungs-Administrator** |
| Eine Zahlungsmethode hinzufügen | Projektinhaber, **Manage Billing** oder **Create Payment Method** |
| Eine Rechnung bezahlen | Projektinhaber, **Manage Billing** oder **Edit Invoices** |
| Den Tarif ändern, ein Guthaben aufladen oder das automatische Aufladen ändern | Projektinhaber oder **Manage Billing** |

Eine Schaltfläche, die Sie nicht nutzen dürfen, erscheint gesperrt und sagt, wer darf. Siehe [Benutzer, Teams & Berechtigungen](/docs/permissions/index#teams) zu den Abrechnungsrollen.

## Einstellungen, die einen Tarif brauchen

In OneUptime Cloud brauchen diese Verwaltungseinstellungen einen Tarif. Eine Seite, deren Tarif Sie nicht haben, zeigt, was die Funktion tut und welchen Tarif sie braucht.

| Einstellung | Der Tarif, den sie braucht |
| --- | --- |
| Beschriftungen | Growth |
| API-Schlüssel | Growth |
| Eigene SMTP-Server und Twilio-Konten | Growth |
| Eigene LLM-Anbieter | Growth |
| MCP-Clients verbinden | Growth |
| Teams anlegen | Scale |
| SSO, OIDC und SCIM | Scale |
| Aufbewahrungs-Überschreibungen | Scale |
| Audit-Protokolle | Enterprise |

Auch die [Sitzungswiedergabe](/docs/telemetry/session-replay) und die [Produktanalyse](/docs/rum/product-analytics) brauchen den Growth-Tarif.

## Den Tarif kündigen

Um nicht mehr für Plätze zu bezahlen, wechseln Sie mit dem Projekt zum kostenlosen Tarif. Klicken Sie auf der Karte **Tarif kündigen** auf **Zum kostenlosen Tarif wechseln**: OneUptime sagt, was im kostenlosen Tarif nicht mehr funktioniert, und wechselt, wenn Sie erneut auf **Zum kostenlosen Tarif wechseln** klicken. Dafür brauchen Sie wie bei jedem Tarifwechsel einen Projektinhaber oder **Manage Billing** und eine Zahlungsmethode.

- **Nichts wird gelöscht.** Ihre Monitore, Vorfälle, Statusseiten und deren Verlauf bleiben erhalten. Funktionen, die der kostenlose Tarif nicht enthält, funktionieren nicht mehr und wieder, sobald Sie zu einem Tarif zurückwechseln, der sie enthält.
- **Die Nutzung wird weiter abgerechnet.** Pay-as-you-go läuft im kostenlosen Tarif weiter: die Telemetrie, die Ihre Dienste senden, und jeder Monitor, der kein manueller Monitor ist. Senden Sie keine Telemetrie mehr und löschen Sie die Monitore, die Sie nicht mehr brauchen, um auch diese Kosten zu beenden.
- **Fragen zu Ihrer Rechnung?** Klicken Sie auf derselben Karte auf **Support kontaktieren**, um an support@oneuptime.com zu schreiben.

Das Löschen des Projekts beendet jede Abrechnung und entfernt alles darin endgültig, die Telemetrie innerhalb eines Tages: siehe [Das Projekt löschen](/docs/configuration/project-settings#das-projekt-löschen). Ein über einen Wiederverkäufer gekauftes Projekt kündigen Sie beim Wiederverkäufer, ein über einen Cloud-Marketplace gekauftes auf dem Marketplace.

## Fehlerbehebung

:::details "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry"
Ein Projekt im Free-Tarif braucht eine Zahlungsmethode, bevor es aktive Monitore anlegt oder Telemetrie sendet, weil diese nutzungsbasiert abgerechnet werden. Fügen Sie eine unter [Zahlungsmethoden](#zahlungsmethoden) hinzu. Manuelle Monitore bleiben kostenlos.
:::

:::details Ein rotes Banner sagt, dass Rechnungen unbezahlt sind
Ein Projekt mit unbezahlten Rechnungen wird inaktiv und gelöscht, wenn sie unbezahlt bleiben. Öffnen Sie **Rechnungen** und klicken Sie bei jeder noch offenen Rechnung auf **Rechnung bezahlen**.
:::

:::details Ein rotes Banner sagt, dass der Kauf auf einem Marketplace beendet ist
Der Kauf im AWS Marketplace, Microsoft Marketplace oder Google Cloud Marketplace, der das Projekt bezahlt hat, wurde gekündigt. Das Projekt ist inaktiv: Nichts darin wird überwacht, und alles darin bleibt erhalten. Ein Projektinhaber oder jemand mit **Manage Billing** kann auf zwei Wegen damit weitermachen. Es funktioniert sofort wieder, und was es vorher genutzt hat, wird nicht noch einmal abgerechnet.

- **Mit Karte bezahlen.** Fügen Sie auf der Seite **Abrechnung** eine Zahlungsmethode hinzu, klicken Sie auf der Karte **Aktueller Tarif** auf **Mit Karte bezahlen**, wählen Sie einen Tarif und klicken Sie auf **Änderungen speichern**. Von da an wird der Tarif über die Karte abgerechnet.
- **OneUptime erneut kaufen**, und zwar auf einem dieser Marketplaces, und beim Einrichten des Kaufs dieses Projekt auswählen.
:::

:::details Tarif ändern öffnet Zahlungsmethode hinzufügen
Das Projekt hat noch keine Zahlungsmethode. Fügen Sie eine hinzu und ändern Sie dann den Tarif.
:::

:::details Der Telemetrie-Nutzungsverlauf ist leer
Die Nutzung wird pro Tag gezählt, und ein Tag erscheint, sobald er vorbei ist, bis etwa 08:00 UTC am nächsten Tag. Ein Projekt, das keine Telemetrie gesendet hat, hat keine Zeilen.
:::

## Nächste Schritte

:::cards
- [Projekteinstellungen](/docs/configuration/project-settings): Alles andere, was für das ganze Projekt gilt.
- [Personen einladen](/docs/permissions/inviting-people): Die Personen hinzufügen, für die Ihre Plätze da sind.
- [Datenaufbewahrung](/docs/telemetry/data-retention): Telemetrie so lange aufbewahren wie nötig, und nicht länger.
- [Drop-Filter & Scrub-Regeln](/docs/telemetry/drop-filters-and-scrub-rules): Nicht mehr für Telemetrie zahlen, die Sie nicht nutzen.
:::
