# WhatsApp-integratie

Verbind uw [Meta WhatsApp Business Platform](https://business.facebook.com/)-account met uw zelfgehoste OneUptime-server zodat oproepbare medewerkers waarschuwingen, incidenten en verificatiecodes via WhatsApp ontvangen. Voor verzenden zijn slechts twee gegevens nodig — een permanent **Access Token** en uw numerieke **Phone Number ID** — via uitgaande HTTPS zonder inkomende poort.

:::cards
- [Meta WhatsApp verbinden](#meta-whatsapp-verbinden): Maak een System User-token aan en controleer gegevens in één stap.
- [Berichtsjablonen goedkeuren](#berichtsjablonen-goedkeuren): Begin met de twee essentiële sjablonen en controleer live de goedkeuringsstatus.
- [Een testbericht sturen](#een-testbericht-sturen): Bevestig bezorging met `oneuptime_test_notification`.
- [WhatsApp voor projecten inschakelen](#whatsapp-voor-projecten-inschakelen): Schakel WhatsApp per project in zodat teamleden hun nummers kunnen verifiëren.
- [Bezorgstatus-webhooks (optioneel)](#bezorgstatus-webhooks-optioneel): Volg Delivered-, Read- en Failed-bevestigingen van Meta.
- [Probleemoplossing](#probleemoplossing): Veelvoorkomende Meta WhatsApp-fouten en hoe u ze oplost.
:::

## Hoe het werkt

```mermaid title="Meldingen en optionele bezorgupdates versturen via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Uitgaande HTTPS<br/>(sjabloonbericht)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp van medewerker"]
    meta -.->|"Optionele ondertekende webhook<br/>(Delivered / Read / Failed)"| oneuptime
```

Elke uitgaande waarschuwing en verificatiecode gaat via uitgaande HTTPS van OneUptime naar `graph.facebook.com`. Meta vereist een goedgekeurd sjabloon voor elk zakelijk geïnitieerd WhatsApp-bericht. Bezorgstatus-webhooks zijn optioneel: zonder webhooks worden waarschuwingen gewoon verzonden; met webhooks legt OneUptime `Delivered`, `Read` en `Failed` vast in WhatsApp-logs en oproeptijdlijnen.

## Meta WhatsApp verbinden

:::steps
### Een System User-token aanmaken in Meta Business Manager

Meld u aan bij [Meta Business Manager](https://business.facebook.com/), open **Business Settings → Accounts → WhatsApp Accounts** en selecteer het account met uw goedgekeurde afzendernummer. Maak onder **Business Settings → Users → System Users** een **Admin**-systeemgebruiker aan, wijs die toe aan dat WhatsApp Business-account en genereer een permanent token met de rechten `whatsapp_business_messaging` en `whatsapp_business_management`.

### Access Token en Phone Number ID kopiëren

Kopieer het permanente **Access Token** en de numerieke **Phone Number ID** van uw afzendernummer uit Meta WhatsApp Manager. Kopieer de numerieke **Phone Number ID**, niet het opgemaakte telefoonnummer zelf.

### Verbinden in het Beheerdashboard

Open in het Beheerdashboard **Instellingen → WhatsApp**, plak **Access Token** en **Phone Number ID** en klik op **Connect WhatsApp**.

OneUptime controleert beide gegevens live bij Meta Graph API voordat ze worden opgeslagen. Kan uw server tijdens het opslaan geen verbinding maken met `graph.facebook.com`, klik dan onder **Connect WhatsApp** op **Save credentials without verifying**.
:::

## Berichtsjablonen goedkeuren

Meta blokkeert elk WhatsApp-sjabloonbericht totdat een sjabloon met exact dezelfde naam, taal (`en`) en variabelen is goedgekeurd in [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Begin met deze twee essentiële sjablonen:

| Sjabloonnaam | Categorie | Gebruikt voor |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** op **Beheerdashboard → Instellingen → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-cijferige verificatiecodes wanneer medewerkers een WhatsApp-nummer toevoegen |

Op **Beheerdashboard → Instellingen → WhatsApp** staan beide essentiële sjablonen in de kaart **Message Templates** met kopieerknoppen voor naam en tekst. Klik op **Browse All Templates** om alle vereiste oproep- en eigenaarsjablonen te doorzoeken en kopiëren.

### Live goedkeuringsstatus controleren

Vouw **More settings** open, klik op **Edit Meta IDs** en sla uw numerieke **Business Account ID** (WABA ID) op vanuit **Business Settings → Business Info** (of **Business Settings → WhatsApp Accounts → Settings**). Klik vervolgens in **Message Templates** op **Check Approval Status** om Approved, Pending, Missing en Rejected rechtstreeks uit Meta Graph API op te halen.

## Een testbericht sturen

:::steps
### Bevestig dat het testsjabloon is goedgekeurd

Zorg dat `oneuptime_test_notification` is goedgekeurd in Meta WhatsApp Manager.

### De test verzenden

Vul onder **Send Test Message** een ontvangernummer in volledig internationaal E.164-formaat in (bijvoorbeeld `+11234567890`) en klik op **Send Test Message**. Controleer of het bericht in WhatsApp aankomt.
:::

## WhatsApp voor projecten inschakelen

:::steps
### WhatsApp in elk project inschakelen

WhatsApp staat in elk nieuw project standaard uit. Een Projecteigenaar, een **Billing Admin** of iemand met **Manage Billing** zet **WhatsApp** aan onder **Projectinstellingen → Meldingen → Meldingskanalen**. Een Projectbeheerder kan deze schakelaar niet wijzigen.

### Medewerkers voegen hun nummers toe en verifiëren ze

Teamleden openen **Gebruikersinstellingen → Meldingsmethoden → WhatsApp**, klikken op **Add WhatsApp Number** en voeren de 6-cijferige verificatiecode in die via `oneuptime_verification_code` wordt verstuurd.

### Gebeurtenissen en oproepregels kiezen

Verificatie voegt direct standaard oproepregels toe. Medewerkers kiezen WhatsApp-updates onder **Gebruikersinstellingen → Meldingsinstellingen** en passen hun escalatie aan onder **Gebruikersinstellingen → Hoe ik bereikbaar ben**.
:::

## Bezorgstatus-webhooks (optioneel)

Waarschuwingen en verificatiecodes werken zonder webhooks. Is uw server bereikbaar via openbare HTTPS en wilt u dat Meta `Delivered`, `Read` en `Failed` aan OneUptime doorgeeft:

:::steps
### Verify Token genereren en App Secret opslaan

Vouw onderaan **Beheerdashboard → Instellingen → WhatsApp** de sectie **More settings** open. Klik op **Generate Verify Token** zodat OneUptime een sterk **Webhook Verify Token** maakt en opslaat. Open daarna [Meta for Developers](https://developers.facebook.com/apps/), kopieer uw **App Secret** uit **Settings → Basic** en sla het op via **Edit Webhook Settings**.

### Abonneren in Meta for Developers

Open in uw Meta-app **WhatsApp → Configuration → Webhooks** en klik op **Configure**. Plak **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) en uw **Webhook Verify Token**, bevestig en abonneer u op het veld `messages`.
:::

OneUptime controleert de header `X-Hub-Signature-256` op elk inkomend `POST /api/notification/whatsapp/webhook`-verzoek met uw **App Secret** en weigert niet-ondertekende of ongeldige verzoeken. Zie [Achter een VPN of firewall](/docs/self-hosted/behind-a-firewall#whatsapp) voor firewalltips.

## Probleemoplossing

:::details "Meta rejected this access token" of verlopen tokenfouten
Tijdelijke tokens van Meta's API Setup-pagina verlopen na 24 uur. Genereer een permanent token voor een **Admin** System User in Meta Business Manager met de rechten `whatsapp_business_messaging` en `whatsapp_business_management`, en klik op **Edit Credentials** om het bij te werken.
:::

:::details "Template name does not exist in the translation" bij het testen
Maak `oneuptime_test_notification` (taal `en`) aan in Meta WhatsApp Manager en wacht op goedkeuring van Meta. Sla uw **Business Account ID** op en klik op **Check Approval Status** om te zien of Meta het als **Approved** meldt.
:::

:::details Teamleden kunnen geen WhatsApp-nummer toevoegen in een project
WhatsApp staat standaard uit in elk project. Vraag een Projecteigenaar, **Billing Admin** of iemand met **Manage Billing** om **WhatsApp** in te schakelen onder **Projectinstellingen → Meldingen → Meldingskanalen**.
:::

:::details Bezorgstatus blijft op "Sent" staan in plaats van "Delivered" of "Read"
Open **More settings** op **Beheerdashboard → Instellingen → WhatsApp** en controleer of zowel **Webhook Verify Token** als **App Secret** zijn ingesteld, uw server via openbare HTTPS bereikbaar is op `/api/notification/whatsapp/webhook` en uw Meta-app is geabonneerd op het webhookveld `messages`.
:::

## Volgende stappen

:::cards
- [Meldingsmethoden](/docs/notifications/notification-methods): Hoe medewerkers WhatsApp-nummers toevoegen en verifiëren.
- [Achter een VPN of firewall](/docs/self-hosted/behind-a-firewall#whatsapp): Houd OneUptime buiten het openbare internet terwijl u WhatsApp-waarschuwingen verstuurt.
- [Metrieken voor meldingsbezorging](/docs/self-hosted/notification-delivery-metrics): Meet bezorgpercentages en fouten van WhatsApp.
- [Telegram-integratie](/docs/self-hosted/telegram-integration): Verbind een Telegram-bot naast WhatsApp.
:::
