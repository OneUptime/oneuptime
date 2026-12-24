# Projekteinstellungen

Die Projekteinstellungen enthalten, was für das ganze Projekt gilt: seinen Namen, die Werkzeuge, mit denen es verbunden ist, seine Schlüssel, wie sich Personen anmelden, seine Abrechnung und seinen Prüfpfad. Das meiste richten Sie einmal ein und kommen selten zurück. Diese Seite ist eine Karte davon und behandelt die Einstellungen ohne eigene Seite: die Details des Projekts, Beschriftungen und das Löschen des Projekts.

:::cards
- [Eine Einstellung finden](#eine-einstellung-finden): Was jeder Abschnitt des Seitenmenüs enthält.
- [Die Details des Projekts](#die-details-des-projekts): Sein Name, seine ID und der Support-Zugriff.
- [Eindeutige Namen](#eindeutige-namen): Ob sich zwei Datensätze derselben Art einen Namen teilen dürfen.
- [Produkte](#produkte): Die Produkte, die dieses Projekt anzeigt, und die, die es ausblendet.
- [Beschriftungen](#beschriftungen): Markierungen für Ressourcen, Berechtigungen und Regeln.
- [Das Projekt löschen](#das-projekt-löschen): Was es erfordert und was mitgeht.
:::

## Projekteinstellungen öffnen

Gehen Sie zu **Produkte → Einstellungen → Projekteinstellungen**. Das Seitenmenü gruppiert die Seiten in Abschnitte, und nur **Grundlegend** ist anfangs geöffnet: Klicken Sie auf den Titel eines Abschnitts, um ihn zu öffnen. Ein Abschnitt öffnet sich von selbst auf jeder Seite darin.

```mermaid title="Was die Projekteinstellungen enthalten"
flowchart LR
    settings["Projekteinstellungen"] --> project["Das Projekt: Details,<br/>Beschriftungen, Importe"]
    settings --> connect["Was es verbindet:<br/>Chat, Telemetrie, KI"]
    settings --> access["Wer hineinkommt:<br/>Schlüssel, Domänen,<br/>Anmeldung"]
    settings --> records["Geld und Nachweise:<br/>Abrechnung,<br/>Audit-Protokolle"]
```

## Bevor Sie beginnen

- **Eine Rolle, die das Projekt ändern darf.** Projektinhaber und Projektadministratoren ändern die meisten dieser Einstellungen. Abrechnung, Benachrichtigungskanäle und das Löschen des Projekts erfordern mehr, wie jeder Abschnitt sagt.
- **In OneUptime Cloud, der Tarif, der eine Einstellung enthält.** Manche Einstellungen brauchen einen Tarif: siehe [Einstellungen, die einen Tarif brauchen](/docs/configuration/billing#einstellungen-die-einen-tarif-brauchen).

## Eine Einstellung finden

| Abschnitt | Seiten | Wo Sie mehr lesen |
| --- | --- | --- |
| **Grundlegend** | **Projekt**, **Produkte**, **Beschriftungen**, **Datenquellen verbinden**, **Mitglieder-Onboarding** | [Die Details des Projekts](#die-details-des-projekts), [Eindeutige Namen](#eindeutige-namen), [Produkte](#produkte), [Beschriftungen](#beschriftungen) |
| **Arbeitsbereich** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Benachrichtigungsregeln**, **Videoanrufe** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Videoanrufe](/docs/workspace-connections/video-calls) |
| **Telemetrie & APM** | **Ingestion-Schlüssel**, **Datenaufbewahrung**, **Datenschutz & Bereinigung**, **Nutzung** | [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys), [Datenaufbewahrung](/docs/telemetry/data-retention), [Drop-Filter & Scrub-Regeln](/docs/telemetry/drop-filters-and-scrub-rules), [Telemetrie-Nutzung](/docs/telemetry/usage) |
| **Benachrichtigungen** | **Benachrichtigungskanäle**, **Benachrichtigungsprotokolle**, **Mobile Apps** | [Benachrichtigungen](#benachrichtigungen) |
| **KI** | **KI-Funktionen**, **LLM-Anbieter**, **KI-Guthaben**, **MCP-Server**, **Externe MCP-Server**, **KI-Ergebnisse**, **KI-Aktivität** | [LLM-Anbieter](/docs/ai/llm-provider), [Externe MCP-Server](/docs/ai/external-mcp-servers), [MCP-Server](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#kostenkontrollen) |
| **Erweitert** | **Domänen**, **API-Schlüssel**, **Import aus anderem Tool** | [Eigene Domains](/docs/status-pages/branding-and-domains#eigene-domains), [API-Schlüssel](/docs/permissions/index#api-schlüssel), [Wechsel von Opsgenie](/docs/moving-to-oneuptime/opsgenie) und die anderen Umzugsanleitungen |
| **Abrechnung und Rechnungen** | **Abrechnung**, **Rechnungen** | [Abrechnung & Nutzung](/docs/configuration/billing) |
| **Sicherheit** | **SSO**, **SCIM**, **Audit-Protokolle** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Audit-Protokolle](/docs/configuration/audit-logs), [Audit-Protokoll-Export](/docs/configuration/audit-log-export) |
| **Gefahrenzone** | **Projekt löschen** | [Das Projekt löschen](#das-projekt-löschen) |

**Abrechnung und Rechnungen** und **KI-Guthaben** gibt es nur in OneUptime Cloud: Eine selbst gehostete Installation hat keine Abrechnung.

## Die Details des Projekts

**Projekteinstellungen → Grundlegend → Projekt** enthält die Karten des Projekts: **Projektdetails**, **Eindeutige Namen** und, in OneUptime Cloud, **Kundensupport-Zugriff**.

**Projektdetails** zeigt den Namen des Projekts und seine ID:

- **Projektname**: Klicken Sie auf **Projekt bearbeiten**, um das Projekt umzubenennen. Ein Name hat mindestens 2 Zeichen. Umbenennen erfordert einen Projektinhaber oder die Berechtigung, das Projekt zu bearbeiten oder die Abrechnung zu verwalten.
- **Projekt-ID**: Kopieren Sie sie für die API, die CLI und Terraform, oder wenn Sie dem Support schreiben.
- **Datenresidenz**: in OneUptime Cloud, wo die Daten Ihres Projekts liegen sollen, wenn OneUptime das erfasst hat. Nur OneUptime setzt sie.

**Kundensupport-Zugriff** entscheidet in OneUptime Cloud, ob das Support-Team von OneUptime das Projekt öffnen darf. Schalten Sie **OneUptime-Support Zugriff auf dieses Projekt gewähren** ein, wenn Sie Hilfe möchten: OneUptime fragt vorher, weil der Support dann alles im Projekt sehen und ändern kann, und Sie klicken auf **Support hereinlassen**. Schalten Sie es aus, sobald er fertig ist: Das wird sofort gespeichert. Projektinhaber und Projektadministratoren ändern es.

## Eindeutige Namen

**Eindeutige Namen**, unter **Projekteinstellungen → Grundlegend → Projekt**, entscheidet, ob sich zwei Datensätze derselben Art im Projekt einen Namen teilen dürfen. Solange **Eindeutige Namen verlangen** eingeschaltet ist, lehnt OneUptime einen Namen ab, den schon ein anderer Datensatz derselben Art hat, ob er hier eingegeben, über die API gesendet oder in Terraform gesetzt wird, und unabhängig von Groß- und Kleinschreibung und Leerzeichen: `API Health Check` und `api health check` sind ein Name. Der Schalter speichert, sobald Sie ihn umlegen. Projektinhaber und Projektadministratoren ändern ihn.

In einem neuen Projekt ist er eingeschaltet. Ein Projekt, das es schon vorher gab, behält ihn ausgeschaltet, weil sich die API-Clients und Terraform-Konfigurationen des Projekts auf Namen verlassen können, die sich wiederholen: Schalten Sie ihn ein, wenn Sie so weit sind.

Unter dem Schalter listet die Karte jeden Namen auf, den das Projekt schon mehr als einmal hat, Art für Art, mit einem Link zu jedem Datensatz und dem Tag, an dem er angelegt wurde. Ein OpenStack-Budget wird auf der Seite **Ausgaben** seiner Cloud geöffnet, eine Arbeitsbereich-Zusammenfassung auf der Registerkarte **Zusammenfassung** ihrer Slack-, Microsoft-Teams-, Mattermost- oder Matrix-Seite. KI-Agenten haben im Dashboard keine Seite, daher nennt die Karte sie ohne Link und sagt das dazu. Den Schalter einzuschalten lehnt nichts ab, was es schon gibt: Diese Datensätze funktionieren weiter, bis jemand sie umbenennt, und nur ein neuer Datensatz oder eine Umbenennung braucht einen eigenen Namen. Einen Datensatz erneut mit seinem eigenen Namen zu speichern, in welcher Schreibweise auch immer, ist keine Umbenennung.

Auch die eigene Liste jeder Art markiert diese Datensätze, mit **Gleicher Name wie ein anderer Datensatz vom Typ Monitor** (oder Vorlage, Schlüssel und so weiter) und dem Tag, an dem jeder angelegt wurde, und sagt über der Liste, wie viele es sind. Eine Liste markiert nur die Datensätze, die Sie öffnen können.

Was der Schalter auch sagt, ein Formular warnt, während Sie einen Namen eingeben, den schon ein anderer Datensatz seiner Art hat, und verlinkt diesen Datensatz. Solange der Schalter eingeschaltet ist, sagt die Warnung auch, dass das Speichern abgelehnt würde.

Der Schalter gilt für die Arten, die Sie benennen und nach Namen auswählen: Monitore, Monitor-Gruppen, Sonden, SLOs, die Vorlagen für Vorfälle, Warnungen, Wartungen und Statusseiten, API-Schlüssel, Ingestion-Schlüssel, benutzerdefinierte Rollen, LLM-Anbieter, Pipelines, Budgets und Verbindungen. Ereignisse und Aufzeichnungen wiederholen ihre Namen bewusst und bleiben außen vor: Vorfälle, Warnungen, Episoden, Wartungsereignisse und Ankündigungen auf Statusseiten, ebenso das, was OneUptime entdeckt, etwa Hosts und Pods. Teams, Beschriftungen, Bereitschaftsrichtlinien, Bereitschaftspläne, Statusseiten, Workflows und einige andere Arten haben in jedem Projekt einen eigenen Namen, was der Schalter auch sagt.

Wenn OneUptime einen Datensatz für Sie benennt, etwa einen Monitor aus einer Empfehlung oder einen importierten, und der Name vergeben ist, hängt es eine Zahl an, statt ihn abzulehnen: `API Health Check 2`.

## Produkte

**Projekteinstellungen → Grundlegend → Produkte** wählt die Produkte aus, die dieses Projekt im Menü **Produkte**, auf der Startseite und in der Liste der Suche anzeigt. Jedes Produkt hat einen Schalter, der beim Umlegen speichert: eingeschaltet zeigt das Produkt an. Benutzer, Teams und Projekteinstellungen werden immer angezeigt, und **Alle Produkte anzeigen** zeigt wieder alle an.

Ein ausgeblendetes Produkt ist nicht ausgeschaltet. Es wandert unter **Weitere Produkte**, die letzte Zeile des Menüs **Produkte**: Die Suche findet es weiterhin, seine Seiten und seine API funktionieren, und seine Daten kommen weiter an. Wer es fixiert hat, behält seine Fixierung.

Auf einem selbst gehosteten Server kann ein Master-Administrator ein Produkt außerdem für alle Projekte ausschalten, im Admin Dashboard unter **Einstellungen → Produkte** (siehe [Nur betreiben, was Sie brauchen](/docs/installation/docker-compose#nur-betreiben-was-sie-brauchen)). Ein solches Produkt hat hier keinen Schalter: Es zeigt **Auf diesem Server ausgeschaltet** an und nennt, wer es einschalten kann.

Jedes Produkt wird angezeigt, bis jemand es hier ausblendet. Von selbst wird kein Produkt ausgeblendet: Wofür das Projekt laut einem Projektinhaber oder Projektadministrator auf der Startseite da ist, richtet dort nur die ersten Schritte ein, und ein Produkt, das noch nicht eingerichtet ist, bleibt an seinem Platz im Menü.

Jedes Produkt sagt, was es für dieses Projekt ist: **In Verwendung**, **Nicht eingerichtet** oder, in OneUptime Cloud, den Tarif, den es braucht. Sobald ein ausgeblendetes Produkt Daten empfängt, sagt die Startseite es den Projektinhabern und Projektadministratoren und bietet **Anzeigen** oder **Ausgeblendet lassen** an.

Projektinhaber, Projektadministratoren und alle, die das Projekt bearbeiten dürfen, ändern sie; alle anderen im Projekt können sie sehen.

Unter **Monitore** fügt der Schalter **Monitor-Gruppen** Monitor-Gruppen zum Monitore-Menü hinzu. In einem neuen Projekt ist er aus, er speichert beim Umlegen, und das Ausschalten löscht keine Gruppe. Das Ändern erfordert die Rolle Projektinhaber oder eine benutzerdefinierte Rolle mit der Berechtigung Edit Project oder Manage Billing. Siehe [Monitor-Gruppen](/docs/monitor/monitor-groups).

## Beschriftungen

Beschriftungen sind Markierungen, die Sie an Monitore, Vorfälle, Statusseiten und andere Ressourcen hängen. Sie filtern und gruppieren Listen, und sie begrenzen, wie weit die Berechtigungen eines Teams und die Regeln des Projekts reichen.

:::steps
### Beschriftungen öffnen

Gehen Sie zu **Projekteinstellungen → Grundlegend → Beschriftungen**.

### Eine Beschriftung anlegen

Klicken Sie auf **Beschriftung erstellen**. Geben Sie ihr einen **Name** und, wenn Sie möchten, eine **Beschreibung**. **Beschriftungsfarbe** ist schon gewählt, eine Farbe, die noch keine Beschriftung auf der Seite nutzt: Wählen Sie eine andere, wenn Sie möchten. Klicken Sie zum Speichern auf **Beschriftung erstellen**.
:::

In OneUptime Cloud erfordern das Anlegen und Ändern von Beschriftungen den Growth-Tarif. Siehe [Beschriftungen](/docs/permissions/index#labels) dazu, wie Beschriftungen Berechtigungen begrenzen, und [Beschriftungs- und Eigentümerregeln](/docs/configuration/label-and-owner-rules), um Ressourcen beim Anlegen zu beschriften.

In einer Liste werden die Beschriftungen eines Datensatzes untereinander angezeigt; sind es mehr als vier, erscheinen die ersten drei mit einem Link zu den übrigen. Wo immer Beschriftungen aufgelistet werden (in Listen, auf der Seite eines Datensatzes und in jeder Beschriftungsauswahl), stehen sie in natürlicher Reihenfolge: Beschriftungen, deren Namen mit einer Zahl beginnen, kommen zuerst, in der Reihenfolge dieser Zahl (`2. Team` vor `10. Owner`), danach die übrigen alphabetisch, unabhängig von Groß- und Kleinschreibung. Um die Reihenfolge Ihrer Beschriftungen festzulegen, beginnen Sie ihre Namen mit einer Zahl, etwa `1. Category` und `2. Subcategory`.

### Eine Beschriftung archivieren

Um eine Beschriftung außer Dienst zu stellen, archivieren Sie sie über das Menü **⋯** ihrer Zeile, statt sie zu löschen. Alles, was die Beschriftung hat, behält sie, und Sie können weiterhin danach filtern, aber niemand kann sie erneut zu etwas hinzufügen: Jede Beschriftungsauswahl lässt sie weg, und die API, Terraform und MCP lehnen sie ab. Der Dialog listet die Regeln und Berechtigungen auf, die so eingerichtet sind, dass sie die Beschriftung verwenden; sie verwenden sie weiter, bis Sie sie ändern. Archivierte Beschriftungen werden getrennt aufgeführt, im eingeklappten Abschnitt **Archivierte Beschriftungen**, wo **Aus dem Archiv holen** eine wiederherstellt. **Löschen** listet zuerst alles auf, wovon die Beschriftung entfernt würde, und bietet **Stattdessen archivieren** an.

**Verwendet von**, im Menü der Zeile einer Beschriftung, zählt die Datensätze jeder Art, die die Beschriftung tragen, und öffnet sie seitenweise. Datensätze, die Sie nicht öffnen dürfen, werden gezählt, aber nicht genannt.

Eine Beschriftung, die noch aus der Zeit, bevor Namen verschieden sein mussten, denselben Namen wie eine andere Beschriftung hat, wird mit **Gleicher Name wie eine andere Beschriftung** markiert, und die Liste zeigt, wie viele es sind: Vergleichen Sie mit **Verwendet von**, wo jede verwendet wird, und benennen Sie dann eine davon über **Umbenennen** in ihrer Zeile um.

## Benachrichtigungen

**Projekteinstellungen → Benachrichtigungen** enthält, wie das Projekt Benachrichtigungen sendet:

- **Benachrichtigungskanäle**: Die Karte **Benachrichtigungskanäle** schaltet SMS, Telefonanrufe, WhatsApp und Telegram für das Projekt ein oder aus. Alle vier sind anfangs aus. Ein Projektinhaber, ein **Abrechnungs-Administrator** oder jemand mit **Manage Billing** schaltet sie. Die Seite enthält auch, eingeklappt unter **Weitere Einstellungen**, wie Mitglieder standardmäßig alarmiert werden, unter **Standardablauf für neue Mitglieder** und **Telefon für Personen im Bereitschaftsdienst** (siehe [Der Standardablauf](/docs/notifications/on-call-rules#der-standardablauf)), ob Bereitschaftsanrufe die Mailbox von einer Person unterscheiden, unter **Mailbox bei Bereitschaftsanrufen** (siehe [Mailbox bei Bereitschaftsanrufen](/docs/self-hosted/twilio-integration#mailbox-bei-bereitschaftsanrufen)), was Bereitschaftsanrufe anstelle des Titels sagen, unter **Nachricht für Anrufe** (siehe [Was ein Anruf sagt](/docs/notifications/on-call-rules#was-ein-anruf-sagt)), die eigenen Mailserver des Projekts unter **Benutzerdefinierte SMTP-Konfigurationen** (siehe [SMTP](/docs/emails/smtp)) und sein eigenes Twilio-Konto (siehe [Twilio-Integration](/docs/self-hosted/twilio-integration)). In OneUptime Cloud enthält sie das Guthaben, aus dem diese Nachrichten bezahlt werden: siehe [Vorausbezahltes Guthaben](/docs/configuration/billing#vorausbezahltes-guthaben).
- **Benachrichtigungsprotokolle**: jede Benachrichtigung, die das Projekt gesendet hat, mit einem Tab pro Kanal: **E-Mail**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Anruf**, **Push** und **Arbeitsbereich**. Der Tab **Webhook** hält jede Adresse nur mit Schema und Host fest: Der Rest ist das Geheimnis des Webhooks. Was jeder Status bedeutet: [Benachrichtigungsprotokolle](/docs/notifications/notification-logs).
- **Mobile Apps**: wo Sie die Apps für iOS und Android bekommen. Siehe [Apps – Übersicht](/docs/mobile-desktop-apps/index).

## Das Projekt löschen

Das Löschen eines Projekts löscht alles darin, für jedes Mitglied: seine Monitore, Vorfälle, Statusseiten und Bereitschaftseinrichtung sofort, seine Telemetrie innerhalb eines Tages. Nichts bringt es zurück.

:::steps
### Die Gefahrenzone öffnen

Gehen Sie zu **Projekteinstellungen → Gefahrenzone → Projekt löschen**.

### Auf Projekt löschen klicken

Klicken Sie auf **Projekt löschen**. Ein Dialog bittet um Bestätigung.

### Den Namen des Projekts eingeben

Geben Sie den Namen genau so ein, wie er ist. **Projekt löschen** bleibt gesperrt, bis Sie das tun. In OneUptime Cloud fragt der Dialog auch, warum Sie gehen: Die Antwort ist freiwillig.

### Bestätigen

Klicken Sie auf **Projekt löschen**. OneUptime löscht das Projekt und nimmt Sie heraus.
:::

> [!CAUTION]
> Das Löschen des Projekts lässt sich nicht rückgängig machen. Es erfordert einen Projektinhaber oder die Berechtigung, das Projekt zu löschen.

In OneUptime Cloud kündigen Sie den Tarif eines Projekts, indem Sie es löschen: Die Abrechnung endet, wenn das Projekt gelöscht ist. Ein Projekt, das über einen Cloud-Marketplace abgerechnet wird, erhält eine letzte Belastung für seine Nutzung, und sein Kauf auf dem Marketplace bleibt aktiv, bis Sie ihn dort kündigen.

## Fehlerbehebung

:::details Ein Abschnitt des Seitenmenüs scheint zu fehlen
Jeder Abschnitt außer **Grundlegend** ist anfangs eingeklappt. Klicken Sie auf den Titel des Abschnitts, um ihn zu öffnen. Auf einer selbst gehosteten Installation gibt es keinen Abschnitt **Abrechnung und Rechnungen** und keine Seite **KI-Guthaben**.
:::

:::details Projekt bearbeiten ist gesperrt
Umbenennen erfordert einen Projektinhaber oder die Berechtigung, das Projekt zu bearbeiten oder die Abrechnung zu verwalten. Die gesperrte Schaltfläche nennt die Berechtigung, die Sie brauchen.
:::

:::details Projekt löschen bleibt im Dialog gesperrt
Geben Sie den Namen des Projekts genau so ein, wie der Dialog ihn zeigt: Groß- und Kleinschreibung zählt.
:::

:::details Ein Name wird abgelehnt, weil das Projekt eindeutige Namen verlangt
Ein anderer Datensatz derselben Art hat den Namen, unabhängig von Groß- und Kleinschreibung und Leerzeichen. Wählen Sie einen anderen Namen, oder benennen Sie zuerst den anderen Datensatz um: **Eindeutige Namen**, unter **Projekteinstellungen → Grundlegend → Projekt**, listet die Namen auf, die das Projekt mehr als einmal hat, mit einem Link zu jedem Datensatz. Hat nur ein archivierter Datensatz den Namen, holen Sie ihn aus dem Archiv oder wählen Sie einen anderen Namen.
:::

## Nächste Schritte

:::cards
- [Personen einladen](/docs/permissions/inviting-people): Ihr Team ins Projekt holen.
- [Abrechnung & Nutzung](/docs/configuration/billing): Ihr Tarif, Zahlungsmethoden, Rechnungen und Nutzung.
- [Audit-Protokolle](/docs/configuration/audit-logs): Sehen, wer was im Projekt geändert hat.
- [SSO](/docs/identity/sso): Personen mit Ihrem Identitätsanbieter anmelden lassen.
:::
