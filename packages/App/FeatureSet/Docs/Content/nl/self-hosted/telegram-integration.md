# Telegram-integratie

Koppel een [Telegram](https://telegram.org)-bot aan uw zelfgehoste OneUptime-server zodat on-call medewerkers waarschuwingen, incidenten en statusupdates rechtstreeks in Telegram ontvangen. De installatie duurt ongeveer een minuut met [@BotFather](https://t.me/BotFather) en werkt direct achter een VPN of firewall, zonder inkomende poort en zonder `curl`-opdracht.

:::cards
- [Uw bot koppelen](#uw-bot-koppelen): Maak een bot met `@BotFather` en koppel deze in één stap.
- [Een testbericht sturen](#een-testbericht-sturen): Bevestig dat uw bot berichten in een Telegram-chat kan afleveren.
- [Telegram inschakelen voor projecten](#telegram-inschakelen-voor-projecten): Zet Telegram per project aan en koppel accounts.
- [Polling vs. webhook](#polling-vs-webhook): Hoe OneUptime `/start`-verificatieberichten ontvangt.
- [Problemen oplossen](#problemen-oplossen): Veelvoorkomende Telegram-fouten en hoe u ze oplost.
:::

## Hoe het werkt

```mermaid title="Koppelen en alarmeren via uw Telegram-bot"
flowchart TB
    responder["Medewerker stuurt<br/>/start-code"] --> telegram["Telegram Bot API"]
    telegram -->|"Polling of webhook"| oneuptime["OneUptime"]
    oneuptime -->|"Uitgaand HTTPS"| alert["Melding in chat<br/>van medewerker"]
```

Het verzenden van waarschuwingen gebruikt altijd uitgaand HTTPS van OneUptime naar `api.telegram.org`. Om een persoonlijk Telegram-account te koppelen stuurt elke medewerker `/start <code>` naar uw bot zodat OneUptime het chat-ID kan vastleggen. Standaard pollt OneUptime Telegram voor deze berichten via uitgaand HTTPS (**Poll Telegram for Messages**), zodat niets vanaf internet uw server hoeft te bereiken.

## Uw bot koppelen

:::steps
### Maak een bot in Telegram

Open Telegram, chat met [@BotFather](https://t.me/BotFather) en stuur `/newbot`. Volg de aanwijzingen om een weergavenaam en een gebruikersnaam te kiezen die eindigt op `bot` (bijvoorbeeld `OneUptimeAlertsBot`). Kopieer het bottoken dat BotFather teruggeeft, zoals `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Plak het token in OneUptime

Ga in het Admin Dashboard naar **Instellingen → Telegram**, plak het token in **Bot Token** en klik op **Connect Bot**.

OneUptime controleert het token bij Telegram, vult de gebruikersnaam van uw bot automatisch in en zet **Poll Telegram for Messages** aan.
:::

Als uw server `api.telegram.org` niet kan bereiken tijdens het opslaan, klikt u onder het tokenveld op **Enter bot username manually** om **Bot Token** en **Bot Username** rechtstreeks op te slaan.

## Een testbericht sturen

:::steps
### Start een chat met uw bot

Open uw bot in Telegram (klik op de `@username`-link bovenaan de kaart **Telegram Bot**) en stuur `/start`. Telegram staat een bot pas toe berichten naar iemand te sturen nadat die persoon een chat met de bot is gestart.

### Vind uw chat-ID

Stuur een willekeurig bericht naar [@userinfobot](https://t.me/userinfobot) in Telegram om uw numerieke chat-ID te zien.

### Stuur de test

Vul dat chat-ID in onder **Send Test Message** en klik op **Send Test Message**. Controleer of het testbericht in Telegram aankomt.
:::

## Telegram inschakelen voor projecten

:::steps
### Zet Telegram in elk project aan

Telegram staat standaard uit in elk nieuw project. Een Projecteigenaar, een **Factureringsbeheerder** of iemand met **Manage Billing** zet **Telegram** aan in **Projectinstellingen → Meldingen → Meldingskanalen**. Een Projectbeheerder kan deze schakelaar niet wijzigen.

### Medewerkers koppelen hun account

Teamleden openen **Gebruikersinstellingen → Meldingsmethoden → Telegram** en klikken op **Add Telegram Account**. Het dialoogvenster **Verify Telegram Account** opent direct zodat ze de QR-code kunnen scannen, op **Open in Telegram** kunnen klikken of de `/start`-opdracht in Telegram kunnen plakken, en daarna op **I've sent the message — check** klikken.

### Kies gebeurtenissen en on-call regels

Zodra het account is geverifieerd, voegt OneUptime direct standaard on-call regels toe. Medewerkers kiezen in **Gebruikersinstellingen → Meldingsinstellingen** welke updates ze in Telegram ontvangen en passen hun escalatievolgorde aan onder **Gebruikersinstellingen → Hoe ik bereikbaar ben**.
:::

## Polling vs. webhook

Gebruikers koppelen hun Telegram-account door `/start <code>` naar uw bot te sturen. OneUptime kan deze berichten op twee manieren ontvangen:

| Modus | Meest geschikt voor | Inkomende toegang vereist |
| --- | --- | --- |
| **Poll Telegram for Messages** (standaard) | Bijna elke installatie, ook achter een VPN of firewall | Geen (alleen uitgaand HTTPS) |
| **Webhook** (optioneel) | Publieke HTTPS-installaties die push-levering door Telegram verkiezen | `POST /api/notification/telegram/webhook` via HTTPS |

### Polling (aanbevolen)

**Connect Bot** schakelt **Poll Telegram for Messages** automatisch in. OneUptime haalt elke paar seconden nieuwe `/start`-berichten op via uitgaand HTTPS, zonder webhook-geheim en zonder inkomende firewallregel. Had de bot eerder een webhook, dan verwijdert OneUptime die automatisch omdat Telegram updates ofwel aan een webhook ofwel aan `getUpdates` levert, nooit allebei.

### Webhook (optioneel)

Als uw server bereikbaar is via publiek HTTPS en u wilt dat Telegram `/start`-berichten rechtstreeks naar OneUptime stuurt:

:::steps
### Open More settings

Vouw in **Admin Dashboard → Instellingen → Telegram** onderaan de pagina **More settings** open.

### Zet polling uit

Zet **Poll Telegram for Messages** uit.

### Registreer de webhook met één klik

Klik op **Register Webhook**. OneUptime genereert een sterk geheim token van 43 tekens, slaat het op en roept automatisch Telegrams `setWebhook`-API aan voor `POST /api/notification/telegram/webhook`.
:::

In dezelfde sectie kunt u op **Check Status** klikken om de bij Telegram geregistreerde URL, wachtende updates en laatste bezorgfout te bekijken, op **Rotate Secret** klikken om een nieuw `X-Telegram-Bot-Api-Secret-Token`-geheim te genereren en Telegram bij te werken, of **Show manual curl command** openvouwen als u de webhook op een eigen reverse-proxy-URL registreert.

Telegram stuurt webhookverzoeken vanaf `149.154.160.0/20` en `91.108.4.0/22`, zodat firewalls inkomend verkeer tot die reeksen kunnen beperken. Zie [Achter een VPN of firewall](/docs/self-hosted/behind-a-firewall#telegram).

## Problemen oplossen

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram voorkomt dat een bot iemand schrijft voordat die gebruiker een chat met de bot is gestart. Open uw bot in Telegram, stuur `/start` en probeer **Send Test Message** opnieuw.
:::

:::details "Telegram did not accept this bot token" of "Unauthorized"
Controleer of u het volledige token van `@BotFather` (`digits:characters`) zonder extra spaties of tekst hebt gekopieerd. Is het token ingetrokken in `@BotFather`, klik dan op **Edit Bot** en sla het actuele token op.
:::

:::details Teamleden kunnen geen Telegram-account toevoegen in een project
Telegram staat standaard uit in elk project. Vraag een Projecteigenaar, een **Factureringsbeheerder** of iemand met **Manage Billing** om **Telegram** aan te zetten in **Projectinstellingen → Meldingen → Meldingskanalen**.
:::

:::details Accountverificatie blijft staan op "Still waiting"
Vouw **More settings** open in **Admin Dashboard → Instellingen → Telegram**. Staat **Poll Telegram for Messages** aan, controleer dan of de server `api.telegram.org` via HTTPS kan bereiken. Gebruikt u een webhook, klik dan op **Check Status** om te controleren of Telegram uw HTTPS-endpoint zonder certificaat- of firewallfout bereikt.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram levert webhooks alleen af op publieke HTTPS-endpoints met een vertrouwd TLS-certificaat. Laat **Poll Telegram for Messages** aan staan als uw OneUptime-server op gewoon HTTP of in een privénetwerk draait.
:::

## Volgende stappen

:::cards
- [Meldingsmethoden](/docs/notifications/notification-methods): Hoe medewerkers hun Telegram-account koppelen en verifiëren.
- [Achter een VPN of firewall](/docs/self-hosted/behind-a-firewall#telegram): Houd OneUptime buiten het publieke internet terwijl u Telegram-waarschuwingen gebruikt.
- [Telegram-workflowstap](/docs/integrations/telegram): Plaats waarschuwingen en incidentupdates vanuit een workflow in een Telegram-groep of -kanaal.
- [Metrieken voor meldingslevering](/docs/self-hosted/notification-delivery-metrics): Meet bezorgpercentages en fouten van Telegram.
:::
