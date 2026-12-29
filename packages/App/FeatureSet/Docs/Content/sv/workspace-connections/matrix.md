# Matrix

Anslut OneUptime till valfri Matrix-homeserver (Synapse, Dendrite, Conduit) och suveräna Matrix-miljöer som Element, Tchap och BwMessenger. Skicka incidenter, larm, episoder, schemalagt underhåll, monitorer, SLO:er och jouruppdateringar till Matrix-rum, skapa automatiskt privata krisrum för incidenter, bjud in deltagare och agera på incidenter direkt från Matrix med botkommandon eller reaktioner.

:::cards
- [Anslut Matrix](#anslut-matrix): Skapa ett botkonto på din homeserver och anslut projektet.
- [Anslut ditt eget konto](#anslut-ditt-eget-matrix-konto): Koppla ditt Matrix-användar-ID för att köra botkommandon i eget namn.
- [Aviseringsregler](#aviseringsregler): Publicera i befintliga rum eller skapa ett eget rum per incident.
- [Botkommandon och Appservice](#botkommandon-och-appservice): Konfigurera Synapse eller Dendrite för `!ack`, `!resolve`, `!note` och emoji-reaktioner.
- [Nätverk, intern CA och E2EE](#nätverk-intern-ca-och-e2ee): Självhostat nätverk, egen CA-tillit och vägledning om rumskryptering.
:::

## Så fungerar det

```mermaid title="Från en händelse i OneUptime till ett Matrix-rum"
flowchart TB
    event["En incident, ett larm eller en händelse<br/>skapas eller ändras"] --> rules{"Aviseringsregler<br/>vars villkor matchar"}
    rules -->|"Skapa ett rum<br/>för varje"| own["Ett privat incidentrum<br/>med inbjudna deltagare"]
    rules -->|"Publicera i befintliga rum"| existing["Dina befintliga Matrix-rum"]
    own --> message["Formaterat meddelande via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Deltagaren svarar med !ack,<br/>!resolve, !note eller reagerar"| change["Appservice skickar händelsen<br/>till OneUptime som den användaren"]
```

Två anslutningar gör det möjligt:

- **Projektets anslutning**, konfigureras en gång: en dedikerad Matrix-botanvändare (t.ex. `@oneuptime-bot:matrix.internal.gov`) vars åtkomsttoken lagras krypterat i vila på OneUptime-servern. Den skickar meddelanden, skapar krisrum och bjuder in deltagare via Matrix standardiserade Client-Server API (`/_matrix/client/v3`).
- **Den personliga anslutningen**: varje deltagare kopplar sitt Matrix-användar-ID (`@alice:matrix.internal.gov`) via en verifieringslänk för engångsbruk i ett direktmeddelande. Inkommande kommandon och reaktioner körs med den deltagarens egna projektbehörigheter i OneUptime.

## Innan du börjar

- **En roll som får ansluta projektet:** **Projektägare**, **Projektadministratör** eller **Projektmedlem**. Att koppla från kräver **Projektägare** eller **Projektadministratör**.
- **En Matrix-homeserver** (Synapse, Dendrite, Conduit eller en hanterad Element-, Tchap- eller BwMessenger-server) där du kan skapa ett dedikerat botkonto och hämta dess åtkomsttoken.
- **Okrypterade incidentrum** (rekommenderas för botstyrda incidentrum) eller en lokal krypteringsproxy som Pantalaimon om din homeservers policy kräver E2EE i alla rum.

OneUptime kommunicerar direkt med din Matrix-homeserver utan några externa molnreläer eller beroenden av tredje part.

## Anslut Matrix

:::steps
### Skapa ett dedikerat botkonto på homeservern

Registrera en dedikerad botanvändare på din Matrix-homeserver (t.ex. `@oneuptime-bot:matrix.internal.gov`) och utfärda ett långlivat åtkomsttoken för den. Återanvänd inte ett personligt konto som tillhör en människa.

### Bjud in boten till befintliga rum

Bjud in botanvändaren till varje befintligt Matrix-rum som OneUptime ska publicera i. I rum som OneUptime skapar automatiskt per incident eller larm är boten redan rummets skapare och stannar kvar i rummet.

### Testa och anslut i OneUptime

Öppna **Projektinställningar** > **Arbetsyta** > **Matrix**. Klicka på **Testa anslutningen** för att verifiera din homeserver-URL (t.ex. `https://matrix.internal.gov`) och botens åtkomsttoken mot `/_matrix/client/v3/account/whoami` utan att spara. Klicka sedan på **Anslut Matrix**, fyll i homeserver-URL:en och botens åtkomsttoken och expandera vid behov **Fler fält** för att ställa in:

- **Standardinställning för rumsynlighet**: **Privat (endast inbjudan)** (standard) eller **Offentlig** för automatiska incidentrum.
- **Webbklient-URL**: din webb-URL för Element, Tchap eller BwMessenger (t.ex. `https://element.internal.gov`) så att knapparna **Öppna i Matrix** öppnar rum i din egen klient istället för `matrix.to`.
- **Appservice HS-token**: `hs_token` från din Matrix-Appservice-registrering om du vill ha inkommande botkommandon och emoji-reaktioner.

Tills en arbetsyta är ansluten innehåller avsnittet **Arbetsyta** i menyerna Incidenter, Larm, Schemalagt underhåll, Monitorer och Jour **Anslut en arbetsyta**, som också leder hit.

### Lägg till en aviseringsregel

Gå till **Incidenter** > **Arbetsyta** > **Matrix** (eller Larm, Monitorer, Jour, Schemalagt underhåll, Säkerhetshändelser eller SLOs) och skapa en regel. Avsnittet **Arbetsyta** visar bara de chattarbetsytor som ditt projekt har anslutit, så **Matrix** visas där så snart det är anslutet. Se [Aviseringsregler](#aviseringsregler).
:::

Botens åtkomsttoken och Appservice-`hs_token` lagras endast krypterat på OneUptime-servern och skickas aldrig tillbaka till webbläsaren.

## Anslut ditt eget Matrix-konto

Koppla ditt Matrix-användar-ID för att köra botkommandon (`!ack`, `!resolve`, `!note`) i eget namn och låta OneUptime bjuda in dig till automatiskt skapade incidentrum:

:::steps
### Begär en verifieringslänk

Öppna **Användarinställningar** > **Arbetsyta** > **Matrix**, klicka på **Anslut ditt Matrix-konto** och ange ditt fullständiga Matrix-användar-ID (t.ex. `@alice:matrix.internal.gov`).

### Öppna länken i dina direktmeddelanden i Matrix

OneUptime bjuder in dig till ett rum för direktmeddelanden och skickar en verifieringslänk där, varje länk i ett nytt rum. Öppna länken i samma webbläsare inom 15 minuter.
:::

Varje verifieringslänk kan bara användas en gång, är bunden till den webbläsarsession som begärde den och upphör att gälla efter 15 minuter. Ingen kan koppla någon annans Matrix-konto utan att kontrollera både OneUptime-sessionen och Matrix-kontot.

## Aviseringsregler

Matrix-aviseringsregler fungerar i alla sju produkter under **Arbetsyta** > **Matrix**: **Incidenter** (inklusive incidentepisoder och sammanfattningar), **Larm** (inklusive larmepisoder och sammanfattningar), **Schemalagt underhåll**, **Monitorer**, **Jour**, **Säkerhetshändelser** och **SLOs**. Se [Aviseringsregler](/docs/workspace-connections/slack#aviseringsregler) för alla detaljer om villkor och regler.

- **Befintliga rum**: ange rumsnamn, rumsalias (`#ops:matrix.internal.gov`) eller kanoniska rums-ID:n (`!roomid:matrix.internal.gov`) separerade med komma.
- **Automatiska incidentrum**: OneUptime skapar ett Matrix-rum per incident, larm, episod eller underhållshändelse med projektets standardinställning för rumsynlighet (som standard privat, endast inbjudan), bjuder in deltagare som har kopplat sina Matrix-konton och lägger till en knapp **Öppna i Matrix** samt ett medlemskort **Matrix-rum** på postens sida.
- **Rumsämnen**: ett rum som OneUptime skapar för en incident, ett larm, en episod eller en underhållshändelse säger i sitt ämne hur posten ligger till och ändras när den gör det, som en Slack-kanals ämne gör: se [Kanalämnen](/docs/workspace-connections/slack#kanalämnen). Om du vill lämna ämnet åt människor slår du av **Håll kanalens ämne uppdaterat** under **Fler fält** i regelns steg **Mål**.
- **Långa beskrivningar**: meddelandet som annonserar en post har med hela dess beskrivning. För att hålla långa beskrivningar utanför ett rum väljer du **De första raderna** eller **Ingen beskrivning** under **Beskrivning i meddelanden** i regeln: se [Beskrivningar i meddelanden](/docs/workspace-connections/slack#beskrivningar-i-meddelanden).
- **Formaterade meddelanden**: OneUptime skickar varje uppdatering med både `body` i ren text och rensad `org.matrix.custom.html` i `formatted_body`, och neutraliserar `@room` i citerade incidenttitlar eller -beskrivningar så att obetrodd text aldrig aviserar ett helt rum.

## Botkommandon och Appservice

Registrera OneUptime som Matrix Application Service (Appservice) i Synapse eller Dendrite för att låta deltagare bekräfta, lösa eller kommentera incidenter direkt från Matrix-rum.

### Kommandon och reaktioner som stöds

I alla Matrix-rum som har skapats av eller kopplats till en incident, ett larm, en incidentepisod eller en larmepisod:

| Åtgärd i Matrix | Vad OneUptime gör |
| --- | --- |
| `!ack` eller `!acknowledge` | Bekräftar den kopplade incidenten, larmet eller episoden som avsändaren. |
| `!resolve` | Löser den kopplade incidenten, larmet eller episoden som avsändaren. |
| `!note <message>` | Lägger till en privat intern anteckning på den kopplade incidenten, larmet eller episoden. |
| `!help` | Publicerar listan över kommandon som stöds i rummet. |
| Reagera med 👀 eller 👍 | Bekräftar den kopplade incidenten, larmet eller episoden. |
| Reagera med ✅ | Löser den kopplade incidenten, larmet eller episoden. |

### Synapse Appservice-registrering

Skapa ett slumpmässigt `as_token` och `hs_token`, spara registreringsfilen på Synapse-värden och ange samma `hs_token` under **Fler fält** i **Projektinställningar** > **Arbetsyta** > **Matrix**:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Referera till filen i Synapses `homeserver.yaml` under `app_service_config_files` och ladda om Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifierar Appservice-`hs_token` vid varje `PUT /_matrix/app/v1/transactions/:txnId`-begäran med en jämförelse i konstant tid, deduplicerar transaktions-ID:n, ignorerar händelser som boten själv har skickat för att förhindra loopar och tillämpar de OneUptime-projektbehörigheter som är kopplade till avsändaren innan någon incident eller något larm ändras.

## Nätverk, intern CA och E2EE

- **Privata nätverk och air-gapped miljöer**: OneUptime ansluter direkt via HTTPS till din Matrix-homeserver. På självhostade installationer som ansluter till RFC 1918-/interna homeservrar sätter du `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` eller lägger till din homeservers värd i `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Intern företags-PKI / egen CA**: Om din Matrix-homeserver använder certifikat som utfärdats av en intern certifikatutfärdare konfigurerar du `ssl.trustedCaBundle` i Helm eller `NODE_EXTRA_CA_CERTS` i Docker Compose. OneUptimes utgående Matrix-klient litar automatiskt på ditt konfigurerade CA-paket. Se [Air-Gapped Installation](/docs/installation/air-gapped).
- **End-to-end-kryptering (E2EE)**: Matrix standardiserade Client-Server API skickar `m.room.message`-händelser i klartext. Inaktivera rumskrypteringen i de incidentrum som skapas för OneUptime, så att boten kan läsa och skicka direkt utan hantering av enhetsnycklar. Om din säkerhetspolicy kräver E2EE i alla rum (t.ex. i strikta Tchap- eller BwMessenger-utrymmen) placerar du [Pantalaimon](https://github.com/matrix-org/pantalaimon) som en E2EE-medveten omvänd proxy mellan OneUptime och din homeserver och låter OneUptimes **Homeserver-URL** peka på Pantalaimon.

## Felsökning

| Vad du ser | Vad du gör |
| --- | --- |
| **Testa anslutningen** misslyckas med `401` / `M_UNKNOWN_TOKEN` | Skapa ett nytt bottoken på homeservern och anslut igen under **Projektinställningar** > **Arbetsyta** > **Matrix**. |
| Meddelanden misslyckas med `403` / `M_FORBIDDEN` | Bjud in botanvändaren till Matrix-rummet som ska ta emot inläggen, eller kontrollera rummets behörighetsnivåer så att boten får skicka `m.room.message`-händelser och bjuda in användare. |
| TLS-certifikatfel mot intern homeserver | Lägg till ditt interna CA-certifikat i `ssl.trustedCaBundle` (Helm) eller `NODE_EXTRA_CA_CERTS` (Docker Compose) och starta om OneUptime. |
| Botkommandon (`!ack`, `!resolve`, `!note`) svarar inte | Kontrollera att Appservice-`url` och `hs_token` stämmer med **Projektinställningar** > **Arbetsyta** > **Matrix**, se till att Synapse kan nå OneUptime via HTTPS och bekräfta att deltagaren har kopplat sitt Matrix-användar-ID under **Användarinställningar** > **Arbetsyta** > **Matrix**. |
| Meddelanden går inte att dekryptera | Incidentrum som boten publicerar direkt i måste vara okrypterade, eller så måste trafiken gå via en E2EE-daemon som Pantalaimon. |

## Nästa steg

:::cards
- [Slack](/docs/workspace-connections/slack): Fullständig guide till villkor i aviseringsregler för arbetsytor och till sammanfattningar.
- [Mattermost](/docs/workspace-connections/mattermost): Referens för självhostad chattintegration.
- [Air-Gapped Installation](/docs/installation/air-gapped): Köra OneUptime offline med intern PKI och privata register.
:::
