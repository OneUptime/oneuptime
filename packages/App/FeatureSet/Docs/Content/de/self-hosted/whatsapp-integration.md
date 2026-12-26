# WhatsApp-Integration

Verbinden Sie Ihr [Meta WhatsApp Business Platform](https://business.facebook.com/)-Konto mit Ihrem selbst gehosteten OneUptime-Server, damit Bereitschaftskräfte Warnungen, Vorfälle und Bestätigungscodes über WhatsApp erhalten. Zum Senden von Warnungen sind nur zwei Angaben nötig — ein dauerhaftes **Access Token** und Ihre numerische **Phone Number ID** — über ausgehendes HTTPS ohne eingehenden Port.

:::cards
- [Meta WhatsApp verbinden](#meta-whatsapp-verbinden): System-User-Token erstellen und Zugangsdaten in einem Schritt prüfen.
- [Nachrichtenvorlagen genehmigen](#nachrichtenvorlagen-genehmigen): Mit den zwei wichtigsten Vorlagen starten und den Genehmigungsstatus live prüfen.
- [Testnachricht senden](#testnachricht-senden): Zustellung mit `oneuptime_test_notification` bestätigen.
- [WhatsApp für Projekte aktivieren](#whatsapp-für-projekte-aktivieren): WhatsApp pro Projekt einschalten, damit Teammitglieder ihre Nummern bestätigen können.
- [Zustellstatus-Webhooks (optional)](#zustellstatus-webhooks-optional): Delivered-, Read- und Failed-Rückmeldungen von Meta verfolgen.
- [Fehlerbehebung](#fehlerbehebung): Häufige Meta-WhatsApp-Fehler und wie Sie sie beheben.
:::

## So funktioniert es

```mermaid title="Versand von Warnungen und optionalen Zustellmeldungen über Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Ausgehendes HTTPS<br/>(Vorlagennachricht)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp der Einsatzkraft"]
    meta -.->|"Optionaler signierter Webhook<br/>(Delivered / Read / Failed)"| oneuptime
```

Jede ausgehende Warnung und jeder Bestätigungscode wird über ausgehendes HTTPS von OneUptime an `graph.facebook.com` gesendet. Meta verlangt für jede geschäftlich initiierte WhatsApp-Nachricht eine genehmigte Vorlage. Zustellstatus-Webhooks sind optional: Ohne sie werden Warnungen normal versendet; mit ihnen speichert OneUptime `Delivered`, `Read` und `Failed` in den WhatsApp-Protokollen und Bereitschaftszeitleisten.

## Meta WhatsApp verbinden

:::steps
### System-User-Token im Meta Business Manager erstellen

Melden Sie sich im [Meta Business Manager](https://business.facebook.com/) an, öffnen Sie **Business Settings → Accounts → WhatsApp Accounts** und wählen Sie das Konto Ihrer freigegebenen Absendernummer. Erstellen Sie unter **Business Settings → Users → System Users** einen **Admin**-Systembenutzer, weisen Sie ihn dem WhatsApp Business Account zu und erzeugen Sie ein dauerhaftes Token mit den Berechtigungen `whatsapp_business_messaging` und `whatsapp_business_management`.

### Access Token und Phone Number ID kopieren

Kopieren Sie das dauerhafte **Access Token** und die numerische **Phone Number ID** Ihrer Absendernummer aus dem Meta WhatsApp Manager. Achten Sie darauf, die numerische **Phone Number ID** und nicht die formatierte Telefonnummer zu kopieren.

### Im Admin-Dashboard verbinden

Öffnen Sie im Admin-Dashboard **Einstellungen → WhatsApp**, fügen Sie **Access Token** und **Phone Number ID** ein und klicken Sie auf **Connect WhatsApp**.

OneUptime prüft beide Angaben live gegen die Meta Graph API, bevor sie gespeichert werden. Wenn Ihr Server `graph.facebook.com` beim Speichern nicht erreichen kann, klicken Sie unter **Connect WhatsApp** auf **Save credentials without verifying**.
:::

## Nachrichtenvorlagen genehmigen

Meta blockiert jede WhatsApp-Vorlagennachricht, bis eine Vorlage mit exakt passendem Namen, Sprache (`en`) und Variablen im [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) genehmigt wurde.

Beginnen Sie mit diesen zwei grundlegenden Vorlagen:

| Vorlagenname | Kategorie | Verwendet für |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** unter **Admin-Dashboard → Einstellungen → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-stellige Bestätigungscodes beim Hinzufügen einer WhatsApp-Nummer |

Unter **Admin-Dashboard → Einstellungen → WhatsApp** stehen beide grundlegenden Vorlagen in der Karte **Message Templates** mit Ein-Klick-Kopierbuttons für Name und Text bereit. Klicken Sie auf **Browse All Templates**, um alle erforderlichen Bereitschafts- und Eigentümervorlagen zu durchsuchen und zu kopieren.

### Genehmigungsstatus live prüfen

Klappen Sie **More settings** auf, klicken Sie auf **Edit Meta IDs** und speichern Sie Ihre numerische **Business Account ID** (WABA ID) aus **Business Settings → Business Info** (oder **Business Settings → WhatsApp Accounts → Settings**). Klicken Sie anschließend in **Message Templates** auf **Check Approval Status**, um Approved-, Pending-, Missing- und Rejected-Zahlen direkt von der Meta Graph API abzurufen.

## Testnachricht senden

:::steps
### Prüfen, ob die Testvorlage genehmigt ist

Vergewissern Sie sich, dass `oneuptime_test_notification` im Meta WhatsApp Manager genehmigt ist.

### Test senden

Geben Sie unter **Send Test Message** eine Empfängernummer im vollständigen internationalen E.164-Format ein (z. B. `+11234567890`) und klicken Sie auf **Send Test Message**. Prüfen Sie, ob die Nachricht in WhatsApp ankommt.
:::

## WhatsApp für Projekte aktivieren

:::steps
### WhatsApp in jedem Projekt einschalten

WhatsApp ist in jedem neuen Projekt zunächst ausgeschaltet. Ein Projektinhaber, ein **Billing Admin** oder jemand mit **Manage Billing** schaltet **WhatsApp** unter **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle** ein. Ein Projektadministrator kann diesen Schalter nicht umlegen.

### Einsatzkräfte fügen ihre Nummern hinzu und bestätigen sie

Teammitglieder öffnen **Benutzereinstellungen → Benachrichtigungsmethoden → WhatsApp**, klicken auf **Add WhatsApp Number** und geben den 6-stelligen Bestätigungscode ein, der über `oneuptime_verification_code` gesendet wird.

### Ereignisse und Bereitschaftsregeln wählen

Durch die Bestätigung werden sofort Standard-Bereitschaftsregeln angelegt. Einsatzkräfte wählen unter **Benutzereinstellungen → Benachrichtigungseinstellungen** aus, welche Updates per WhatsApp ankommen, und passen unter **Benutzereinstellungen → Wie ich erreichbar bin** ihre Eskalationskette an.
:::

## Zustellstatus-Webhooks (optional)

Warnungen und Bestätigungscodes funktionieren ohne Webhooks. Wenn Ihr Server über öffentliches HTTPS erreichbar ist und Meta `Delivered`-, `Read`- und `Failed`-Updates an OneUptime melden soll:

:::steps
### Verify Token erzeugen und App Secret speichern

Klappen Sie unter **Admin-Dashboard → Einstellungen → WhatsApp** ganz unten **More settings** auf. Klicken Sie auf **Generate Verify Token**, damit OneUptime ein starkes **Webhook Verify Token** erzeugt und speichert. Öffnen Sie anschließend [Meta for Developers](https://developers.facebook.com/apps/), kopieren Sie Ihr **App Secret** aus **Settings → Basic** und speichern Sie es über **Edit Webhook Settings**.

### In Meta for Developers abonnieren

Öffnen Sie in Ihrer Meta-App **WhatsApp → Configuration → Webhooks** und klicken Sie auf **Configure**. Fügen Sie die **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) und Ihr **Webhook Verify Token** ein, bestätigen Sie und abonnieren Sie das Feld `messages`.
:::

OneUptime prüft den Header `X-Hub-Signature-256` bei jeder eingehenden Anfrage an `POST /api/notification/whatsapp/webhook` mit Ihrem **App Secret** und lehnt unsignierte oder ungültige Anfragen ab. Hinweise zu Firewalls finden Sie unter [Hinter einem VPN oder einer Firewall](/docs/self-hosted/behind-a-firewall#whatsapp).

## Fehlerbehebung

:::details „Meta rejected this access token“ oder abgelaufenes Token
Temporäre Tokens von Metas API-Setup-Seite laufen nach 24 Stunden ab. Erzeugen Sie ein dauerhaftes Token für einen **Admin**-Systembenutzer im Meta Business Manager mit den Berechtigungen `whatsapp_business_messaging` und `whatsapp_business_management` und aktualisieren Sie es über **Edit Credentials**.
:::

:::details „Template name does not exist in the translation“ beim Testversand
Erstellen Sie `oneuptime_test_notification` (Sprache `en`) im Meta WhatsApp Manager und warten Sie auf die Freigabe durch Meta. Speichern Sie Ihre **Business Account ID** und klicken Sie auf **Check Approval Status**, um zu prüfen, ob Meta sie als **Approved** meldet.
:::

:::details Teammitglieder können in einem Projekt keine WhatsApp-Nummer hinzufügen
WhatsApp ist in jedem Projekt zunächst ausgeschaltet. Bitten Sie einen Projektinhaber, einen **Billing Admin** oder jemanden mit **Manage Billing**, **WhatsApp** unter **Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle** einzuschalten.
:::

:::details Zustellstatus bleibt auf „Sent“ statt „Delivered“ oder „Read“
Klappen Sie unter **Admin-Dashboard → Einstellungen → WhatsApp** **More settings** auf und prüfen Sie, ob sowohl **Webhook Verify Token** als auch **App Secret** gesetzt sind, Ihr Server über öffentliches HTTPS unter `/api/notification/whatsapp/webhook` erreichbar ist und Ihre Meta-App das Webhook-Feld `messages` abonniert hat.
:::

## Nächste Schritte

:::cards
- [Benachrichtigungsmethoden](/docs/notifications/notification-methods): Wie Einsatzkräfte WhatsApp-Nummern hinzufügen und bestätigen.
- [Hinter einem VPN oder einer Firewall](/docs/self-hosted/behind-a-firewall#whatsapp): OneUptime vom öffentlichen Internet fernhalten und dennoch WhatsApp-Warnungen senden.
- [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics): WhatsApp-Zustellraten und Fehler messen.
- [Telegram-Integration](/docs/self-hosted/telegram-integration): Einen Telegram-Bot zusätzlich zu WhatsApp verbinden.
:::
