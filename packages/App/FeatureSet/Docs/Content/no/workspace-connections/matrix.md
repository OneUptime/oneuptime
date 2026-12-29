# Matrix

Koble OneUptime til enhver Matrix-homeserver (Synapse, Dendrite, Conduit) og suverene Matrix-miljøer som Element, Tchap og BwMessenger. Publiser hendelser, varsler, episoder, planlagt vedlikehold, monitorer, SLO-er og vaktoppdateringer i Matrix-rom, opprett automatisk private kriserom for hendelser, inviter deltakere, og handle på hendelser direkte fra Matrix med botkommandoer eller reaksjoner.

:::cards
- [Koble til Matrix](#koble-til-matrix): Opprett en botkonto på homeserveren din og koble til prosjektet.
- [Koble til din egen konto](#koble-til-din-egen-matrix-konto): Knytt Matrix-bruker-ID-en din for å kjøre botkommandoer som deg selv.
- [Varslingsregler](#varslingsregler): Publiser i eksisterende rom eller opprett et eget rom per hendelse.
- [Botkommandoer og Appservice](#botkommandoer-og-appservice): Konfigurer Synapse eller Dendrite for `!ack`, `!resolve`, `!note` og emoji-reaksjoner.
- [Nettverk, intern CA og E2EE](#nettverk-intern-ca-og-e2ee): Selvhostet nettverk, egen CA-tillit og veiledning om romkryptering.
:::

## Slik fungerer det

```mermaid title="Fra en begivenhet i OneUptime til et Matrix-rom"
flowchart TB
    event["En hendelse, et varsel eller en begivenhet<br/>opprettes eller endres"] --> rules{"Varslingsregler<br/>der betingelsene passer"}
    rules -->|"Opprett et rom<br/>for hver"| own["Et privat hendelsesrom<br/>med inviterte deltakere"]
    rules -->|"Publiser i eksisterende rom"| existing["Dine eksisterende Matrix-rom"]
    own --> message["Formatert melding via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Deltakeren svarer med !ack,<br/>!resolve, !note eller reagerer"| change["Appservice sender begivenheten<br/>til OneUptime som den brukeren"]
```

To tilkoblinger får dette til å fungere:

- **Prosjektets tilkobling**, satt opp én gang: en dedikert Matrix-botbruker (f.eks. `@oneuptime-bot:matrix.internal.gov`) med tilgangstokenet lagret kryptert i hvile på OneUptime-serveren. Den publiserer meldinger, oppretter kriserom og inviterer deltakere via Matrix' standard Client-Server API (`/_matrix/client/v3`).
- **Den personlige tilkoblingen**: hver deltaker knytter Matrix-bruker-ID-en sin (`@alice:matrix.internal.gov`) via en bekreftelseslenke til engangsbruk i en direktemelding. Innkommende kommandoer og reaksjoner kjører med den deltakerens egne prosjekttillatelser i OneUptime.

## Før du begynner

- **En rolle som kan koble til prosjektet:** **Prosjekteier**, **Prosjektadministrator** eller **Prosjektmedlem**. Å koble fra krever **Prosjekteier** eller **Prosjektadministrator**.
- **En Matrix-homeserver** (Synapse, Dendrite, Conduit eller en administrert Element-, Tchap- eller BwMessenger-server) der du kan opprette en dedikert botkonto og få tilgangstokenet til den.
- **Ukrypterte hendelsesrom** (anbefalt for botstyrte hendelsesrom) eller en lokal krypteringsproxy som Pantalaimon hvis policyen til homeserveren din krever E2EE i alle rom.

OneUptime kommuniserer direkte med din Matrix-homeserver uten noen eksterne skyreléer eller avhengigheter til tredjeparter.

## Koble til Matrix

:::steps
### Opprett en dedikert botkonto på homeserveren

Registrer en dedikert botbruker på Matrix-homeserveren din (f.eks. `@oneuptime-bot:matrix.internal.gov`), og utsted et langsiktig tilgangstoken for den. Ikke gjenbruk en personlig konto som tilhører et menneske.

### Inviter boten til eksisterende rom

Inviter botbrukeren til hvert eksisterende Matrix-rom der OneUptime skal publisere. For rom som OneUptime oppretter automatisk per hendelse eller varsel, er boten allerede den som opprettet rommet, og den blir værende i rommet.

### Test og koble til i OneUptime

Åpne **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**. Klikk **Test tilkoblingen** for å verifisere homeserver-URL-en din (f.eks. `https://matrix.internal.gov`) og botens tilgangstoken mot `/_matrix/client/v3/account/whoami` uten å lagre. Klikk deretter **Koble til Matrix**, fyll inn homeserver-URL-en og botens tilgangstoken, og utvid eventuelt **Flere felt** for å angi:

- **Standard romsynlighet**: **Privat (kun ved invitasjon)** (standard) eller **Offentlig** for automatisk opprettede hendelsesrom.
- **Nettklient-URL**: nett-URL-en din for Element, Tchap eller BwMessenger (f.eks. `https://element.internal.gov`) slik at knappene **Åpne i Matrix** åpner rom i din egen klient i stedet for `matrix.to`.
- **Appservice HS-token**: `hs_token` fra Matrix-Appservice-registreringen din hvis du vil ha innkommende botkommandoer og emoji-reaksjoner.

Til et workspace er koblet til, inneholder seksjonen **Arbeidsområde** i menyene Hendelser, Varsler, Planlagt vedlikehold, Monitorer og Vakt **Koble til et arbeidsområde**, som også fører hit.

### Legg til en varslingsregel

Gå til **Hendelser** > **Arbeidsområde** > **Matrix** (eller Varsler, Monitorer, Vakt, Planlagt vedlikehold, Sikkerhetshendelser eller SLOs) og opprett en regel. Seksjonen **Arbeidsområde** viser bare chat-workspacene prosjektet ditt har koblet til, så **Matrix** vises der så snart det er koblet til. Se [Varslingsregler](#varslingsregler).
:::

Botens tilgangstoken og Appservice-`hs_token` lagres kun kryptert på OneUptime-serveren og returneres aldri til nettleseren.

## Koble til din egen Matrix-konto

For å kjøre botkommandoer (`!ack`, `!resolve`, `!note`) som deg selv og la OneUptime invitere deg til automatisk opprettede hendelsesrom, knytter du Matrix-bruker-ID-en din:

:::steps
### Be om en bekreftelseslenke

Åpne **Brukerinnstillinger** > **Arbeidsområde** > **Matrix**, klikk **Koble til Matrix-kontoen din** og skriv inn hele Matrix-bruker-ID-en (f.eks. `@alice:matrix.internal.gov`).

### Åpne lenken fra direktemeldingene dine i Matrix

OneUptime inviterer deg til et rom for direktemeldinger og sender en bekreftelseslenke der, hver lenke i et nytt rom. Åpne lenken i samme nettleser innen 15 minutter.
:::

Hver bekreftelseslenke kan bare brukes én gang, er bundet til nettleserøkten som ba om den, og utløper etter 15 minutter. Ingen kan knytte en annen persons Matrix-konto uten å kontrollere både OneUptime-økten og Matrix-kontoen.

## Varslingsregler

Matrix-varslingsregler fungerer i alle syv produktene under **Arbeidsområde** > **Matrix**: **Hendelser** (inkludert hendelsesepisoder og sammendrag), **Varsler** (inkludert varselsepisoder og sammendrag), **Planlagt vedlikehold**, **Monitorer**, **Vakt**, **Sikkerhetshendelser** og **SLOs**. Se [Varslingsregler](/docs/workspace-connections/slack#varslingsregler) for alle detaljer om betingelser og regler.

- **Eksisterende rom**: skriv inn romnavn, romaliaser (`#ops:matrix.internal.gov`) eller kanoniske rom-ID-er (`!roomid:matrix.internal.gov`) adskilt med komma.
- **Automatiske hendelsesrom**: OneUptime oppretter et Matrix-rom per hendelse, varsel, episode eller vedlikeholdshendelse med prosjektets standard romsynlighet (som standard privat, kun ved invitasjon), inviterer deltakere som har knyttet Matrix-kontoene sine, og legger til en knapp **Åpne i Matrix** og et medlemskort **Matrix-rom** på siden til posten.
- **Romemner**: et rom som OneUptime oppretter for en hendelse, et varsel, en episode eller en vedlikeholdshendelse, sier i emnet sitt hvor posten står, og endres når den gjør det, slik emnet til en Slack-kanal gjør: se [Kanalemner](/docs/workspace-connections/slack#kanalemner). For å overlate emnet til folk slår du av **Hold kanalens emne oppdatert** under **Flere felt** i regelens **Mål**-steg.
- **Lange beskrivelser**: meldingen som kunngjør en post, har med hele beskrivelsen av den. For å holde lange beskrivelser unna et rom velger du **De første linjene** eller **Ingen beskrivelse** under **Beskrivelse i meldinger** i regelen: se [Beskrivelser i meldinger](/docs/workspace-connections/slack#beskrivelser-i-meldinger).
- **Formaterte meldinger**: OneUptime publiserer hver oppdatering med både `body` i ren tekst og renset `org.matrix.custom.html` i `formatted_body`, og nøytraliserer `@room` i siterte hendelsestitler eller -beskrivelser, slik at upålitelig tekst aldri utløser varsling for et helt rom.

## Botkommandoer og Appservice

Registrer OneUptime som Matrix Application Service (Appservice) i Synapse eller Dendrite for å la deltakere bekrefte, løse eller kommentere hendelser direkte fra Matrix-rom.

### Støttede kommandoer og reaksjoner

I ethvert Matrix-rom som er opprettet av eller knyttet til en hendelse, et varsel, en hendelsesepisode eller en varselsepisode:

| Handling i Matrix | Hva OneUptime gjør |
| --- | --- |
| `!ack` eller `!acknowledge` | Bekrefter tilknyttet hendelse, varsel eller episode som avsenderen. |
| `!resolve` | Løser tilknyttet hendelse, varsel eller episode som avsenderen. |
| `!note <message>` | Legger til et privat internt notat på tilknyttet hendelse, varsel eller episode. |
| `!help` | Publiserer listen over støttede kommandoer i rommet. |
| Reager med 👀 eller 👍 | Bekrefter tilknyttet hendelse, varsel eller episode. |
| Reager med ✅ | Løser tilknyttet hendelse, varsel eller episode. |

### Synapse Appservice-registrering

Generer tilfeldig `as_token` og `hs_token`, lagre registreringsfilen på Synapse-verten og legg inn samme `hs_token` under **Flere felt** i **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**:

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

Vis til filen i `homeserver.yaml` for Synapse under `app_service_config_files` og last inn Synapse på nytt:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifiserer Appservice-`hs_token` på hver `PUT /_matrix/app/v1/transactions/:txnId`-forespørsel med en sammenligning i konstant tid, dedupliserer transaksjons-ID-er, ignorerer begivenheter som boten selv har sendt, for å hindre løkker, og håndhever OneUptime-prosjekttillatelsene som er knyttet til avsenderen, før en hendelse eller et varsel endres.

## Nettverk, intern CA og E2EE

- **Private nettverk og luftgap-miljøer**: OneUptime kobler direkte til Matrix-homeserveren din over HTTPS. På selvhostede installasjoner som kobler til RFC 1918-/interne homeservere, setter du `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` eller legger til verten til homeserveren din i `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Intern Enterprise-PKI / egen CA**: Hvis Matrix-homeserveren din bruker sertifikater utstedt av en intern sertifikatutsteder, konfigurerer du `ssl.trustedCaBundle` i Helm eller `NODE_EXTRA_CA_CERTS` i Docker Compose. Den utgående Matrix-klienten i OneUptime stoler automatisk på CA-pakken du har konfigurert. Se [Air-Gapped Installasjon](/docs/installation/air-gapped).
- **Ende-til-ende-kryptering (E2EE)**: Matrix' standard Client-Server API publiserer `m.room.message`-begivenheter i klartekst. Deaktiver romkryptering i hendelsesrommene som opprettes for OneUptime, slik at boten kan lese og publisere direkte uten håndtering av enhetsnøkler. Hvis sikkerhetspolicyen din krever E2EE i alle rom (f.eks. i strenge Tchap- eller BwMessenger-spaces), plasserer du [Pantalaimon](https://github.com/matrix-org/pantalaimon) som en E2EE-bevisst reverse proxy mellom OneUptime og homeserveren din og lar OneUptimes **Homeserver-URL** peke på Pantalaimon.

## Feilsøking

| Hva du ser | Hva du gjør |
| --- | --- |
| **Test tilkoblingen** feiler med `401` / `M_UNKNOWN_TOKEN` | Generer et nytt bottoken på homeserveren og koble til på nytt under **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**. |
| Innlegg feiler med `403` / `M_FORBIDDEN` | Inviter botbrukeren til Matrix-rommet det skal publiseres i, eller kontroller rettighetsnivåene i rommet, slik at boten har lov til å sende `m.room.message`-begivenheter og invitere brukere. |
| TLS-sertifikatfeil mot intern homeserver | Legg til det interne CA-sertifikatet i `ssl.trustedCaBundle` (Helm) eller `NODE_EXTRA_CA_CERTS` (Docker Compose) og start OneUptime på nytt. |
| Botkommandoer (`!ack`, `!resolve`, `!note`) svarer ikke | Kontroller at Appservice-`url` og `hs_token` samsvarer med **Prosjektinnstillinger** > **Arbeidsområde** > **Matrix**, sørg for at Synapse kan nå OneUptime over HTTPS, og bekreft at deltakeren har knyttet Matrix-bruker-ID-en sin under **Brukerinnstillinger** > **Arbeidsområde** > **Matrix**. |
| Meldinger kan ikke dekrypteres | Hendelsesrom som boten publiserer direkte i, må være ukrypterte, eller trafikken må gå via en E2EE-daemon som Pantalaimon. |

## Neste steg

:::cards
- [Slack](/docs/workspace-connections/slack): Full guide til betingelser i varslingsregler for arbeidsområder og til sammendrag.
- [Mattermost](/docs/workspace-connections/mattermost): Referanse for selvhostet chatintegrasjon.
- [Air-Gapped Installasjon](/docs/installation/air-gapped): Kjør OneUptime offline med intern PKI og private registre.
:::
