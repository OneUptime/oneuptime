# Tjenester

Tjenester viser applikasjonene og mikrotjenestene du kjører. OneUptime legger til en tjeneste første gang telemetrien dens kommer inn, og samler deretter loggene, sporene, målingene, unntakene, hendelsene og eierne dens på én side, slik at alle kan se hva en tjeneste gjør, hvem som eier den og hvordan den har det. Se [Hvilken skal jeg bruke?](/docs/introduction/which-one#monitorgruppe-tjeneste-eller-etikett) for å velge mellom en tjeneste, en monitorgruppe og en etikett.

:::cards
- [Slik kommer en tjeneste inn i katalogen](#slik-kommer-en-tjeneste-inn-i-katalogen): Dens `service.name`, ved første telemetri.
- [Finn en tjeneste](#finn-en-tjeneste): Listen, filtrene og kolonnene.
- [Sidene til en tjeneste](#sidene-til-en-tjeneste): Alt om én tjeneste.
- [Arkiver eller slett en tjeneste](#arkiver-eller-slett-en-tjeneste): Behold historikken, eller fjern den.
:::

## Slik kommer en tjeneste inn i katalogen

Du trenger ikke å opprette tjenester. Hver batch med telemetri navngir tjenesten som sendte den, i ressursattributtet `service.name`. OneUptime legger batchen under tjenesten med det navnet, og oppretter tjenesten når prosjektet ikke har en ennå.

```mermaid title="Hvor en batch med telemetri havner"
flowchart TB
    batch["Telemetri med<br/>et service.name"] --> find{"En tjeneste med<br/>det navnet?"}
    find -->|"Ja"| known["Lagt under<br/>den tjenesten"]
    find -->|"Nei"| create["Tjeneste opprettet,<br/>med det navnet"]
    create --> rules["Etikett- og eier-<br/>regler kjører"]
    known --> update["Sist sett og<br/>detaljer oppdatert"]
    rules --> update
```

- **Navnet er tjenestens identitet.** Store og små bokstaver spiller ingen rolle i sammenligningen, så `Checkout-API` og `checkout-api` er én tjeneste. Et nytt `service.name` starter en ny tjeneste.
- **To tjenester har aldri det samme visningsnavnet.** Når et nytt `service.name` allerede er **Visningsnavn** på en annen tjeneste, vises den nye tjenesten med et tall bak, for eksempel `checkout-api (2)`. Telemetrien er dens egen, og du kan gi begge tjenestene nytt navn.
- **Containere navngir seg selv.** Telemetri fra Docker- og Podman-agentene navngir en tjeneste etter containeren når den ikke har et `service.name`.
- **En inntaksnøkkel kan bestemme tjenesten.** OpenTelemetry-data som sendes med en nøkkel med et **Festet tjenestenavn**, legges under det navnet, uansett hva `service.name` sier. Se [Inntaksnøkler](/docs/telemetry/ingestion-keys#lås-ned-en-nettlesernøkkel).
- **Nettlesere og telefoner er ikke tjenester.** Telemetri fra en nettleser eller en mobilapp, og alt som sendes med en Nettleser- eller Mobil-nøkkel, hører i stedet til en [RUM-applikasjon](/docs/rum/applications).
- **Etiketter kan følge med telemetrien.** Et ressursattributt med navnet `oneuptime.label.<name>` gir tjenesten etiketten `<name>:<value>`, for eksempel `oneuptime.label.team=payments` for `team:payments`.

Hver gang telemetri kommer inn, flyttes tjenestens **Sist sett** frem, og detaljene oppdateres fra ressursattributtene som følger med:

| Detalj | Fra attributtet |
| --- | --- |
| Tjenesteversjon | `service.version` |
| Utrullingsmiljø | `deployment.environment.name` eller `deployment.environment` |
| Tjenestens navnerom | `service.namespace` |
| Kjøretidsmiljø | `process.runtime.name` og `process.runtime.version` |
| Teknologi | `telemetry.sdk.language` eller kjøretidsmiljøet |
| Sky | `cloud.provider`, `cloud.platform`, `cloud.region` og `cloud.account.id` |

## Før du begynner

- **Telemetri som kommer inn** med et `service.name`. Se [OpenTelemetry](/docs/telemetry/open-telemetry): `OTEL_SERVICE_NAME` setter det.
- **En rolle som kan lese tjenester.** Prosjekteier, Prosjektadministrator, Prosjektmedlem, Leser, Innstillingsadministrator, Innstillingsmedlem eller Innstillingsleser, eller en egendefinert rolle med tillatelsen Read Service. Å opprette, endre og slette tjenester krever Prosjekteier, Prosjektadministrator, Prosjektmedlem, Innstillingsadministrator eller Innstillingsmedlem, eller de tilsvarende tjenestetillatelsene.

## Finn en tjeneste

Gå til **Produkter → Ressurser → Tjenester**. **Alle tjenester** viser hver tjeneste med **Navn**, **Helse**, **Beskrivelse**, **Teknologi**, **Sist sett**, **Etiketter** og **Eiere**.

- Søk etter navn eller beskrivelse, og filtrer etter eier eller etikett med linjen over listen.
- Velg flere tjenester for å gi alle etiketter eller eiere på én gang, eller for å arkivere dem.
- Klikk på en tjeneste for å åpne sidene dens.

For å legge til en tjeneste før telemetrien dens kommer, for eksempel for å angi eierne først, klikker du på **Opprett Tjeneste** og skriver inn **Navn** nøyaktig slik `service.name` blir. Etikett- og eierregler kjører på den som på en oppdaget tjeneste. Når den er lagret, åpnes oppsettveiledningen for OpenTelemetry med det navnet i hvert kodeutdrag, og det siste trinnet, **Vent på tilkobling**, sier fra når de første dataene fra tjenesten kommer inn.

## Sidene til en tjeneste

Sidemenyen til en tjeneste har seks seksjoner:

| Seksjon | Sider |
| --- | --- |
| **Grunnleggende** | **Oversikt**: forespørsler, feilrate og p95-forsinkelse fra spans, diagrammer, kjøretidsutrullinger, katalogmetadata og detaljer. **Anbefalinger**: ferdige monitorer for tjenesten, valgt for språket dens. **Monitorer**: monitorene som overvåker denne tjenesten, der du kan koble til eksisterende monitorer eller opprette en ny forhåndskoblet her. **Avhengigheter**: oppstrøms kallere og nedstrøms tjenester, databaser og køer oppdaget fra telemetri. **SLOs**: SLO-ene som måler forespørslene dens, der du kan opprette en som allerede måler tjenesten. **Eiere**: personene og teamene som er ansvarlige for den. **Egendefinerte felt**: prosjektets egne egendefinerte metadatafelt på tjenesten. **Feed**: alt som har skjedd med den, fra hvordan den ble opprettet til hver endring siden. |
| **Telemetri** | **Logger**, **Sikkerhetshendelser**, **Spor**, **Målinger**, **Profiler**, **Unntak** og **Source maps**, allerede filtrert til denne tjenesten. |
| **Aktivitet** | **Hendelser**, **Varsler** og hendelser under **Planlagt vedlikehold** som berører den. |
| **Sikkerhet** | **Datasikkerhet**: de sensitive dataene i tjenestens logger, spor og unntak, og hva som må rettes ([Sensitive data i telemetri](/docs/data-security/telemetry)). **Samsvar**: hvordan de dataene står mot hvert rammeverk, med en bryter som slår av et rammeverk eller et krav for denne tjenesten ([Samsvar i Datasikkerhet](/docs/data-security/compliance#på-siden-til-en-ressurs)). Seksjonen vises når Datasikkerhet har skannet tjenestens telemetri, og er slått sammen fra start. |
| **Utvikler** | **Terraform**, **Crossplane**, **API**, **CLI** og **AI-assistenter**: tjenesten styrt fra kode. Seksjonen er slått sammen fra start. |
| **Avansert** | **Innstillinger**, **Revisjonslogger** og **Slett tjeneste**. **Avansert** er lukket i starten: åpne den først. |

Ved siden av navnet viser **Oversikt** for en tjeneste om telemetrien kommer: **Mottar data** så lenge noe har kommet de siste 30 minuttene, **Ingen nylige data** når ingenting kommer lenger, og **Venter på data** før den første telemetrien. En tjeneste som bare sender spans mens den behandler forespørsler, viser **Ingen nylige data** når ingen kaller den, så det alene er ikke en feil.

Eiere betyr noe også utenfor siden: en rolle med omfanget Owned leser telemetrien til tjenestene som du eller teamene dine eier. Se [Telemetri](/docs/permissions/index#telemetri).

**Oversikt** for en tjeneste har kortet **Brukes av**: monitorene som overvåker tjenesten, og SLO-ene som måler dem. Når du arkiverer eller sletter tjenesten, på sidene dens eller fra listen, sies de først. Det du ikke kan åpne, telles, men navngis ikke.

## Endre en tjeneste

:::steps
### Åpne innstillingene

Åpne tjenesten, åpne **Avansert** i sidemenyen, og klikk på **Innstillinger**.

### Gi den nytt navn eller beskriv den

Klikk på **Rediger detaljer** under **Tjenestedetaljer** for å endre **Visningsnavn**, **Beskrivelse**, **Tjenestenavn (service.name)** eller **Etiketter**. Telemetri matches etter **Tjenestenavn (service.name)**, så det er trygt å endre visningsnavnet og beholde eksisterende telemetri koblet til den samme tjenesten.

### Velg farge og teknologistabel

Under **Tjenesteinnstillinger** klikker du på **Rediger innstillinger**. **Tjenestefarge** markerer tjenesten i diagrammer og lister; en ny tjeneste får sin egen. **Teknologistabel** er valgfri: la den stå tom for å vise språket som er oppdaget fra telemetrien.

### Angi driftsmetadata

Klikk på **Rediger driftsmetadata** under **Driftsmetadata** for å angi tjenestens **Tjenestenivå**, **Livssyklus**, **Standard vaktpolicy**, **Repositorium-URL** og **Primær runbook-URL**.
:::

Den samme siden har tjenestens oppbevaring, sammenfoldet under **Flere innstillinger**. Kortene **Oppbevaring av telemetridata** og **Oppbevaring etter telemetritype** oppbevarer telemetrien lenger eller kortere enn prosjektets standard oppbevaring. De er en del av [Enterprise Edition](/docs/self-hosted/enterprise) og av Scale-planen på OneUptime Cloud; uten dem viser siden hva de tilfører, og tjenesten beholder prosjektets oppbevaring.

## Gi etiketter og eiere automatisk

Regler gir nye tjenester etiketter og eiere når de opprettes, også oppdagede tjenester. Du finner dem under **Tjenester → Innstillinger → Eierregler** og **Tjenester → Innstillinger → Etikettregler**; **Innstillinger** er lukket i starten i sidemenyen. Se [Etikett- og eierregler](/docs/configuration/label-and-owner-rules).

## Arkiver eller slett en tjeneste

Arkiver en tjeneste du ikke lenger følger med på, men som du vil beholde historikken for. En arkivert tjeneste er skjult i **Alle tjenester**, men den fortsetter å samle inn telemetri. Arkiver den fra siden **Innstillinger**, eller velg flere i listen. For å hente tilbake en, åpner du **Tjenester → Avansert → Arkivert**.

> [!WARNING]
> Når du sletter en tjeneste, slettes også source maps for den, og pipelinereglene for målinger og LLM-kostnadsbudsjettene som er satt for den. Hvis OneUptime fortsatt mottar telemetrien, opprettes tjenesten på nytt, uten etikettene, eierne og innstillingene du ga den. [Scrub-reglene](/docs/telemetry/drop-filters-and-scrub-rules#rens-sensitive-data) for den blir værende og renser den telemetrien som før. For å ta den av listen og beholde alt, arkiverer du den i stedet.

## Feilsøking

:::details En tjeneste vises to ganger
To verdier av `service.name` nådde OneUptime, for eksempel fra to versjoner av oppsettet ditt, eller etter at navnet ble endret bare på én side. Telemetri kobles på navn: sørg for at hver instans rapporterer samme `service.name`, og arkiver eller slett deretter tjenesten du ikke trenger lenger.
:::

:::details Tjenesten min er ikke i katalogen
Kontroller at telemetrien har et `service.name`. Telemetri fra en nettleser eller en mobilapp går i stedet til Real User Monitoring, og en vert eller klynge uten tjenestenavn legges under den verten eller klyngen.
:::

:::details Sist sett henger etter
**Sist sett** oppdateres omtrent én gang i minuttet, ikke for hver batch, så den kan henge omtrent et minutt etter den levende telemetrien.
:::

:::details En tjeneste viser «Ingen nylige data»
Ingenting har kommet fra den de siste 30 minuttene. Det er ventet for en tjeneste som bare sender telemetri mens den behandler forespørsler, når ingen kaller den. Hvis den burde behandle forespørsler, sjekk at den kjører, at OpenTelemetry-eksportøren når OneUptime, og at den fortsatt rapporterer samme `service.name`: et nytt navn starter en ny tjeneste.
:::

## Neste steg

:::cards
- [Loggutforsker](/docs/telemetry/logs-explorer): Søk i loggene til en tjeneste.
- [Sporutforsker](/docs/telemetry/traces-explorer): Følg forespørslene dens.
- [Unntak](/docs/telemetry/exceptions): Gå gjennom feilene den kaster.
- [Etikett- og eierregler](/docs/configuration/label-and-owner-rules): Gi nye tjenester etiketter og eiere.
:::
