# Telegram-integration

Forbind en [Telegram](https://telegram.org)-bot til din selvhostede OneUptime-server, så vagthavende modtager advarsler, hændelser og statusopdateringer direkte i Telegram. Opsætningen tager cirka et minut med [@BotFather](https://t.me/BotFather) og fungerer direkte bag en VPN eller firewall uden indgående port og uden en `curl`-kommando.

:::cards
- [Forbind din bot](#forbind-din-bot): Opret en bot med `@BotFather` og forbind den i ét trin.
- [Send en testbesked](#send-en-testbesked): Bekræft, at din bot kan levere til en Telegram-chat.
- [Slå Telegram til for projekter](#slå-telegram-til-for-projekter): Slå Telegram til pr. projekt og forbind vagthavendes konti.
- [Polling vs. webhook](#polling-vs-webhook): Sådan modtager OneUptime `/start`-bekræftelsesbeskeder.
- [Fejlfinding](#fejlfinding): Almindelige Telegram-fejl og hvordan du løser dem.
:::

## Sådan fungerer det

```mermaid title="Forbindelse og alarmering gennem din Telegram-bot"
flowchart TB
    responder["Vagthavende sender<br/>/start-kode"] --> telegram["Telegram Bot API"]
    telegram -->|"Polling eller webhook"| oneuptime["OneUptime"]
    oneuptime -->|"Udgående HTTPS"| alert["Alarm i<br/>vagthavendes chat"]
```

Afsendelse af advarsler bruger altid udgående HTTPS fra OneUptime til `api.telegram.org`. For at forbinde en personlig Telegram-konto sender hver vagthavende `/start <code>` til din bot, så OneUptime kan registrere deres chat-id. Som standard poller OneUptime Telegram for disse beskeder over udgående HTTPS (**Poll Telegram for Messages**), så intet behøver at nå din server udefra.

## Forbind din bot

:::steps
### Opret en bot i Telegram

Åbn Telegram, chat med [@BotFather](https://t.me/BotFather), og send `/newbot`. Følg vejledningen for at vælge et visningsnavn og et brugernavn, der slutter på `bot` (for eksempel `OneUptimeAlertsBot`). Kopiér det bot-token, BotFather returnerer, såsom `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Indsæt tokenet i OneUptime

I Admin Dashboard skal du gå til **Indstillinger → Telegram**, indsætte tokenet i **Bot Token** og klikke på **Connect Bot**.

OneUptime verificerer tokenet hos Telegram, udfylder din bots brugernavn automatisk og slår **Poll Telegram for Messages** til.
:::

Hvis din server ikke kan nå `api.telegram.org`, mens du gemmer indstillingerne, kan du klikke på **Enter bot username manually** under tokenfeltet for at gemme **Bot Token** og **Bot Username** direkte.

## Send en testbesked

:::steps
### Start en chat med din bot

Åbn din bot i Telegram (klik på `@username`-linket øverst i kortet **Telegram Bot**) og send `/start`. Telegram tillader kun en bot at sende beskeder til nogen, efter de har startet en chat med den.

### Find dit chat-id

Send en vilkårlig besked til [@userinfobot](https://t.me/userinfobot) i Telegram for at se dit numeriske chat-id.

### Send testen

Indtast dette chat-id under **Send Test Message**, og klik på **Send Test Message**. Bekræft, at testbeskeden ankommer i Telegram.
:::

## Slå Telegram til for projekter

:::steps
### Slå Telegram til i hvert projekt

Telegram starter slået fra i hvert nyt projekt. En Projektejer, en **Faktureringsadministrator** eller en person med **Manage Billing** slår **Telegram** til under **Projektindstillinger → Notifikationer → Notifikationskanaler**. En Projektadministrator kan ikke ændre denne kontakt.

### Vagthavende forbinder deres konti

Teammedlemmer åbner **Brugerindstillinger → Notifikationsmetoder → Telegram** og klikker på **Add Telegram Account**. Dialogen **Verify Telegram Account** åbner med det samme, så de kan scanne QR-koden, klikke på **Open in Telegram** eller kopiere `/start`-kommandoen ind i Telegram og derefter klikke på **I've sent the message — check**.

### Vælg hændelser og vagtregler

Når kontoen er bekræftet, tilføjes standardvagtregler for den med det samme. Vagthavende kan vælge, hvilke opdateringer der sendes i Telegram under **Brugerindstillinger → Notifikationsindstillinger**, og justere deres eskaleringsrækkefølge under **Brugerindstillinger → Sådan når man mig**.
:::

## Polling vs. webhook

Brugere forbinder deres Telegram-konto ved at sende `/start <code>` til din bot. OneUptime kan modtage disse beskeder på to måder:

| Tilstand | Bedst til | Indgående adgang påkrævet |
| --- | --- | --- |
| **Poll Telegram for Messages** (standard) | Næsten alle installationer, herunder bag VPN eller firewall | Ingen (kun udgående HTTPS) |
| **Webhook** (valgfrit) | Offentlige HTTPS-installationer, der foretrækker push fra Telegram | `POST /api/notification/telegram/webhook` over HTTPS |

### Polling (anbefalet)

**Connect Bot** slår **Poll Telegram for Messages** til automatisk. OneUptime henter nye `/start`-beskeder fra Telegram med få sekunders mellemrum over udgående HTTPS uden webhook-hemmelighed og uden indgående firewallregel. Hvis botten tidligere havde et registreret webhook, fjerner OneUptime det automatisk, fordi Telegram enten leverer opdateringer til et webhook eller via `getUpdates`, aldrig begge dele.

### Webhook (valgfrit)

Hvis din server kan nås over offentlig HTTPS, og du foretrækker, at Telegram sender `/start`-beskeder direkte til OneUptime:

:::steps
### Åbn More settings

Under **Admin Dashboard → Indstillinger → Telegram** skal du folde **More settings** ud nederst på siden.

### Slå polling fra

Slå **Poll Telegram for Messages** fra.

### Registrér webhooket med ét klik

Klik på **Register Webhook**. OneUptime genererer en stærk hemmelighed på 43 tegn, gemmer den og kalder Telegrams `setWebhook`-API for `POST /api/notification/telegram/webhook` automatisk.
:::

I samme sektion kan du klikke på **Check Status** for at se Telegrams aktive registrerede URL, ventende opdateringer og seneste leveringsfejl, klikke på **Rotate Secret** for at generere en ny `X-Telegram-Bot-Api-Secret-Token`-hemmelighed og opdatere Telegram, eller folde **Show manual curl command** ud, hvis du registrerer webhooket mod en brugerdefineret reverse proxy-URL.

Telegram sender webhook-forespørgsler fra `149.154.160.0/20` og `91.108.4.0/22`, så firewalls kan begrænse indgående adgang til disse områder. Se [Bag en VPN eller firewall](/docs/self-hosted/behind-a-firewall#telegram).

## Fejlfinding

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram forhindrer bots i at sende beskeder til en bruger, før brugeren starter en chat med botten. Åbn din bot i Telegram, send `/start`, og prøv **Send Test Message** igen.
:::

:::details "Telegram did not accept this bot token" eller "Unauthorized"
Kontrollér, at du kopierede hele tokenet fra `@BotFather` (`digits:characters`) uden ekstra mellemrum eller omkringliggende tekst. Hvis tokenet blev tilbagekaldt i `@BotFather`, skal du klikke på **Edit Bot** og gemme det aktuelle token.
:::

:::details Teammedlemmer kan ikke tilføje en Telegram-konto i et projekt
Telegram starter slået fra i hvert projekt. Bed en Projektejer, en **Faktureringsadministrator** eller en person med **Manage Billing** om at slå **Telegram** til under **Projektindstillinger → Notifikationer → Notifikationskanaler**.
:::

:::details Kontobekræftelsen bliver stående på "Still waiting"
Fold **More settings** ud under **Admin Dashboard → Indstillinger → Telegram**. Hvis **Poll Telegram for Messages** er slået til, skal du kontrollere, at serveren kan nå `api.telegram.org` over HTTPS. Hvis du bruger et webhook, skal du klikke på **Check Status** for at bekræfte, at Telegram kan nå dit HTTPS-endepunkt uden certifikat- eller firewallfejl.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram leverer kun webhooks til offentlige HTTPS-endepunkter med et betroet TLS-certifikat. Lad **Poll Telegram for Messages** være slået til, hvis din OneUptime-server kører over ren HTTP eller på et privat netværk.
:::

## Næste skridt

:::cards
- [Notifikationsmetoder](/docs/notifications/notification-methods): Sådan forbinder og bekræfter vagthavende deres Telegram-konti.
- [Bag en VPN eller firewall](/docs/self-hosted/behind-a-firewall#telegram): Hold OneUptime væk fra det offentlige internet, mens du bruger Telegram-advarsler.
- [Telegram-arbejdsgangstrin](/docs/integrations/telegram): Send advarsels- og hændelsesopdateringer til en Telegram-gruppe eller -kanal fra en arbejdsgang.
- [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics): Mål leveringsrater og fejl for Telegram.
:::
