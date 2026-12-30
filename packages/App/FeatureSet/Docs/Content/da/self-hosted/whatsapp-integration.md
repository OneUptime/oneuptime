# WhatsApp-integration

Forbind din [Meta WhatsApp Business Platform](https://business.facebook.com/)-konto med din selvhostede OneUptime-server, så vagthavende modtager advarsler, hændelser og bekræftelseskoder på WhatsApp. Afsendelse af advarsler kræver kun to oplysninger — et permanent **Access Token** og dit numeriske **Phone Number ID** — og fungerer over udgående HTTPS uden indgående port.

:::cards
- [Forbind Meta WhatsApp](#forbind-meta-whatsapp): Opret et System User-token og bekræft legitimationsoplysninger i ét trin.
- [Godkend beskedskabeloner](#godkend-beskedskabeloner): Start med de to vigtigste skabeloner og tjek live godkendelsesstatus.
- [Send en testbesked](#send-en-testbesked): Bekræft levering med `oneuptime_test_notification`.
- [Aktivér WhatsApp for projekter](#aktivér-whatsapp-for-projekter): Slå WhatsApp til pr. projekt, så teammedlemmer kan bekræfte deres numre.
- [Leveringsstatus-webhooks (valgfrit)](#leveringsstatus-webhooks-valgfrit): Spor leveringskvitteringer (Delivered, Read og Failed) fra Meta.
- [Fejlfinding](#fejlfinding): Almindelige Meta WhatsApp-fejl og hvordan du løser dem.
:::

## Sådan fungerer det

```mermaid title="Afsendelse af alarmer og valgfrie leveringsopdateringer via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Udgående HTTPS<br/>(skabelonbesked)"| meta["Meta Graph API"]
    meta --> responder["Vagthavendes WhatsApp"]
    meta -.->|"Valgfrit signeret webhook<br/>(Delivered / Read / Failed)"| oneuptime
```

Hver udgående advarsel og bekræftelseskode sendes over udgående HTTPS fra OneUptime til `graph.facebook.com`. Meta kræver, at enhver virksomhedsinitieret WhatsApp-besked bruger en godkendt beskedskabelon. Leveringsstatus-webhooks er valgfrie: uden dem sendes advarsler stadig normalt, og ved at tilføje dem kan OneUptime registrere `Delivered`, `Read` og `Failed` i WhatsApp-loggene og på vagttidslinjer.

## Forbind Meta WhatsApp

:::steps
### Opret et System User-token i Meta Business Manager

Log ind på [Meta Business Manager](https://business.facebook.com/), åbn **Business Settings → Accounts → WhatsApp Accounts**, og vælg den konto, der ejer dit godkendte afsendernummer. Under **Business Settings → Users → System Users** opretter du en **Admin**-systembruger, tildeler den til WhatsApp Business-kontoen og genererer et permanent token med tilladelserne `whatsapp_business_messaging` og `whatsapp_business_management`.

### Kopiér Access Token og Phone Number ID

Kopiér det permanente **Access Token** og det numeriske **Phone Number ID** for dit afsendernummer fra Meta WhatsApp Manager. Sørg for at kopiere det numeriske **Phone Number ID**, ikke selve det formaterede telefonnummer.

### Forbind i Administrationspanelet

Åbn **Indstillinger → WhatsApp** i Administrationspanelet, indsæt **Access Token** og **Phone Number ID**, og klik på **Connect WhatsApp**.

OneUptime bekræfter begge oplysninger direkte mod Meta Graph API, før de gemmes. Hvis din server ikke kan nå `graph.facebook.com` ved lagring, skal du klikke på **Save credentials without verifying** under **Connect WhatsApp**.
:::

## Godkend beskedskabeloner

Meta blokerer enhver WhatsApp-skabelonbesked, indtil en skabelon med det nøjagtige navn, sprog (`en`) og variabelpladsholdere er godkendt i [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Start med disse to vigtigste skabeloner:

| Skabelonnavn | Kategori | Bruges til |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** på **Administrationspanel → Indstillinger → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-cifrede bekræftelseskoder når vagthavende tilføjer et WhatsApp-nummer |

På **Administrationspanel → Indstillinger → WhatsApp** vises begge vigtigste skabeloner i kortet **Message Templates** med kopieringsknapper til navn og brødtekst. Klik på **Browse All Templates** for at søge i og kopiere alle påkrævede vagt- og ejer-skabeloner.

### Tjek live godkendelsesstatus

Udvid **More settings**, klik på **Edit Meta IDs**, og gem dit numeriske **Business Account ID** (WABA ID) fra **Business Settings → Business Info** (eller **Business Settings → WhatsApp Accounts → Settings**). Klik derefter på **Check Approval Status** i **Message Templates** for at se antallet af Approved, Pending, Missing og Rejected direkte fra Meta Graph API.

## Send en testbesked

:::steps
### Bekræft at testskabelonen er godkendt

Sørg for, at `oneuptime_test_notification` er godkendt i Meta WhatsApp Manager.

### Send testen

Under **Send Test Message** indtaster du et modtagernummer i fuldt internationalt E.164-format (for eksempel `+11234567890`) og klikker på **Send Test Message**. Bekræft, at beskeden ankommer i WhatsApp.
:::

## Aktivér WhatsApp for projekter

:::steps
### Slå WhatsApp til i hvert projekt

WhatsApp er slået fra som standard i alle nye projekter. En Projektejer, en **Billing Admin** eller en bruger med **Manage Billing** slår **WhatsApp** til i **Projektindstillinger → Notifikationer → Notifikationskanaler**. En Projektadministrator kan ikke ændre denne indstilling.

### Vagthavende tilføjer og bekræfter deres numre

Teammedlemmer åbner **Brugerindstillinger → Notifikationsmetoder → WhatsApp**, klikker på **Add WhatsApp Number** og indtaster den 6-cifrede bekræftelseskode sendt via `oneuptime_verification_code`.

### Vælg hændelser og vagtregler

Når nummeret er bekræftet, tilføjes standardvagtregler med det samme. Vagthavende kan vælge, hvilke opdateringer der kommer på WhatsApp, under **Brugerindstillinger → Notifikationsindstillinger** og tilpasse deres eskaleringsstige under **Brugerindstillinger → Sådan når man mig**.
:::

## Leveringsstatus-webhooks (valgfrit)

Advarsler og bekræftelseskoder fungerer uden webhooks. Hvis din server kan nås over offentlig HTTPS, og du ønsker, at Meta rapporterer `Delivered`, `Read` og `Failed` tilbage til OneUptime:

:::steps
### Generér et Verify Token og gem dit App Secret

På **Administrationspanel → Indstillinger → WhatsApp** udvider du **More settings** nederst på siden. Klik på **Generate Verify Token**, så OneUptime opretter og gemmer et stærkt **Webhook Verify Token**. Åbn derefter [Meta for Developers](https://developers.facebook.com/apps/), kopiér dit **App Secret** fra **Settings → Basic**, og gem det via **Edit Webhook Settings**.

### Abonnér i Meta for Developers

I din Meta-app åbner du **WhatsApp → Configuration → Webhooks** og klikker på **Configure**. Indsæt **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) og dit **Webhook Verify Token**, bekræft abonnementet og abonnér på feltet `messages`.
:::

OneUptime kontrollerer headeren `X-Hub-Signature-256` på hver indgående `POST /api/notification/whatsapp/webhook`-forespørgsel med dit **App Secret** og afviser usignerede eller ugyldige forespørgsler. Se [Bag en VPN eller firewall](/docs/self-hosted/behind-a-firewall#whatsapp) for firewall-noter.

## Fejlfinding

:::details "Meta rejected this access token" eller udløbet token
Midlertidige tokens fra Metas API Setup-side udløber efter 24 timer. Generér et permanent token til en **Admin**-systembruger i Meta Business Manager med tilladelserne `whatsapp_business_messaging` og `whatsapp_business_management`, og klik på **Edit Credentials** for at opdatere det.
:::

:::details "Template name does not exist in the translation" ved afsendelse af test
Opret `oneuptime_test_notification` (sprog `en`) i Meta WhatsApp Manager og vent på Metas godkendelse. Gem dit **Business Account ID** og klik på **Check Approval Status** for at bekræfte, at Meta rapporterer den som **Approved**.
:::

:::details Teammedlemmer kan ikke tilføje et WhatsApp-nummer i et projekt
WhatsApp starter slået fra i hvert projekt. Bed en Projektejer, en **Billing Admin** eller en person med **Manage Billing** om at slå **WhatsApp** til under **Projektindstillinger → Notifikationer → Notifikationskanaler**.
:::

:::details Leveringsstatus forbliver på "Sent" i stedet for "Delivered" eller "Read"
Udvid **More settings** på **Administrationspanel → Indstillinger → WhatsApp** og bekræft, at både **Webhook Verify Token** og **App Secret** er angivet, at din server kan nås over offentlig HTTPS på `/api/notification/whatsapp/webhook`, og at din Meta-app abonnerer på webhook-feltet `messages`.
:::

## Næste skridt

:::cards
- [Notifikationsmetoder](/docs/notifications/notification-methods): Sådan tilføjer og bekræfter vagthavende WhatsApp-numre.
- [Bag en VPN eller firewall](/docs/self-hosted/behind-a-firewall#whatsapp): Hold OneUptime væk fra det offentlige internet, mens WhatsApp-advarsler sendes.
- [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics): Mål leveringsrater og fejl for WhatsApp.
- [Telegram-integration](/docs/self-hosted/telegram-integration): Forbind en Telegram-bot sammen med WhatsApp.
:::
