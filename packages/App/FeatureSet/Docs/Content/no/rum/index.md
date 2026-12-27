# RUM – Oversikt

Overvåking av reelle brukere (RUM) viser hva ekte brukere opplever i web- og mobilappene dine: sideinnlastinger, forespørsler, feil og Core Web Vitals, rapportert av appen selv i stedet for av en sonde. OneUptime samler den telemetrien i en RUM-applikasjon som du kan vise i grafer, søke i og overvåke med varsler.

:::cards
- [Slik fungerer det](#slik-fungerer-det): Én OpenTelemetry-pipeline, klassifisert som RUM ved ankomst.
- [Slik gjenkjenner OneUptime RUM](#slik-gjenkjenner-oneuptime-rum): Ressursattributtene som avgjør det.
- [Dette får du](#dette-får-du): Oversikten, vitals, utforskerne og avspillingene.
- [Kom i gang](#kom-i-gang): Fra en inntaksnøkkel til din første sideinnlasting.
:::

## Slik fungerer det

RUM bruker den samme OpenTelemetry-pipelinen som resten av OneUptime. Det finnes ingen RUM-agent og ikke noe eget overføringsformat: Du peker et OpenTelemetry-SDK for nettleser eller mobil mot OneUptime, og telemetrien klassifiseres som RUM når den kommer inn.

```mermaid title="Fra appen din til en RUM-applikasjon"
flowchart TB
    subgraph apps["Appene dine"]
        direction LR
        web["Webapp"]
        mobile["Mobilapp"]
    end
    apps -->|"OpenTelemetry (OTLP)"| ingest["OneUptime"]
    ingest -->|"browser.* eller device.*"| rum["RUM-applikasjon"]
    ingest -->|"ingen av dem"| service["Backend-tjeneste"]
```

- **Én applikasjon per app.** Identiteten er `service.name` som SDK-et ditt rapporterer, og OneUptime oppretter applikasjonen ved første telemetribatch.
- **Aldri telt to ganger.** Klienttelemetri hører bare til sin egen RUM-applikasjon; den vises ikke også som backend-tjeneste.
- **Session Replay er et eget, valgfritt lag.** Det har sitt eget snippet og egne personverninnstillinger: se [Øktavspilling](/docs/telemetry/session-replay). På OneUptime Cloud krever det og [Produktanalyse](/docs/rum/product-analytics) Growth-abonnementet.

## Hvor du finner det

Åpne **Produkter → Ressurser → Overvåking av reelle brukere**. **Alle applikasjoner** viser applikasjonene dine med **Klienttype**, **Status** og **Sist sett**. To andre seksjoner i sidemenyen er lukket fra start:

- **Innstillinger**: **Eierregler**, **Etikettregler** og prosjektets felles **Øktavspilling**-bryter.
- **Avansert**: **Arkivert**, applikasjonene du har arkivert.

Sidemenyen til en applikasjon grupperer sidene slik. Bare **Grunnleggende** og **Observerbarhet** er åpne fra start. Alle andre seksjoner er lukket fra start, og en seksjon åpner seg selv når du er på en av sidene i den:

| Seksjon | Sider |
| --- | --- |
| **Grunnleggende** | **Oversikt**, **Anbefalinger**, **Dokumentasjon** |
| **Observerbarhet** | **Målinger**, **Logger**, **Spor**, **Klienter** |
| **Produktanalyse** | **Brukere**, **Økter**, **Hendelser**, **Trakter**, **Brukerlojalitet**, **Brukerflyter**, **Analyseinnstillinger** |
| **Øktavspilling** | **Øktavspilling**, **Brukere i avspillinger**, **Helse**, **Avspillingspolicy**, **Frustrasjonssignaler**, **Tilgangslogg for avspillinger**, **Dokumentasjon** |
| **Utvikler** | **Terraform**, **Crossplane**, **API**, **CLI**, **AI-assistenter** |
| **Avansert** | **Innstillinger**, **Revisjonslogger**, **Slett applikasjon** |

## Slik gjenkjenner OneUptime RUM

De fleste spørsmål av typen «appen min dukker ikke opp» ender her. Alt en **Nettleser**-nøkkel sender, er nettleser-RUM, og alt en **Mobil**-nøkkel sender, er mobil-RUM, uansett hva ressursen sier. Med enhver annen nøkkel avgjør OneUptime for hver telemetribatch ved ankomst, ut fra batchens **ressursattributter**:

1. En batch der ressursen har `browser.platform`, `browser.language` eller en ikke-tom `browser.brands`, er **nettleser**-RUM.
2. Ellers kommer en batch med `iot.fleet.name` fra en enhet i den [IoT-flåten](/docs/telemetry/iot-devices) og ikke fra en mobilapp, uansett hva den ellers oppgir.
3. Ellers er en batch med `device.id` eller `device.model.identifier` **mobil**-RUM.
4. Ellers er en batch med `device.manufacturer` og uten vertsidentitet (`host.name`, `host.id` eller `k8s.node.name`) også **mobil**-RUM.
5. Alt annet er en backend-tjeneste.

Backend-SDK-er setter aldri `browser.*`, `device.id` eller `device.model.identifier`, så dette er tydelige signaler. `device.manufacturer` er unntaket: En verts inventar rapporterer også en maskins produsent med den, så den teller bare på en ressurs uten vertsidentitet. Se [Inventarattributter](/docs/telemetry/host-otel-collector#inventarattributter-ip-mac-serienummer-produsent-modell-fastvare).

| Attributt | Påkrevd | Hva det gjør |
| --- | --- | --- |
| `service.name` | **Ja** | Applikasjonens identitet, for eksempel `storefront-web`. Uten den opprettes ingen RUM-applikasjon. |
| `browser.platform`, `browser.language`, `browser.brands` | En av dem, på nettet | Markerer batchen som nettleser-RUM. `browser.platform` fyller også siden **Klienter**. |
| `device.id`, `device.model.identifier` | En av dem, på mobil | Markerer batchen som mobil-RUM. `device.model.identifier` fyller også siden **Klienter**. |
| `device.manufacturer` | Nei | Markerer bare batchen som mobil-RUM når ressursen ikke har noen vertsidentitet. |
| `telemetry.sdk.language` | Nei | Vises i oversikten, for eksempel `webjs` eller `swift`. |
| `telemetry.sdk.version` | Nei | Vises som SDK-versjon; mangler den, leses `oneuptime.agent.version`. |
| `oneuptime.label.<name>` | Nei | Legger prosjektetiketten `<name>:<value>` til applikasjonen. |

OneUptime finner applikasjonen ut fra `service.name`, uten å skille mellom store og små bokstaver, og oppretter den når prosjektet ikke har en. En ny `service.name` starter en ny applikasjon, så hold den stabil, og skill miljøer med en etikett i stedet for et nytt navn. [Administrere applikasjoner](/docs/rum/applications) tar for seg navn, etiketter, eiere og oppbevaring.

> [!IMPORTANT]
> OpenTelemetry-SDK-et for nettleser legger ikke til `browser.*`-attributter med mindre du legger til nettleserens ressursdetektor eller setter dem selv. Sendt med en Nettleser-nøkkel er telemetrien fortsatt en RUM-applikasjon, men siden **Klienter** viser ingen plattformer; med enhver annen nøkkel og bare `service.name` blir den en backend-tjeneste, ikke en RUM-applikasjon. [Nettleseroppsett](/docs/rum/browser-setup) viser begge måtene.

## Dette får du

| Hvor | Hva det viser |
| --- | --- |
| **Oversikt** | En webapps fliser for **Sideinnlastinger**, **Sideinnlastingstid (p95)**, **Hendelser**, **Feilrate**, **Hendelsesvarighet (p95)**, **Unntak**, **Klienter** og **Økter med opptak**, eller en mobilapps for **Økter**, **Krasjfrie økter** med de krasjfrie installasjonene, **Krasj**, **ANR-er**, **Appoppstarter**, **Kaldstart (p95)**, **Frosne rammer** og **Feilrate**, og trendgrafer over tidsrommet du velger. |
| **Core Web Vitals** | Et kort i en webapps oversikt med LCP, INP, CLS, FCP og TTFB, hver vurdert mot Googles grenser, og INP for hver rute i en enkeltsideapp. Se [Core Web Vitals](/docs/rum/web-vitals) og [Enkeltsideapper](/docs/rum/web-vitals#enkeltsideapper). |
| **Målinger**, **Logger**, **Spor** | Telemetriutforskerne, begrenset til denne applikasjonen. |
| **Klienter** | Nettleserplattformene og enhetsmodellene applikasjonen er brukt på: en kort liste per plattform, aldri én rad per bruker. |
| **Produktanalyse** | Aktive, nye, tilbakevendende og inaktive brukere, og økter etter enhet, nettleser, land og side, talt fra de innspilte øktene, og hendelsene appen din sender, som trender, trakter og lojalitet: se [Produktanalyse](/docs/rum/product-analytics). |
| **Øktavspilling** | Opptak av ekte økter, ved siden av feilene, sporene og loggene deres: se [Øktavspilling](/docs/telemetry/session-replay). |
| **Anbefalinger** | Ferdige monitorer som passer applikasjonen: dårlige Core Web Vitals og nettleserunntak for en webapp; krasj, ANR-er, trege kaldstarter, frosne rammer og en app som slutter å rapportere, for en mobilapp; mislykkede forespørsler for begge; og, så snart den tar opp, budsjetter for Session Replay. |

Tallene kommer fra spennene instrumenteringen din sender. **Sideinnlastinger** teller spennet `documentLoad`, som instrumenteringen for sideinnlasting registrerer ved hver fullstendige innlasting, så et ruteskifte i en enkeltsideapp er ikke en sideinnlasting. En mobilapps fliser teller det [OpenTelemetry Android](/docs/rum/android-setup) sender av seg selv: appens økter, krasj, ANR-er, appoppstarter og trege og frosne rammer.

En applikasjon viser **Mottar data** så lenge telemetri kommer inn, og **Ingen nylig trafikk** etter 15 minutter uten, noe som er normalt mens ingen bruker appen. En applikasjon som er lagt til for hånd, viser **Venter på data** til de første dataene kommer. Tid da OneUptime selv var nede eller tok igjen inntakskøen sin, teller ikke med i de 15 minuttene.

## Kom i gang

:::steps
### Opprett en inntaksnøkkel

Åpne **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler** og klikk på **Opprett inntaksnøkkel**. En webapp trenger en **Nettleser**-nøkkel, som bare virker fra opprinnelsene du lister opp. En mobilapp trenger en **Mobil**-nøkkel, festet til appens `service.name`: Den følger med i appen og kan derfor bare sende den appens spor, logger, målinger og øktavspillinger.

### Instrumenter appen din

Følg [Nettleseroppsett](/docs/rum/browser-setup) for en webapp, eller [Mobiloppsett](/docs/rum/mobile-setup) for Android, iOS, React Native og andre plattformer.

### Åpne en side

Last inn en side på nettstedet ditt, eller start appen. Applikasjonen vises under **Produkter → Ressurser → Overvåking av reelle brukere** ved første telemetribatch, oppkalt etter sin `service.name`. Du trenger ikke å opprette den først.

### Legg til vitals og avspillinger

Når det grunnleggende kommer inn, sender du [Core Web Vitals](/docs/rum/web-vitals) og legger til [Øktavspilling](/docs/telemetry/session-replay). Begge deler er valgfrie.
:::

Hvis ingenting dukker opp, går [RUM-feilsøking](/docs/rum/troubleshooting) gjennom årsakene i den rekkefølgen de vanligvis oppstår.

## Neste steg

:::cards
- [Nettleseroppsett](/docs/rum/browser-setup): Instrumenter en webapp med OpenTelemetry-SDK-et for nettleser.
- [Mobiloppsett](/docs/rum/mobile-setup): Android, iOS, React Native og ethvert annet OpenTelemetry-SDK.
- [Core Web Vitals](/docs/rum/web-vitals): Send LCP, INP, CLS, FCP og TTFB, og les INP rute for rute.
- [Øktavspilling](/docs/telemetry/session-replay): Se hva brukeren så, ved siden av brukerens feil og spor.
:::
