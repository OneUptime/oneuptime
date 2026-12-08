# Matrix

Forbind OneUptime til enhver Matrix-homeserver (Synapse, Dendrite, Conduit) og suveræne Matrix-miljøer som Element, Tchap og BwMessenger. Send hændelser, advarsler, episoder, planlagt vedligeholdelse, monitorer, SLO'er og vagtopdateringer til Matrix-rum, opret automatisk private hændelsesrum og reager med botkommandoer eller reaktioner.

:::cards
- [Forbind Matrix](#forbind-matrix): Opret en botkonto på din homeserver og forbind projektet.
- [Forbind din egen konto](#forbind-din-egen-matrix-konto): Tilknyt dit Matrix-bruger-id for at køre kommandoer som dig selv.
- [Notifikationsregler](#notifikationsregler): Send til eksisterende rum eller opret et dedikeret rum pr. hændelse.
- [Botkommandoer og Appservice](#botkommandoer-og-appservice): Konfigurer Synapse eller Dendrite til `!ack`, `!resolve`, `!note` og reaktioner.
- [Netværk, intern CA og E2EE](#netværk-intern-ca-og-e2ee): Selvhostet netværk, egen CA-tillid og rumkryptering.
:::

## Sådan fungerer det

```mermaid title="Fra en hændelse i OneUptime til et Matrix-rum"
flowchart TB
    event["Hændelse, alarm eller event<br/>oprettes eller ændres"] --> rules{"Matchende<br/>notifikationsregler"}
    rules -->|"Opret et rum<br/>til hver"| own["Privat hændelsesrum<br/>med inviteret team"]
    rules -->|"Send til eksisterende<br/>rum"| existing["Eksisterende Matrix-rum"]
    own --> message["Formateret besked via<br/>Client-Server API v3"]
    existing --> message
    message -->|"Svar med !ack, !resolve,<br/>!note eller reaktion"| change["Appservice sender handling<br/>til OneUptime som brugeren"]
```

To forbindelser får det hele til at fungere:

- **Projektets forbindelse**, opsat én gang: en dedikeret Matrix-bot (f.eks. `@oneuptime-bot:matrix.internal.gov`) med adgangstoken gemt krypteret på OneUptime-serveren. Den sender beskeder, opretter rum og inviterer deltagere via `/_matrix/client/v3`.
- **Den personlige forbindelse**: hvert medlem knytter sit Matrix-bruger-id (`@alice:matrix.internal.gov`) via et engangslink i en direkte besked. Kommandoer og reaktioner kører med medlemmets egne projektrettigheder.

## Før du begynder

- **Påkrævet rolle:** **Project Owner**, **Project Admin** eller **Project Member**. Afbrydelse kræver **Project Owner** eller **Project Admin**.
- **En Matrix-homeserver** (Synapse, Dendrite, Conduit eller en Element-, Tchap- eller BwMessenger-instans) hvor du kan oprette en botkonto og et adgangstoken.
- **Ukrypterede hændelsesrum** (anbefalet til bot-rum) eller en lokal proxy som Pantalaimon, hvis politikken kræver E2EE i alle rum.

OneUptime taler direkte med din Matrix-homeserver uden eksterne cloud-relæer.

## Forbind Matrix

:::steps
### Opret en dedikeret botkonto på homeserveren

Registrer en dedikeret botbruger (f.eks. `@oneuptime-bot:matrix.internal.gov`) og udsted et langtidsholdbart adgangstoken. Genbrug ikke en personlig konto.

### Inviter botten til eksisterende rum

Inviter botten til alle eksisterende Matrix-rum, som OneUptime skal sende til. For automatisk oprettede rum er botten allerede opretter og bliver i rummet.

### Test og forbind i OneUptime

Åbn **Projektindstillinger** > **Arbejdsområde** > **Matrix**. Klik på **Test forbindelse** for at kontrollere homeserver-URL (`https://matrix.internal.gov`) og token via `/_matrix/client/v3/account/whoami` uden at gemme. Klik derefter på **Forbind Matrix**, indtast URL og token, og udvid eventuelt **Flere felter**:

- **Standard synlighed for rum**: **Privat (kun ved invitation)** (standard) eller **Offentlig** til automatiske hændelsesrum.
- **Webklient-URL**: web-URL til Element, Tchap eller BwMessenger (`https://element.internal.gov`), så **Åbn i Matrix** åbner din egen klient i stedet for `matrix.to`.
- **Appservice HS-token**: `hs_token` fra din Appservice-registrering til indgående botkommandoer og reaktioner.

Indtil et workspace er forbundet, indeholder sektionen **Arbejdsområde** i menuerne Hændelser, Advarsler, Planlagt vedligeholdelse, Monitorer og Vagt **Forbind et arbejdsområde**, som også fører hertil.

### Tilføj en notifikationsregel

Gå til **Hændelser** > **Arbejdsområde** > **Matrix** (eller Advarsler, Monitorer, Vagtplan, Vedligeholdelse, Sikkerhedshændelser eller SLO'er) og opret en regel. Sektionen **Arbejdsområde** viser kun de chat-workspaces, dit projekt har forbundet, så **Matrix** vises der, så snart det er forbundet. Se [Notifikationsregler](#notifikationsregler).
:::

Bottens adgangstoken og Appservice-`hs_token` gemmes kun krypteret på OneUptime-serveren og sendes aldrig tilbage til browseren.

## Forbind din egen Matrix-konto

For at køre botkommandoer (`!ack`, `!resolve`, `!note`) som dig selv og blive inviteret til nye hændelsesrum skal du tilknytte dit Matrix-bruger-id:

:::steps
### Anmod om et bekræftelseslink

Åbn **Brugerindstillinger** > **Arbejdsområde** > **Matrix**, klik på **Forbind din Matrix-konto** og indtast dit fulde Matrix-bruger-id (`@alice:matrix.internal.gov`).

### Åbn linket fra dine direkte beskeder i Matrix

OneUptime sender en direkte besked med et bekræftelseslink. Åbn linket i samme browser inden for 15 minutter.
:::

Hvert link kan kun bruges én gang, er bundet til browsersessionen og udløber efter 15 minutter.

## Notifikationsregler

Matrix-regler virker i alle syv produkter under **Arbejdsområde** > **Matrix**: **Hændelser**, **Alarmer**, **Planlagt vedligeholdelse**, **Monitorer**, **Vagtplan**, **Sikkerhedshændelser** og **SLO'er**. Se [Notifikationsregler](/docs/workspace-connections/slack#notifikationsregler).

- **Eksisterende rum**: angiv rumnavne, aliaser (`#ops:matrix.internal.gov`) eller kanoniske rum-id'er (`!roomid:matrix.internal.gov`) adskilt med komma.
- **Automatiske hændelsesrum**: OneUptime opretter et rum pr. hændelse, advarsel, episode eller vedligeholdelseshændelse, inviterer tilknyttede deltagere og viser **Åbn i Matrix** samt kortet **Matrix-rum**.
- **Formaterede beskeder**: OneUptime sender både ren tekst (`body`) og renset `org.matrix.custom.html` (`formatted_body`) og neutraliserer `@room` i citerede tekster.

## Botkommandoer og Appservice

Registrer OneUptime som Matrix Application Service (Appservice) i Synapse eller Dendrite for at anerkende, løse eller kommentere hændelser direkte fra Matrix.

### Understøttede kommandoer og reaktioner

I ethvert Matrix-rum tilknyttet en hændelse, advarsel eller episode:

| Handling i Matrix | Virkning i OneUptime |
| --- | --- |
| `!ack` / `!acknowledge` | Anerkender den tilknyttede hændelse, advarsel eller episode som afsenderen. |
| `!resolve` | Løser den tilknyttede hændelse, advarsel eller episode som afsenderen. |
| `!note <message>` | Tilføjer en privat intern note til det tilknyttede element. |
| `!help` | Sender listen over understøttede kommandoer til rummet. |
| 👀 / 👍 | Anerkender den tilknyttede hændelse, advarsel eller episode. |
| ✅ | Løser den tilknyttede hændelse, advarsel eller episode. |

### Synapse Appservice-registrering

Generer tilfældigt `as_token` og `hs_token`, gem registreringsfilen på din Synapse-vært og indtast samme `hs_token` under **Flere felter** i **Projektindstillinger** > **Arbejdsområde** > **Matrix**:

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

Henvis til filen i `homeserver.yaml` under `app_service_config_files` og genindlæs Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime kontrollerer `hs_token` i konstant tid på hver `PUT /_matrix/app/v1/transactions/:txnId`, deduplicerer transaktions-id'er, ignorerer egne botbegivenheder og håndhæver brugerens projekttilladelser.

## Netværk, intern CA og E2EE

- **Private netværk og air-gapped drift**: OneUptime forbinder direkte over HTTPS til din homeserver. Til interne RFC 1918-adresser sættes `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` eller værten tilføjes `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Intern Enterprise-PKI / egen CA**: Bruger din homeserver en intern CA, konfigureres `ssl.trustedCaBundle` i Helm eller `NODE_EXTRA_CA_CERTS` i Docker Compose. Se [Air-Gapped Installation](/docs/installation/air-gapped).
- **End-to-end-kryptering (E2EE)**: Standard Client-Server API sender uklare `m.room.message`-events. Slå kryptering fra i bot-hændelsesrum eller brug [Pantalaimon](https://github.com/matrix-org/pantalaimon) som E2EE-proxy.

## Fejlfinding

| Hvad du ser | Hvad du gør |
| --- | --- |
| **Test forbindelse** fejler med `401` / `M_UNKNOWN_TOKEN` | Opret et nyt bottoken på homeserveren og forbind igen under **Projektindstillinger** > **Arbejdsområde** > **Matrix**. |
| Beskeder fejler med `403` / `M_FORBIDDEN` | Inviter botten ind i rummet og kontroller tilladelserne til at sende beskeder og invitere brugere. |
| TLS-certifikatfejl mod intern homeserver | Tilføj dit interne CA-certifikat i `ssl.trustedCaBundle` (Helm) eller `NODE_EXTRA_CA_CERTS` (Docker Compose) og genstart OneUptime. |
| Kommandoer (`!ack`, `!resolve`, `!note`) svarer ikke | Bekræft at `url` og `hs_token` matcher, at Synapse kan nå OneUptime via HTTPS, og at brugeren har tilknyttet sit Matrix-id under **Brugerindstillinger** > **Arbejdsområde** > **Matrix**. |
| Beskeder kan ikke dekrypteres | Hændelsesrum til direkte bot-postering skal være ukrypterede eller gå gennem en E2EE-proxy som Pantalaimon. |

## Næste trin

:::cards
- [Slack](/docs/workspace-connections/slack): Komplet guide til betingelser og oversigter i arbejdsområderegler.
- [Mattermost](/docs/workspace-connections/mattermost): Reference for selvhostet chatintegration.
- [Air-Gapped Installation](/docs/installation/air-gapped): Kør OneUptime offline med intern PKI og private registries.
:::
