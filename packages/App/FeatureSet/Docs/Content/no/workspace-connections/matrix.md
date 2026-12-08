# Matrix

Koble OneUptime til enhver Matrix-homeserver (Synapse, Dendrite, Conduit) og suverene Matrix-miljøer som Element, Tchap og BwMessenger. Publiser hendelser, varsler, episoder, planlagt vedlikehold, monitorer, SLO-er og vaktoppdateringer i Matrix-rom, opprett automatisk private hendelsesrom og handle med botkommandoer eller reaksjoner.

:::cards
- [Koble til Matrix](#koble-til-matrix): Opprett en botkonto på homeserveren din og koble til prosjektet.
- [Koble til din egen konto](#koble-til-din-egen-matrix-konto): Knytt Matrix-bruker-ID-en din for å kjøre kommandoer som deg selv.
- [Varslingsregler](#varslingsregler): Publiser i eksisterende rom eller opprett et eget rom per hendelse.
- [Botkommandoer og Appservice](#botkommandoer-og-appservice): Konfigurer Synapse eller Dendrite for `!ack`, `!resolve`, `!note` og reaksjoner.
- [Nettverk, intern CA og E2EE](#nettverk-intern-ca-og-e2ee): Selvhostet nettverk, egen CA-tillit og romkryptering.
:::

## Slik fungerer det

```mermaid title="Fra en hendelse i OneUptime til et Matrix-rom"
flowchart TB
    event["Hendelse, varsel eller event<br/>opprettes eller endres"] --> rules{"Matchende<br/>varslingsregler"}
    rules -->|"Opprett et rom<br/>for hver"| own["Privat hendelsesrom<br/>med invitert team"]
    rules -->|"Publiser i eksisterende<br/>rom"| existing["Eksisterende Matrix-rom"]
    own --> message["Formatert melding via<br/>Client-Server API v3"]
    existing --> message
    message -->|"Svar med !ack, !resolve,<br/>!note eller reaksjon"| change["Appservice sender handling<br/>til OneUptime som brukeren"]
```

To tilkoblinger får dette til å fungere:

- **Prosjektets tilkobling**, satt opp én gang: en dedikert Matrix-bot (f.eks. `@oneuptime-bot:matrix.internal.gov`) med tilgangstoken lagret kryptert på OneUptime-serveren. Den publiserer meldinger, oppretter rom og inviterer deltakere via `/_matrix/client/v3`.
- **Den personlige tilkoblingen**: hvert medlem knytter Matrix-bruker-ID-en sin (`@alice:matrix.internal.gov`) via en engangslenke i direktemelding. Kommandoer og reaksjoner kjører med medlemmets egne prosjekttillatelser.

## Før du begynner

- **Påkrevd rolle:** **Project Owner**, **Project Admin** eller **Project Member**. Frakobling krever **Project Owner** eller **Project Admin**.
- **En Matrix-homeserver** (Synapse, Dendrite, Conduit eller en Element-, Tchap- eller BwMessenger-server) der du kan opprette en botkonto og et tilgangstoken.
- **Ukrypterte hendelsesrom** (anbefalt for botstyrte rom) eller en lokal proxy som Pantalaimon hvis policy krever E2EE i alle rom.

OneUptime kommuniserer direkte med din Matrix-homeserver uten eksterne skyreléer.

## Koble til Matrix

:::steps
### Opprett en dedikert botkonto på homeserveren

Registrer en dedikert botbruker (f.eks. `@oneuptime-bot:matrix.internal.gov`) og opprett et langsiktig tilgangstoken. Ikke bruk en personlig konto.

### Inviter boten til eksisterende rom

Inviter boten til hvert eksisterende Matrix-rom der OneUptime skal publisere. For automatisk opprettede rom er boten allerede oppretter og forblir medlem.

### Test og koble til i OneUptime

Åpne **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**. Klikk **Test tilkobling** for å verifisere homeserver-URL (`https://matrix.internal.gov`) og token mot `/_matrix/client/v3/account/whoami` uten å lagre. Klikk deretter **Koble til Matrix**, fyll inn URL og token, og utvid eventuelt **Flere felter**:

- **Standard romsynlighet**: **Privat (kun ved invitasjon)** (standard) eller **Offentlig** for automatisk opprettede hendelsesrom.
- **Nettklient-URL**: nett-URL for Element, Tchap eller BwMessenger (`https://element.internal.gov`) slik at **Åpne i Matrix** åpner din klient i stedet for `matrix.to`.
- **Appservice HS-token**: `hs_token` fra Appservice-registreringen for innkommende botkommandoer og reaksjoner.

Til et workspace er koblet til, inneholder seksjonen **Arbeidsområde** i menyene Hendelser, Varsler, Planlagt vedlikehold, Monitorer og Vakt **Koble til et arbeidsområde**, som også fører hit.

### Legg til en varslingsregel

Gå til **Hendelser** > **Arbeidsområde** > **Matrix** (eller Varsler, Monitorer, Vaktordning, Vedlikehold, Sikkerhetshendelser eller SLO-er) og opprett en regel. Seksjonen **Arbeidsområde** viser bare chat-workspacene prosjektet ditt har koblet til, så **Matrix** vises der så snart det er koblet til. Se [Varslingsregler](#varslingsregler).
:::

Botens tilgangstoken og Appservice-`hs_token` lagres kun kryptert på OneUptime-serveren og returneres aldri til nettleseren.

## Koble til din egen Matrix-konto

For å kjøre botkommandoer (`!ack`, `!resolve`, `!note`) som deg selv og bli invitert til nye hendelsesrom, knytter du Matrix-bruker-ID-en din:

:::steps
### Be om en bekreftelseslenke

Åpne **Brukerinnstillinger** > **Arbeidsområde** > **Matrix**, klikk **Koble til Matrix-kontoen din** og skriv inn hele Matrix-bruker-ID-en (`@alice:matrix.internal.gov`).

### Åpne lenken fra direktemeldingene dine i Matrix

OneUptime sender en direktemelding med en bekreftelseslenke. Åpne lenken i samme nettleser innen 15 minutter.
:::

Hver lenke fungerer én gang, er bundet til nettleserøkten og utløper etter 15 minutter.

## Varslingsregler

Matrix-varslingsregler fungerer i alle syv produktene under **Arbeidsområde** > **Matrix**: **Hendelser**, **Varsler**, **Planlagt vedlikehold**, **Monitorer**, **Vaktordning**, **Sikkerhetshendelser** og **SLO-er**. Se [Varslingsregler](/docs/workspace-connections/slack#varslingsregler).

- **Eksisterende rom**: skriv inn romnavn, aliaser (`#ops:matrix.internal.gov`) eller rom-ID-er (`!roomid:matrix.internal.gov`) adskilt med komma.
- **Automatiske hendelsesrom**: OneUptime oppretter et rom per hendelse, varsel, episode eller vedlikeholdshendelse, inviterer tilknyttede deltakere og viser **Åpne i Matrix** og **Matrix-rom**-kortet.
- **Formaterte meldinger**: OneUptime sender ren tekst (`body`) og renset `org.matrix.custom.html` (`formatted_body`) og nøytraliserer `@room` i sitert tekst.

## Botkommandoer og Appservice

Registrer OneUptime som Matrix Application Service (Appservice) i Synapse eller Dendrite for å bekrefte, løse eller kommentere hendelser direkte fra Matrix.

### Støttede kommandoer og reaksjoner

I ethvert Matrix-rom knyttet til en hendelse, et varsel eller en episode:

| Handling i Matrix | Hva OneUptime gjør |
| --- | --- |
| `!ack` / `!acknowledge` | Bekrefter tilknyttet hendelse, varsel eller episode som avsenderen. |
| `!resolve` | Løser tilknyttet hendelse, varsel eller episode som avsenderen. |
| `!note <message>` | Legger til et privat internt notat på det tilknyttede elementet. |
| `!help` | Publiserer listen over støttede kommandoer i rommet. |
| 👀 / 👍 | Bekrefter tilknyttet hendelse, varsel eller episode. |
| ✅ | Løser tilknyttet hendelse, varsel eller episode. |

### Synapse Appservice-registrering

Generer tilfeldig `as_token` og `hs_token`, lagre registreringsfilen på Synapse-verten og legg inn samme `hs_token` under **Flere felter** i **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**:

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

Vis til filen i `homeserver.yaml` under `app_service_config_files` og last inn Synapse på nytt:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifiserer `hs_token` i konstant tid på hver `PUT /_matrix/app/v1/transactions/:txnId`, dedupliserer transaksjons-ID-er, ignorerer egne bot-hendelser og håndhever brukerens prosjekttillatelser.

## Nettverk, intern CA og E2EE

- **Private nettverk og luftgap-miljøer**: OneUptime kobler direkte til homeserveren over HTTPS. For interne RFC 1918-servere settes `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` eller verten legges i `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Intern Enterprise-PKI / egen CA**: Hvis homeserveren bruker en intern CA, konfigureres `ssl.trustedCaBundle` i Helm eller `NODE_EXTRA_CA_CERTS` i Docker Compose. Se [Air-Gapped Installasjon](/docs/installation/air-gapped).
- **Ende-til-ende-kryptering (E2EE)**: Standard Client-Server API sender ukrypterte `m.room.message`-hendelser. Deaktiver kryptering for bot-hendelsesrom eller bruk [Pantalaimon](https://github.com/matrix-org/pantalaimon) som E2EE-proxy.

## Feilsøking

| Hva du ser | Hva du gjør |
| --- | --- |
| **Test tilkobling** feiler med `401` / `M_UNKNOWN_TOKEN` | Generer et nytt bottoken på homeserveren og koble til på nytt under **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**. |
| Innlegg feiler med `403` / `M_FORBIDDEN` | Inviter boten til rommet og kontroller rettighetsnivåene for å sende meldinger og invitere brukere. |
| TLS-sertifikatfeil mot intern homeserver | Legg til det interne CA-sertifikatet i `ssl.trustedCaBundle` (Helm) eller `NODE_EXTRA_CA_CERTS` (Docker Compose) og start OneUptime på nytt. |
| Kommandoer (`!ack`, `!resolve`, `!note`) svarer ikke | Bekreft at `url` og `hs_token` samsvarer, at Synapse når OneUptime over HTTPS, og at brukeren har koblet til sin Matrix-ID i **Brukerinnstillinger** > **Arbeidsområde** > **Matrix**. |
| Meldinger kan ikke dekrypteres | Hendelsesrom for direkte bot-publisering må være ukrypterte eller gå via en E2EE-proxy som Pantalaimon. |

## Neste steg

:::cards
- [Slack](/docs/workspace-connections/slack): Full guide til vilkår og sammendrag for arbeidsområderegler.
- [Mattermost](/docs/workspace-connections/mattermost): Referanse for selvhostet chatintegrasjon.
- [Air-Gapped Installasjon](/docs/installation/air-gapped): Kjør OneUptime frakoblet med intern PKI og private registre.
:::
