# Telegram-integrasjon

Koble en [Telegram](https://telegram.org)-bot til din selvdriftede OneUptime-server slik at vakthavende mottar varsler, hendelser og statusoppdateringer direkte i Telegram. Oppsettet tar omtrent ett minutt med [@BotFather](https://t.me/BotFather) og fungerer rett ut av boksen bak en VPN eller brannmur, uten innkommende port og uten `curl`-kommando.

:::cards
- [Koble til botten din](#koble-til-botten-din): Opprett en bot med `@BotFather` og koble den til i ett steg.
- [Send en testmelding](#send-en-testmelding): Bekreft at botten kan levere til en Telegram-chat.
- [Slå på Telegram for prosjekter](#slå-på-telegram-for-prosjekter): Slå på Telegram per prosjekt og koble til kontoer.
- [Polling vs. webhook](#polling-vs-webhook): Hvordan OneUptime mottar `/start`-bekreftelsesmeldinger.
- [Feilsøking](#feilsøking): Vanlige Telegram-feil og hvordan du løser dem.
:::

## Slik fungerer det

```mermaid title="Tilkobling og varsling gjennom din Telegram-bot"
flowchart TB
    responder["Vakthavende sender<br/>/start-kode"] --> telegram["Telegram Bot API"]
    telegram -->|"Polling eller webhook"| oneuptime["OneUptime"]
    oneuptime -->|"Utgående HTTPS"| alert["Varsel i chatten<br/>til vakthavende"]
```

Utsending av varsler bruker alltid utgående HTTPS fra OneUptime til `api.telegram.org`. For å koble til en personlig Telegram-konto sender hver vakthavende `/start <code>` til botten din slik at OneUptime kan fange opp chat-ID-en. Som standard poller OneUptime Telegram for disse meldingene over utgående HTTPS (**Poll Telegram for Messages**), slik at ingenting trenger å nå serveren din fra internett.

## Koble til botten din

:::steps
### Opprett en bot i Telegram

Åpne Telegram, chat med [@BotFather](https://t.me/BotFather), og send `/newbot`. Følg instruksjonene for å velge et visningsnavn og et brukernavn som slutter på `bot` (for eksempel `OneUptimeAlertsBot`). Kopier bot-tokenet BotFather gir deg, som `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Lim inn tokenet i OneUptime

I Admin Dashboard går du til **Innstillinger → Telegram**, limer inn tokenet i **Bot Token** og klikker **Connect Bot**.

OneUptime verifiserer tokenet mot Telegram, fyller inn bottens brukernavn automatisk og slår på **Poll Telegram for Messages**.
:::

Hvis serveren din ikke når `api.telegram.org` mens du lagrer innstillingene, klikker du **Enter bot username manually** under tokenfeltet for å lagre **Bot Token** og **Bot Username** direkte.

## Send en testmelding

:::steps
### Start en chat med botten din

Åpne botten din i Telegram (klikk på `@username`-lenken øverst i kortet **Telegram Bot**) og send `/start`. Telegram lar bare en bot sende meldinger til noen etter at de har startet en chat med den.

### Finn chat-ID-en din

Send en hvilken som helst melding til [@userinfobot](https://t.me/userinfobot) i Telegram for å se din numeriske chat-ID.

### Send testen

Skriv inn denne chat-ID-en under **Send Test Message** og klikk **Send Test Message**. Bekreft at testmeldingen kommer fram i Telegram.
:::

## Slå på Telegram for prosjekter

:::steps
### Slå på Telegram i hvert prosjekt

Telegram starter avslått i hvert nye prosjekt. En Prosjekteier, en **Faktureringsadministrator** eller noen med **Manage Billing** slår på **Telegram** under **Prosjektinnstillinger → Varslinger → Varslingskanaler**. En Prosjektadministrator kan ikke endre denne bryteren.

### Vakthavende kobler til kontoene sine

Teammedlemmer åpner **Brukerinnstillinger → Varslingsmetoder → Telegram** og klikker **Add Telegram Account**. Dialogen **Verify Telegram Account** åpnes umiddelbart slik at de kan skanne QR-koden, klikke **Open in Telegram** eller kopiere `/start`-kommandoen inn i Telegram, og deretter klikke **I've sent the message — check**.

### Velg hendelser og vaktregler

Når kontoen er bekreftet, legges standard vaktregler til med en gang. Vakthavende kan velge hvilke oppdateringer som sendes til Telegram under **Brukerinnstillinger → Varslingsinnstillinger**, og justere eskaleringsrekkefølgen under **Brukerinnstillinger → Slik når man meg**.
:::

## Polling vs. webhook

Brukere kobler til Telegram-kontoen sin ved å sende `/start <code>` til botten din. OneUptime kan motta disse meldingene på to måter:

| Modus | Best for | Innkommende tilgang kreves |
| --- | --- | --- |
| **Poll Telegram for Messages** (standard) | Nesten alle installasjoner, inkludert bak VPN eller brannmur | Ingen (kun utgående HTTPS) |
| **Webhook** (valgfritt) | Offentlige HTTPS-installasjoner som foretrekker push fra Telegram | `POST /api/notification/telegram/webhook` over HTTPS |

### Polling (anbefalt)

**Connect Bot** slår på **Poll Telegram for Messages** automatisk. OneUptime henter nye `/start`-meldinger fra Telegram med noen sekunders mellomrom over utgående HTTPS, uten webhook-hemmelighet og uten innkommende brannmurregel. Hvis botten tidligere hadde en registrert webhook, fjerner OneUptime den automatisk fordi Telegram leverer oppdateringer enten til webhook eller `getUpdates`, aldri begge.

### Webhook (valgfritt)

Hvis serveren din kan nås over offentlig HTTPS og du foretrekker at Telegram sender `/start`-meldinger direkte til OneUptime:

:::steps
### Åpne More settings

På **Admin Dashboard → Innstillinger → Telegram** utvider du **More settings** nederst på siden.

### Slå av polling

Slå av **Poll Telegram for Messages**.

### Registrer webhooken med ett klikk

Klikk **Register Webhook**. OneUptime genererer et sterkt hemmelig token på 43 tegn, lagrer det og kaller Telegrams `setWebhook`-API for `POST /api/notification/telegram/webhook` automatisk.
:::

Fra samme seksjon kan du klikke **Check Status** for å se Telegrams aktive registrerte URL, ventende oppdateringer og siste leveringsfeil, klikke **Rotate Secret** for å lage en ny `X-Telegram-Bot-Api-Secret-Token`-hemmelighet og oppdatere Telegram, eller utvide **Show manual curl command** hvis du registrerer webhooken mot en egen reverse proxy-URL.

Telegram sender webhook-forespørsler fra `149.154.160.0/20` og `91.108.4.0/22`, slik at brannmurer kan begrense innkommende trafikk til disse områdene. Se [Bak en VPN eller brannmur](/docs/self-hosted/behind-a-firewall#telegram).

## Feilsøking

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram hindrer botter i å sende meldinger til en bruker før brukeren har startet en chat med botten. Åpne botten i Telegram, send `/start` og prøv **Send Test Message** på nytt.
:::

:::details "Telegram did not accept this bot token" eller "Unauthorized"
Sjekk at du kopierte hele tokenet fra `@BotFather` (`digits:characters`) uten ekstra mellomrom eller tekst rundt. Hvis tokenet ble tilbakekalt i `@BotFather`, klikker du **Edit Bot** og lagrer gjeldende token.
:::

:::details Teammedlemmer kan ikke legge til en Telegram-konto i et prosjekt
Telegram starter avslått i hvert prosjekt. Be en Prosjekteier, en **Faktureringsadministrator** eller noen med **Manage Billing** om å slå på **Telegram** i **Prosjektinnstillinger → Varslinger → Varslingskanaler**.
:::

:::details Kontobekreftelsen blir stående på "Still waiting"
Utvid **More settings** på **Admin Dashboard → Innstillinger → Telegram**. Hvis **Poll Telegram for Messages** er på, bekreft at serveren når `api.telegram.org` over HTTPS. Hvis du bruker webhook, klikk **Check Status** for å bekrefte at Telegram når HTTPS-endepunktet uten sertifikat- eller brannmurfeil.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram leverer bare webhooks til offentlige HTTPS-endepunkter med et klarert TLS-sertifikat. Behold **Poll Telegram for Messages** på hvis OneUptime-serveren din kjører over ren HTTP eller i et privat nettverk.
:::

## Neste steg

:::cards
- [Varslingsmetoder](/docs/notifications/notification-methods): Hvordan vakthavende kobler til og bekrefter Telegram-kontoene sine.
- [Bak en VPN eller brannmur](/docs/self-hosted/behind-a-firewall#telegram): Hold OneUptime unna det offentlige internettet mens du bruker Telegram-varsler.
- [Telegram-arbeidsflytsteg](/docs/integrations/telegram): Send varsel- og hendelsesoppdateringer til en Telegram-gruppe eller -kanal fra en arbeidsflyt.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Mål leveringsrater og feil for Telegram.
:::
