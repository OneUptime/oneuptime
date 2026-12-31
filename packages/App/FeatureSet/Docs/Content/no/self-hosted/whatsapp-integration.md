# WhatsApp-integrasjon

Koble [Meta WhatsApp Business Platform](https://business.facebook.com/)-kontoen din til din selvhostede OneUptime-server slik at vaktpersonell mottar varsler, hendelser og bekreftelseskoder på WhatsApp. Sending krever kun to verdier — et permanent **Access Token** og din numeriske **Phone Number ID** — og fungerer over utgående HTTPS uten innkommende port.

:::cards
- [Koble til Meta WhatsApp](#koble-til-meta-whatsapp): Opprett et System User-token og verifiser opplysningene i ett trinn.
- [Godkjenn meldingsmaler](#godkjenn-meldingsmaler): Start med de to viktigste malene og sjekk godkjenningsstatus direkte.
- [Send en testmelding](#send-en-testmelding): Bekreft levering med `oneuptime_test_notification`.
- [Aktiver WhatsApp for prosjekter](#aktiver-whatsapp-for-prosjekter): Slå på WhatsApp per prosjekt slik at teammedlemmer kan bekrefte numrene sine.
- [Leveringsstatus-webhooks (valgfritt)](#leveringsstatus-webhooks-valgfritt): Spor Delivered-, Read- og Failed-kvitteringer fra Meta.
- [Feilsøking](#feilsøking): Vanlige Meta WhatsApp-feil og hvordan du løser dem.
:::

## Slik fungerer det

```mermaid title="Sending av varsler og valgfrie leveringsoppdateringer via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Utgående HTTPS<br/>(malmelding)"| meta["Meta Graph API"]
    meta --> responder["Vaktpersonellets WhatsApp"]
    meta -.->|"Valgfritt signert webhook<br/>(Delivered / Read / Failed)"| oneuptime
```

Alle utgående varsler og bekreftelseskoder sendes over utgående HTTPS fra OneUptime til `graph.facebook.com`. Meta krever en godkjent mal for alle bedriftsinitierte WhatsApp-meldinger. Leveringsstatus-webhooks er valgfrie: uten dem sendes varsler som vanlig, og med dem registrerer OneUptime `Delivered`, `Read` og `Failed` i WhatsApp-logger og vakttidslinjer.

## Koble til Meta WhatsApp

:::steps
### Opprett et System User-token i Meta Business Manager

Logg inn i [Meta Business Manager](https://business.facebook.com/), åpne **Business Settings → Accounts → WhatsApp Accounts**, og velg kontoen som eier det godkjente avsendernummeret ditt. Under **Business Settings → Users → System Users** oppretter du en **Admin**-systembruker, knytter den til WhatsApp Business-kontoen og genererer et permanent token med tillatelsene `whatsapp_business_messaging` og `whatsapp_business_management`.

### Kopier Access Token og Phone Number ID

Kopier det permanente **Access Token** og den numeriske **Phone Number ID** for avsendernummeret fra Meta WhatsApp Manager. Sørg for å kopiere den numeriske **Phone Number ID**, ikke selve det formaterte telefonnummeret.

### Koble til i Administrasjonspanelet

Åpne **Innstillinger → WhatsApp** i Administrasjonspanelet, lim inn **Access Token** og **Phone Number ID**, og klikk **Connect WhatsApp**.

OneUptime verifiserer begge opplysningene direkte mot Meta Graph API før lagring. Hvis serveren ikke når `graph.facebook.com` ved lagring, klikker du **Save credentials without verifying** under **Connect WhatsApp**.
:::

## Godkjenn meldingsmaler

Meta blokkerer alle WhatsApp-malmeldinger til en mal med nøyaktig navn, språk (`en`) og variabelplassholdere er godkjent i [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Start med disse to viktigste malene:

| Malnavn | Kategori | Brukes til |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** under **Administrasjonspanel → Innstillinger → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-sifrede bekreftelseskoder når vaktpersonell legger til et WhatsApp-nummer |

På **Administrasjonspanel → Innstillinger → WhatsApp** vises begge hovedmalene i kortet **Message Templates** med kopieringsknapper for navn og tekst. Klikk **Browse All Templates** for å søke i og kopiere alle påkrevde vakt- og eiermaler.

### Sjekk godkjenningsstatus direkte

Utvid **More settings**, klikk **Edit Meta IDs**, og lagre din numeriske **Business Account ID** (WABA ID) fra **Business Settings → Business Info** (eller **Business Settings → WhatsApp Accounts → Settings**). Klikk deretter **Check Approval Status** i **Message Templates** for å hente Approved, Pending, Missing og Rejected direkte fra Meta Graph API.

## Send en testmelding

:::steps
### Bekreft at testmalen er godkjent

Kontroller at `oneuptime_test_notification` er godkjent i Meta WhatsApp Manager.

### Send testen

Under **Send Test Message** oppgir du et mottakernummer i fullt internasjonalt E.164-format (for eksempel `+11234567890`) og klikker **Send Test Message**. Bekreft at meldingen kommer frem i WhatsApp.
:::

## Aktiver WhatsApp for prosjekter

:::steps
### Slå på WhatsApp i hvert prosjekt

WhatsApp starter avslått i alle nye prosjekter. En Prosjekteier, en **Billing Admin** eller noen med **Manage Billing** slår på **WhatsApp** i **Prosjektinnstillinger → Varsler → Varslingskanaler**. En Prosjektadministrator kan ikke endre denne bryteren.

### Vaktpersonell legger til og bekrefter numrene sine

Teammedlemmer åpner **Brukerinnstillinger → Varslingsmetoder → WhatsApp**, klikker **Add WhatsApp Number** og skriver inn den 6-sifrede bekreftelseskoden sendt via `oneuptime_verification_code`.

### Velg hendelser og vaktregler

Bekreftelse legger til standard vaktregler med en gang. Vaktpersonell velger hvilke oppdateringer som kommer på WhatsApp, under **Brukerinnstillinger → Varslingsinnstillinger** og justerer varslingsstigen under **Brukerinnstillinger → Slik når man meg**.
:::

## Leveringsstatus-webhooks (valgfritt)

Varsler og bekreftelseskoder fungerer uten webhooks. Hvis serveren kan nås over offentlig HTTPS og du vil at Meta skal rapportere `Delivered`, `Read` og `Failed` tilbake til OneUptime:

:::steps
### Generer Verify Token og lagre App Secret

På **Administrasjonspanel → Innstillinger → WhatsApp** utvider du **More settings** nederst på siden. Klikk **Generate Verify Token** slik at OneUptime oppretter og lagrer et sterkt **Webhook Verify Token**. Åpne så [Meta for Developers](https://developers.facebook.com/apps/), kopier **App Secret** fra **Settings → Basic** og lagre det via **Edit Webhook Settings**.

### Abonner i Meta for Developers

I Meta-appen åpner du **WhatsApp → Configuration → Webhooks** og klikker **Configure**. Lim inn **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) og **Webhook Verify Token**, bekreft og abonner på feltet `messages`.
:::

OneUptime kontrollerer headeren `X-Hub-Signature-256` på hver innkommende `POST /api/notification/whatsapp/webhook`-forespørsel med **App Secret** og avviser usignerte eller ugyldige forespørsler. Se [Bak en VPN eller brannmur](/docs/self-hosted/behind-a-firewall#whatsapp) for brannmurmerknader.

## Feilsøking

:::details "Meta rejected this access token" eller utløpte token-feil
Midlertidige tokens fra Metas API Setup-side utløper etter 24 timer. Generer et permanent token for en **Admin** System User i Meta Business Manager med tillatelsene `whatsapp_business_messaging` og `whatsapp_business_management`, og klikk **Edit Credentials** for å oppdatere det.
:::

:::details "Template name does not exist in the translation" ved sending av test
Opprett `oneuptime_test_notification` (språk `en`) i Meta WhatsApp Manager og vent på godkjenning fra Meta. Lagre **Business Account ID** og klikk **Check Approval Status** for å bekrefte at Meta rapporterer den som **Approved**.
:::

:::details Teammedlemmer kan ikke legge til et WhatsApp-nummer i et prosjekt
WhatsApp er avslått som standard i hvert prosjekt. Be en Prosjekteier, en **Billing Admin** eller noen med **Manage Billing** om å slå på **WhatsApp** under **Prosjektinnstillinger → Varsler → Varslingskanaler**.
:::

:::details Leveringsstatus forblir på "Sent" i stedet for "Delivered" eller "Read"
Utvid **More settings** på **Administrasjonspanel → Innstillinger → WhatsApp** og kontroller at både **Webhook Verify Token** og **App Secret** er angitt, at serveren er tilgjengelig over offentlig HTTPS på `/api/notification/whatsapp/webhook`, og at Meta-appen abonnerer på webhook-feltet `messages`.
:::

## Neste steg

:::cards
- [Varslingsmetoder](/docs/notifications/notification-methods): Hvordan vaktpersonell legger til og bekrefter WhatsApp-numre.
- [Bak en VPN eller brannmur](/docs/self-hosted/behind-a-firewall#whatsapp): Hold OneUptime unna offentlig internett mens du sender WhatsApp-varsler.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Mål leveringsrater og feil for WhatsApp.
- [Telegram-integrasjon](/docs/self-hosted/telegram-integration): Koble til en Telegram-bot sammen med WhatsApp.
:::
