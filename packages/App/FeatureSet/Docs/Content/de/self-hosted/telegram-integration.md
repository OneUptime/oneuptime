# Telegram-Integration

Verbinden Sie einen [Telegram](https://telegram.org)-Bot mit Ihrem selbst gehosteten OneUptime-Server, damit Bereitschaftskräfte Warnungen, Vorfälle und Statusupdates direkt in Telegram erhalten. Die Einrichtung dauert etwa eine Minute mit [@BotFather](https://t.me/BotFather) und funktioniert sofort hinter einem VPN oder einer Firewall – ohne eingehenden Port und ohne `curl`-Befehl.

:::cards
- [Ihren Bot verbinden](#ihren-bot-verbinden): Erstellen Sie einen Bot mit `@BotFather` und verbinden Sie ihn in einem Schritt.
- [Testnachricht senden](#testnachricht-senden): Bestätigen Sie, dass Ihr Bot Nachrichten in einen Telegram-Chat zustellen kann.
- [Telegram für Projekte aktivieren](#telegram-für-projekte-aktivieren): Aktivieren Sie Telegram pro Projekt und verknüpfen Sie Konten.
- [Polling vs. Webhook](#polling-vs-webhook): Wie OneUptime `/start`-Bestätigungsnachrichten empfängt.
- [Fehlerbehebung](#fehlerbehebung): Häufige Telegram-Fehler und wie Sie sie beheben.
:::

## So funktioniert es

```mermaid title="Verknüpfen und Alarmieren über Ihren Telegram-Bot"
flowchart TB
    responder["Bereitschaft sendet<br/>/start-Code"] --> telegram["Telegram Bot API"]
    telegram -->|"Polling oder Webhook"| oneuptime["OneUptime"]
    oneuptime -->|"Ausgehendes HTTPS"| alert["Warnung im Chat der<br/>Bereitschaft"]
```

Das Senden von Warnungen nutzt immer ausgehendes HTTPS von OneUptime zu `api.telegram.org`. Um ein persönliches Telegram-Konto zu verknüpfen, sendet jede Person `/start <code>` an Ihren Bot, damit OneUptime die Chat-ID erfassen kann. Standardmäßig ruft OneUptime diese Nachrichten per ausgehendem HTTPS ab (**Poll Telegram for Messages**), sodass Ihr Server nicht aus dem Internet erreichbar sein muss.

## Ihren Bot verbinden

:::steps
### Einen Bot in Telegram erstellen

Öffnen Sie Telegram, starten Sie einen Chat mit [@BotFather](https://t.me/BotFather) und senden Sie `/newbot`. Folgen Sie den Schritten, um einen Anzeigenamen und einen Benutzernamen zu wählen, der auf `bot` endet (zum Beispiel `OneUptimeAlertsBot`). Kopieren Sie das Bot-Token von BotFather, etwa `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Das Token in OneUptime einfügen

Öffnen Sie im Admin Dashboard **Einstellungen → Telegram**, fügen Sie das Token in **Bot Token** ein und klicken Sie auf **Connect Bot**.

OneUptime prüft das Token bei Telegram, trägt den Benutzernamen Ihres Bots automatisch ein und schaltet **Poll Telegram for Messages** ein.
:::

Wenn Ihr Server beim Speichern `api.telegram.org` nicht erreichen kann, klicken Sie unter dem Token-Feld auf **Enter bot username manually**, um **Bot Token** und **Bot Username** direkt zu speichern.

## Testnachricht senden

:::steps
### Einen Chat mit Ihrem Bot starten

Öffnen Sie Ihren Bot in Telegram (klicken Sie oben in der Karte **Telegram Bot** auf den `@username`-Link) und senden Sie `/start`. Telegram erlaubt Bots nur dann Nachrichten an Personen zu senden, wenn diese zuerst einen Chat mit dem Bot gestartet haben.

### Ihre Chat-ID herausfinden

Senden Sie eine beliebige Nachricht an [@userinfobot](https://t.me/userinfobot) in Telegram, um Ihre numerische Chat-ID zu erhalten.

### Den Test senden

Geben Sie diese Chat-ID unter **Send Test Message** ein und klicken Sie auf **Send Test Message**. Prüfen Sie, ob die Testnachricht in Telegram ankommt.
:::

## Telegram für Projekte aktivieren

:::steps
### Telegram in jedem Projekt einschalten

Telegram ist in jedem neuen Projekt zunächst ausgeschaltet. Ein Projektinhaber, ein **Abrechnungs-Administrator** oder jemand mit **Manage Billing** schaltet **Telegram** unter **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle** ein. Ein Projektadministrator kann diesen Schalter nicht ändern.

### Teammitglieder verknüpfen ihre Konten

Teammitglieder öffnen **Benutzereinstellungen → Benachrichtigungsmethoden → Telegram** und klicken auf **Add Telegram Account**. Der Dialog **Verify Telegram Account** öffnet sich sofort, sodass sie den QR-Code scannen, auf **Open in Telegram** klicken oder den `/start`-Befehl kopieren können, und anschließend auf **I've sent the message — check** klicken.

### Ereignisse und Bereitschaftsregeln wählen

Mit der Bestätigung werden sofort Standard-Bereitschaftsregeln für das Konto erstellt. Unter **Benutzereinstellungen → Benachrichtigungseinstellungen** wählen Personen die gewünschten Updates aus und passen unter **Benutzereinstellungen → Wie ich erreichbar bin** ihre Eskalationsreihenfolge an.
:::

## Polling vs. Webhook

Nutzer verknüpfen ihr Telegram-Konto, indem sie `/start <code>` an Ihren Bot senden. OneUptime kann diese Nachrichten auf zwei Wegen empfangen:

| Modus | Am besten geeignet für | Eingehender Zugriff erforderlich |
| --- | --- | --- |
| **Poll Telegram for Messages** (Standard) | Fast jede Installation, auch hinter einem VPN oder einer Firewall | Keiner (nur ausgehendes HTTPS) |
| **Webhook** (optional) | Öffentlich per HTTPS erreichbare Server, die Push-Zustellung bevorzugen | `POST /api/notification/telegram/webhook` über HTTPS |

### Polling (empfohlen)

**Connect Bot** aktiviert **Poll Telegram for Messages** automatisch. OneUptime ruft alle paar Sekunden neue `/start`-Nachrichten über ausgehendes HTTPS bei Telegram ab – ohne Webhook-Secret und ohne eingehende Firewall-Regel. War zuvor ein Webhook für den Bot registriert, entfernt OneUptime ihn automatisch, da Telegram Updates entweder an einen Webhook oder an `getUpdates` liefert, niemals an beide.

### Webhook (optional)

Wenn Ihr Server öffentlich über HTTPS erreichbar ist und Telegram `/start`-Nachrichten direkt an OneUptime senden soll:

:::steps
### More settings öffnen

Klappen Sie unter **Admin Dashboard → Einstellungen → Telegram** ganz unten **More settings** auf.

### Polling ausschalten

Schalten Sie **Poll Telegram for Messages** aus.

### Den Webhook mit einem Klick registrieren

Klicken Sie auf **Register Webhook**. OneUptime erzeugt ein starkes 43-stelliges Secret-Token, speichert es und ruft automatisch Telegrams `setWebhook`-API für `POST /api/notification/telegram/webhook` auf.
:::

Im selben Bereich können Sie auf **Check Status** klicken, um die aktuell bei Telegram registrierte URL, ausstehende Updates und den letzten Zustellungsfehler zu prüfen, auf **Rotate Secret** klicken, um ein neues `X-Telegram-Bot-Api-Secret-Token`-Secret zu erzeugen und Telegram zu aktualisieren, oder **Show manual curl command** aufklappen, wenn Sie den Webhook über eine eigene Reverse-Proxy-URL registrieren.

Telegram sendet Webhook-Anfragen aus `149.154.160.0/20` und `91.108.4.0/22`, sodass Firewalls eingehenden Datenverkehr auf diese Bereiche beschränken können. Siehe [Hinter einem VPN oder einer Firewall](/docs/self-hosted/behind-a-firewall#telegram).

## Fehlerbehebung

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram verhindert, dass ein Bot einer Person schreibt, bevor diese einen Chat mit dem Bot gestartet hat. Öffnen Sie Ihren Bot in Telegram, senden Sie `/start` und klicken Sie erneut auf **Send Test Message**.
:::

:::details "Telegram did not accept this bot token" oder "Unauthorized"
Prüfen Sie, ob Sie das vollständige Token von `@BotFather` (`digits:characters`) ohne Leerzeichen oder Zusatztext kopiert haben. Falls das Token bei `@BotFather` widerrufen wurde, klicken Sie auf **Edit Bot** und speichern Sie das aktuelle Token.
:::

:::details Teammitglieder können kein Telegram-Konto in einem Projekt hinzufügen
Telegram ist in jedem Projekt zunächst ausgeschaltet. Bitten Sie einen Projektinhaber, einen **Abrechnungs-Administrator** oder jemanden mit **Manage Billing**, **Telegram** unter **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle** einzuschalten.
:::

:::details Die Kontobestätigung bleibt bei „Still waiting“ stehen
Klappen Sie unter **Admin Dashboard → Einstellungen → Telegram** den Bereich **More settings** auf. Ist **Poll Telegram for Messages** eingeschaltet, prüfen Sie, ob der Server `api.telegram.org` über HTTPS erreichen kann. Wenn Sie einen Webhook nutzen, klicken Sie auf **Check Status**, um sicherzustellen, dass Telegram Ihren HTTPS-Endpunkt ohne Zertifikats- oder Firewallfehler erreicht.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram stellt Webhooks ausschließlich an öffentliche HTTPS-Endpunkte mit vertrauenswürdigem TLS-Zertifikat zu. Lassen Sie **Poll Telegram for Messages** eingeschaltet, wenn Ihr OneUptime-Server über einfaches HTTP oder in einem privaten Netzwerk läuft.
:::

## Nächste Schritte

:::cards
- [Benachrichtigungsmethoden](/docs/notifications/notification-methods): Wie Bereitschaftskräfte ihre Telegram-Konten verknüpfen und bestätigen.
- [Hinter einem VPN oder einer Firewall](/docs/self-hosted/behind-a-firewall#telegram): OneUptime vom öffentlichen Internet getrennt halten und trotzdem Telegram-Warnungen nutzen.
- [Telegram-Workflow-Schritt](/docs/integrations/telegram): Warnungs- und Vorfallupdates per Workflow in Telegram-Gruppen oder -Kanäle posten.
- [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics): Zustellraten und Fehler bei Telegram messen.
:::
