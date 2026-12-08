# Matrix

Anslut OneUptime till valfri Matrix-homeserver (Synapse, Dendrite, Conduit) och suveräna Matrix-miljöer som Element, Tchap och BwMessenger. Skicka incidenter, larm, episoder, schemalagt underhåll, monitorer, SLO:er och jouruppdateringar till Matrix-rum, skapa automatiskt privata incidentrum och agera med botkommandon eller reaktioner.

:::cards
- [Anslut Matrix](#anslut-matrix): Skapa ett botkonto på din homeserver och anslut projektet.
- [Anslut ditt eget konto](#anslut-ditt-eget-matrix-konto): Koppla ditt Matrix-användar-ID för att köra kommandon i eget namn.
- [Aviseringsregler](#aviseringsregler): Publicera i befintliga rum eller skapa ett eget rum per incident.
- [Botkommandon och Appservice](#botkommandon-och-appservice): Konfigurera Synapse eller Dendrite för `!ack`, `!resolve`, `!note` och reaktioner.
- [Nätverk, intern CA och E2EE](#nätverk-intern-ca-och-e2ee): Självhostat nätverk, egen CA-tillit och rumskryptering.
:::

## Så fungerar det

```mermaid title="Från en händelse i OneUptime till ett Matrix-rum"
flowchart TB
    event["Incident, larm eller händelse<br/>skapas eller ändras"] --> rules{"Matchande<br/>aviseringsregler"}
    rules -->|"Skapa ett rum<br/>för varje"| own["Privat incidentrum<br/>med inbjudet team"]
    rules -->|"Publicera i befintliga<br/>rum"| existing["Befintliga Matrix-rum"]
    own --> message["Formaterat meddelande via<br/>Client-Server API v3"]
    existing --> message
    message -->|"Svara med !ack, !resolve,<br/>!note eller reaktion"| change["Appservice skickar åtgärd<br/>till OneUptime som användaren"]
```

Två anslutningar gör det möjligt:

- **Projektets anslutning**, konfigureras en gång: en dedikerad Matrix-bot (t.ex. `@oneuptime-bot:matrix.internal.gov`) vars åtkomsttoken lagras krypterat på OneUptime-servern. Den skickar meddelanden, skapar rum och bjuder in deltagare via `/_matrix/client/v3`.
- **Den personliga anslutningen**: varje medlem kopplar sitt Matrix-användar-ID (`@alice:matrix.internal.gov`) via en engångslänk i ett direktmeddelande. Kommandon och reaktioner körs med medlemmens egna projektbehörigheter.

## Innan du börjar

- **Roll som krävs:** **Project Owner**, **Project Admin** eller **Project Member**. Frånkoppling kräver **Project Owner** eller **Project Admin**.
- **En Matrix-homeserver** (Synapse, Dendrite, Conduit eller en Element-, Tchap- eller BwMessenger-server) där du kan skapa ett botkonto och ett åtkomsttoken.
- **Okrypterade incidentrum** (rekommenderas för botstyrda rum) eller en lokal proxy som Pantalaimon om policyn kräver E2EE i alla rum.

OneUptime kommunicerar direkt med din Matrix-homeserver utan externa molnreläer.

## Anslut Matrix

:::steps
### Skapa ett dedikerat botkonto på homeservern

Registrera en dedikerad botanvändare (t.ex. `@oneuptime-bot:matrix.internal.gov`) och skapa ett långlivat åtkomsttoken. Återanvänd inte ett personligt konto.

### Bjud in boten till befintliga rum

Bjud in boten till varje befintligt Matrix-rum som OneUptime ska publicera i. För automatiskt skapade rum är boten redan skapare och stannar kvar.

### Testa och anslut i OneUptime

Öppna **Projektinställningar** > **Arbetsyta** > **Matrix**. Klicka på **Testa anslutning** för att verifiera homeserver-URL (`https://matrix.internal.gov`) och token via `/_matrix/client/v3/account/whoami` utan att spara. Klicka sedan på **Anslut Matrix**, fyll i URL och token och expandera vid behov **Fler fält**:

- **Standardinställning för rumsynlighet**: **Privat (endast inbjudan)** (standard) eller **Offentlig** för automatiska incidentrum.
- **Webbklient-URL**: webb-URL för Element, Tchap eller BwMessenger (`https://element.internal.gov`) så att **Öppna i Matrix** öppnar din klient istället för `matrix.to`.
- **Appservice HS-token**: `hs_token` från din Appservice-registrering för inkommande botkommandon och reaktioner.

Tills en arbetsyta är ansluten innehåller avsnittet **Arbetsyta** i menyerna Incidenter, Larm, Schemalagt underhåll, Monitorer och Jour **Anslut en arbetsyta**, som också leder hit.

### Lägg till en aviseringsregel

Gå till **Incidenter** > **Arbetsyta** > **Matrix** (eller Larm, Monitorer, Jour, Schemalagt underhåll, Säkerhetshändelser eller SLO:er) och skapa en regel. Avsnittet **Arbetsyta** visar bara de chattarbetsytor som ditt projekt har anslutit, så **Matrix** visas där så snart det är anslutet. Se [Aviseringsregler](#aviseringsregler).
:::

Botens åtkomsttoken och Appservice-`hs_token` lagras endast krypterat på OneUptime-servern och skickas aldrig tillbaka till webbläsaren.

## Anslut ditt eget Matrix-konto

Koppla ditt Matrix-användar-ID för att köra botkommandon (`!ack`, `!resolve`, `!note`) i eget namn och bli inbjuden till nya incidentrum:

:::steps
### Begär en verifieringslänk

Öppna **Användarinställningar** > **Arbetsyta** > **Matrix**, klicka på **Anslut ditt Matrix-konto** och ange ditt fullständiga Matrix-användar-ID (`@alice:matrix.internal.gov`).

### Öppna länken i dina direktmeddelanden i Matrix

OneUptime skickar ett direktmeddelande med en verifieringslänk. Öppna den i samma webbläsare inom 15 minuter.
:::

Varje länk fungerar en gång, är bunden till webbläsarsessionen och upphör efter 15 minuter.

## Aviseringsregler

Matrix-regler fungerar i alla sju produkter under **Arbetsyta** > **Matrix**: **Incidenter**, **Larm**, **Schemalagt underhåll**, **Monitorer**, **Jour**, **Säkerhetshändelser** och **SLO:er**. Se [Aviseringsregler](/docs/workspace-connections/slack#aviseringsregler).

- **Befintliga rum**: ange rumsnamn, alias (`#ops:matrix.internal.gov`) eller kanoniska rums-ID:n (`!roomid:matrix.internal.gov`) separerade med komma.
- **Automatiska incidentrum**: OneUptime skapar ett rum per incident, larm, episod eller underhållshändelse, bjuder in kopplade medlemmar och visar **Öppna i Matrix** och kortet **Matrix-rum**.
- **Formaterade meddelanden**: OneUptime skickar ren text (`body`) och rensad `org.matrix.custom.html` (`formatted_body`) samt neutraliserar `@room` i citerad text.

## Botkommandon och Appservice

Registrera OneUptime som Matrix Application Service (Appservice) i Synapse eller Dendrite för att bekräfta, lösa eller kommentera incidenter direkt från Matrix.

### Kommandon och reaktioner som stöds

I alla Matrix-rum kopplade till en incident, ett larm eller en episod:

| Åtgärd i Matrix | Vad OneUptime gör |
| --- | --- |
| `!ack` / `!acknowledge` | Bekräftar den kopplade incidenten, larmet eller episoden som avsändaren. |
| `!resolve` | Löser den kopplade incidenten, larmet eller episoden som avsändaren. |
| `!note <message>` | Lägger till en privat intern anteckning på det kopplade objektet. |
| `!help` | Publicerar listan över kommandon som stöds i rummet. |
| 👀 / 👍 | Bekräftar den kopplade incidenten, larmet eller episoden. |
| ✅ | Löser den kopplade incidenten, larmet eller episoden. |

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

Referera till filen i `homeserver.yaml` under `app_service_config_files` och ladda om Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifierar `hs_token` i konstant tid på varje `PUT /_matrix/app/v1/transactions/:txnId`, deduplicerar transaktions-ID:n, ignorerar botens egna händelser och tillämpar användarens projektbehörigheter.

## Nätverk, intern CA och E2EE

- **Privata nätverk och air-gapped miljöer**: OneUptime ansluter direkt via HTTPS till din homeserver. För interna RFC 1918-servrar sätter du `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` eller lägger till värden i `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Intern företags-PKI / egen CA**: Om homeservern använder en intern CA konfigurerar du `ssl.trustedCaBundle` i Helm eller `NODE_EXTRA_CA_CERTS` i Docker Compose. Se [Air-Gapped Installation](/docs/installation/air-gapped).
- **End-to-end-kryptering (E2EE)**: Standard Client-Server API skickar okrypterade `m.room.message`-händelser. Inaktivera kryptering för bot-incidentrum eller använd [Pantalaimon](https://github.com/matrix-org/pantalaimon) som E2EE-proxy.

## Felsökning

| Vad du ser | Vad du gör |
| --- | --- |
| **Testa anslutning** misslyckas med `401` / `M_UNKNOWN_TOKEN` | Skapa ett nytt bottoken på homeservern och anslut igen under **Projektinställningar** > **Arbetsyta** > **Matrix**. |
| Meddelanden misslyckas med `403` / `M_FORBIDDEN` | Bjud in boten i rummet och kontrollera behörigheterna för att skicka meddelanden och bjuda in användare. |
| TLS-certifikatfel mot intern homeserver | Lägg till ditt interna CA-certifikat i `ssl.trustedCaBundle` (Helm) eller `NODE_EXTRA_CA_CERTS` (Docker Compose) och starta om OneUptime. |
| Kommandon (`!ack`, `!resolve`, `!note`) svarar inte | Kontrollera att `url` och `hs_token` stämmer, att Synapse når OneUptime via HTTPS och att användaren kopplat sitt Matrix-ID under **Användarinställningar** > **Arbetsyta** > **Matrix**. |
| Meddelanden går inte att dekryptera | Incidentrum för direkt botpublicering måste vara okrypterade eller gå via en E2EE-proxy som Pantalaimon. |

## Nästa steg

:::cards
- [Slack](/docs/workspace-connections/slack): Fullständig guide till villkor och sammanfattningar för arbetsyteregler.
- [Mattermost](/docs/workspace-connections/mattermost): Referens för självhostad chattintegration.
- [Air-Gapped Installation](/docs/installation/air-gapped): Köra OneUptime offline med intern PKI och privata register.
:::
