# Matrix

Forbind OneUptime til enhver Matrix-homeserver (Synapse, Dendrite, Conduit) og suveræne Matrix-miljøer som Element, Tchap og BwMessenger. Send hændelser, advarsler, episoder, planlagt vedligeholdelse, monitorer, SLO'er og vagtopdateringer til Matrix-rum, opret automatisk private kriserum til hændelser, inviter deltagere, og handl på hændelser direkte fra Matrix med botkommandoer eller reaktioner.

:::cards
- [Forbind Matrix](#forbind-matrix): Opret en botkonto på din homeserver og forbind projektet.
- [Forbind din egen konto](#forbind-din-egen-matrix-konto): Tilknyt dit Matrix-bruger-id for at køre botkommandoer som dig selv.
- [Notifikationsregler](#notifikationsregler): Send til eksisterende rum eller opret et dedikeret rum pr. hændelse.
- [Botkommandoer og Appservice](#botkommandoer-og-appservice): Konfigurer Synapse eller Dendrite til `!ack`, `!resolve`, `!note` og emoji-reaktioner.
- [Netværk, intern CA og E2EE](#netværk-intern-ca-og-e2ee): Selvhostet netværk, egen CA-tillid og vejledning om rumkryptering.
:::

## Sådan fungerer det

```mermaid title="Fra en begivenhed i OneUptime til et Matrix-rum"
flowchart TB
    event["En hændelse, advarsel eller begivenhed<br/>oprettes eller ændres"] --> rules{"Notifikationsregler<br/>hvis betingelser passer"}
    rules -->|"Opret et rum<br/>til hver"| own["Et privat hændelsesrum<br/>med inviterede deltagere"]
    rules -->|"Send til eksisterende rum"| existing["Dine eksisterende Matrix-rum"]
    own --> message["Formateret besked via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Deltageren svarer med !ack,<br/>!resolve, !note eller reagerer"| change["Appservice sender begivenheden<br/>til OneUptime som den bruger"]
```

To forbindelser får det hele til at fungere:

- **Projektets forbindelse**, opsat én gang: en dedikeret Matrix-botbruger (f.eks. `@oneuptime-bot:matrix.internal.gov`), hvis adgangstoken gemmes krypteret i hvile på OneUptime-serveren. Den sender beskeder, opretter kriserum og inviterer deltagere via Matrix' standard Client-Server API (`/_matrix/client/v3`).
- **Den personlige forbindelse**: hver deltager tilknytter sit Matrix-bruger-id (`@alice:matrix.internal.gov`) via et bekræftelseslink til engangsbrug i en direkte besked. Indgående kommandoer og reaktioner kører med den deltagers egne projektrettigheder i OneUptime.

## Før du begynder

- **En rolle, der må forbinde projektet:** **Projektejer**, **Projektadministrator** eller **Projektmedlem**. At afbryde forbindelsen kræver **Projektejer** eller **Projektadministrator**.
- **En Matrix-homeserver** (Synapse, Dendrite, Conduit eller en administreret Element-, Tchap- eller BwMessenger-server), hvor du kan oprette en dedikeret botkonto og få dens adgangstoken.
- **Ukrypterede hændelsesrum** (anbefalet til botstyrede hændelsesrum) eller en lokal krypteringsproxy som Pantalaimon, hvis din homeservers politik kræver E2EE i alle rum.

OneUptime taler direkte med din Matrix-homeserver uden nogen eksterne cloud-relæer eller afhængigheder af tredjeparter.

## Forbind Matrix

:::steps
### Opret en dedikeret botkonto på homeserveren

Registrer en dedikeret botbruger på din Matrix-homeserver (f.eks. `@oneuptime-bot:matrix.internal.gov`), og udsted et langtidsholdbart adgangstoken til den. Genbrug ikke en personlig konto, der tilhører et menneske.

### Inviter botten til eksisterende rum

Inviter botbrugeren til alle eksisterende Matrix-rum, som OneUptime skal sende til. I rum, som OneUptime opretter automatisk pr. hændelse eller advarsel, er botten allerede rummets opretter og bliver i rummet.

### Test og forbind i OneUptime

Åbn **Projektindstillinger** > **Arbejdsområde** > **Matrix**. Klik på **Test forbindelse** for at kontrollere din homeserver-URL (f.eks. `https://matrix.internal.gov`) og bottens adgangstoken mod `/_matrix/client/v3/account/whoami` uden at gemme. Klik derefter på **Forbind Matrix**, indtast homeserver-URL'en og bottens adgangstoken, og udvid eventuelt **Flere felter** for at angive:

- **Standard synlighed for rum**: **Privat (kun ved invitation)** (standard) eller **Offentlig** til automatiske hændelsesrum.
- **Webklient-URL**: din web-URL til Element, Tchap eller BwMessenger (f.eks. `https://element.internal.gov`), så knapperne **Åbn i Matrix** åbner rum i din egen klient i stedet for `matrix.to`.
- **Appservice HS-token**: `hs_token` fra din Matrix-Appservice-registrering, hvis du vil have indgående botkommandoer og emoji-reaktioner.

Indtil et workspace er forbundet, indeholder sektionen **Arbejdsområde** i menuerne Hændelser, Advarsler, Planlagt vedligeholdelse, Monitorer og Vagt **Forbind et arbejdsområde**, som også fører hertil.

### Tilføj en notifikationsregel

Gå til **Hændelser** > **Arbejdsområde** > **Matrix** (eller Advarsler, Monitorer, Vagt, Planlagt vedligeholdelse, Sikkerhedshændelser eller SLOs) og opret en regel. Sektionen **Arbejdsområde** viser kun de chat-workspaces, dit projekt har forbundet, så **Matrix** vises der, så snart det er forbundet. Se [Notifikationsregler](#notifikationsregler).
:::

Bottens adgangstoken og Appservice-`hs_token` gemmes kun krypteret på OneUptime-serveren og sendes aldrig tilbage til browseren.

## Forbind din egen Matrix-konto

For at køre botkommandoer (`!ack`, `!resolve`, `!note`) som dig selv og lade OneUptime invitere dig til automatisk oprettede hændelsesrum skal du tilknytte dit Matrix-bruger-id:

:::steps
### Anmod om et bekræftelseslink

Åbn **Brugerindstillinger** > **Arbejdsområde** > **Matrix**, klik på **Forbind din Matrix-konto** og indtast dit fulde Matrix-bruger-id (f.eks. `@alice:matrix.internal.gov`).

### Åbn linket fra dine direkte beskeder i Matrix

OneUptime inviterer dig til et rum til direkte beskeder og sender et bekræftelseslink dér, hvert link i et nyt rum. Åbn linket i samme browser inden for 15 minutter.
:::

Hvert bekræftelseslink kan kun bruges én gang, er bundet til den browsersession, der bad om det, og udløber efter 15 minutter. Ingen kan tilknytte en andens Matrix-konto uden at have kontrol over både OneUptime-sessionen og Matrix-kontoen.

## Notifikationsregler

Matrix-notifikationsregler virker i alle syv produkter under **Arbejdsområde** > **Matrix**: **Hændelser** (inklusive hændelsesepisoder og opsummeringer), **Advarsler** (inklusive advarselsepisoder og opsummeringer), **Planlagt vedligeholdelse**, **Monitorer**, **Vagt**, **Sikkerhedshændelser** og **SLOs**. Se [Notifikationsregler](/docs/workspace-connections/slack#notifikationsregler) for alle detaljer om betingelser og regler.

- **Eksisterende rum**: angiv rumnavne, rumaliaser (`#ops:matrix.internal.gov`) eller kanoniske rum-id'er (`!roomid:matrix.internal.gov`) adskilt med komma.
- **Automatiske hændelsesrum**: OneUptime opretter et Matrix-rum pr. hændelse, advarsel, episode eller vedligeholdelseshændelse med projektets standardsynlighed for rum (som standard privat, kun ved invitation), inviterer deltagere, der har tilknyttet deres Matrix-konti, og tilføjer en knap **Åbn i Matrix** samt et medlemskort **Matrix-rum** på postens side.
- **Rumemner**: et rum, som OneUptime opretter for en hændelse, en advarsel, en episode eller en vedligeholdelseshændelse, siger i sit emne, hvor posten står, og ændres, når den gør, ligesom en Slack-kanals emne gør: se [Kanalemner](/docs/workspace-connections/slack#kanalemner). For at overlade emnet til folk skal du slå **Hold kanalens emne opdateret** fra under **Flere felter** i reglens trin **Destination**.
- **Lange beskrivelser**: den besked, der annoncerer en post, har hele dens beskrivelse med. For at holde lange beskrivelser ude af et rum skal du vælge **De første linjer** eller **Ingen beskrivelse** under **Beskrivelse i beskeder** i reglen: se [Beskrivelser i beskeder](/docs/workspace-connections/slack#beskrivelser-i-beskeder).
- **Formaterede beskeder**: OneUptime sender hver opdatering med både `body` i ren tekst og renset `org.matrix.custom.html` i `formatted_body` og neutraliserer `@room` i citerede hændelsestitler eller -beskrivelser, så ikke-betroet tekst aldrig underretter et helt rum.

## Botkommandoer og Appservice

Registrer OneUptime som Matrix Application Service (Appservice) i Synapse eller Dendrite for at lade deltagere bekræfte, løse eller kommentere hændelser direkte fra Matrix-rum.

### Understøttede kommandoer og reaktioner

I ethvert Matrix-rum, der er oprettet af eller tilknyttet en hændelse, advarsel, hændelsesepisode eller advarselsepisode:

| Handling i Matrix | Virkning i OneUptime |
| --- | --- |
| `!ack` eller `!acknowledge` | Bekræfter den tilknyttede hændelse, advarsel eller episode som afsenderen. |
| `!resolve` | Løser den tilknyttede hændelse, advarsel eller episode som afsenderen. |
| `!note <message>` | Tilføjer en privat intern note til den tilknyttede hændelse, advarsel eller episode. |
| `!help` | Sender listen over understøttede kommandoer til rummet. |
| Reager med 👀 eller 👍 | Bekræfter den tilknyttede hændelse, advarsel eller episode. |
| Reager med ✅ | Løser den tilknyttede hændelse, advarsel eller episode. |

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

Henvis til filen i Synapses `homeserver.yaml` under `app_service_config_files` og genindlæs Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime kontrollerer Appservice-`hs_token` på hver `PUT /_matrix/app/v1/transactions/:txnId`-anmodning med en sammenligning i konstant tid, deduplicerer transaktions-id'er, ignorerer begivenheder, som botten selv har sendt, for at undgå løkker, og håndhæver de OneUptime-projektrettigheder, der er tilknyttet afsenderen, før en hændelse eller advarsel ændres.

## Netværk, intern CA og E2EE

- **Private netværk og air-gapped drift**: OneUptime forbinder direkte til din Matrix-homeserver over HTTPS. På selvhostede installationer, der forbinder til RFC 1918-/interne homeservere, skal du sætte `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` eller tilføje din homeservers vært til `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Intern Enterprise-PKI / egen CA**: Hvis din Matrix-homeserver bruger certifikater udstedt af en intern certifikatudsteder, skal du konfigurere `ssl.trustedCaBundle` i Helm eller `NODE_EXTRA_CA_CERTS` i Docker Compose. OneUptimes udgående Matrix-klient har automatisk tillid til dit konfigurerede CA-bundt. Se [Air-Gapped Installation](/docs/installation/air-gapped).
- **End-to-end-kryptering (E2EE)**: Matrix' standard Client-Server API sender `m.room.message`-events i klartekst. Slå rumkryptering fra i de hændelsesrum, der oprettes til OneUptime, så botten kan læse og sende direkte uden håndtering af enhedsnøgler. Hvis din sikkerhedspolitik kræver E2EE i alle rum (f.eks. i strenge Tchap- eller BwMessenger-spaces), skal du placere [Pantalaimon](https://github.com/matrix-org/pantalaimon) som en E2EE-bevidst reverse proxy mellem OneUptime og din homeserver og lade OneUptimes **Homeserver-URL** pege på Pantalaimon.

## Fejlfinding

| Hvad du ser | Hvad du gør |
| --- | --- |
| **Test forbindelse** fejler med `401` / `M_UNKNOWN_TOKEN` | Opret et nyt bottoken på homeserveren og forbind igen under **Projektindstillinger** > **Arbejdsområde** > **Matrix**. |
| Beskeder fejler med `403` / `M_FORBIDDEN` | Inviter botbrugeren ind i det Matrix-rum, der skal sendes til, eller kontroller rummets rettighedsniveauer, så botten har lov til at sende `m.room.message`-events og invitere brugere. |
| TLS-certifikatfejl mod intern homeserver | Tilføj dit interne CA-certifikat i `ssl.trustedCaBundle` (Helm) eller `NODE_EXTRA_CA_CERTS` (Docker Compose) og genstart OneUptime. |
| Botkommandoer (`!ack`, `!resolve`, `!note`) svarer ikke | Kontroller, at Appservice-`url` og `hs_token` matcher **Projektindstillinger** > **Arbejdsområde** > **Matrix**, sørg for, at Synapse kan nå OneUptime over HTTPS, og bekræft, at deltageren har tilknyttet sit Matrix-bruger-id under **Brugerindstillinger** > **Arbejdsområde** > **Matrix**. |
| Beskeder kan ikke dekrypteres | Hændelsesrum, som botten sender direkte til, skal være ukrypterede, eller trafikken skal gå gennem en E2EE-daemon som Pantalaimon. |

## Næste trin

:::cards
- [Slack](/docs/workspace-connections/slack): Komplet guide til betingelser i notifikationsregler for arbejdsområder og til opsummeringer.
- [Mattermost](/docs/workspace-connections/mattermost): Reference for selvhostet chatintegration.
- [Air-Gapped Installation](/docs/installation/air-gapped): Kør OneUptime offline med intern PKI og private registries.
:::
