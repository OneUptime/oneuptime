# Hendelser – Oversikt

En hendelse er posten teamet ditt jobber ut fra når noe ryker: hva som er berørt, hvor ille det er, hvor langt responsen har kommet, hvem som eier den, og alt som skrives ned underveis. Å erklære én tilkaller riktig vaktrotasjon, gir eierne beskjed og — hvis du vil — legger avbruddet ut på statussiden din, slik at kundene vet at du jobber med saken. Usikker på om et problem er en hendelse eller et varsel? [Hvilken skal jeg bruke?](/docs/introduction/which-one#hendelse-varsel-eller-en-annen-type-problem) stiller dem opp side om side.

:::cards
- [Opprette en hendelse](/docs/incidents/declaring-incidents): For hånd, fra en mal, fra en monitor, via API-et eller via et skjema.
- [Hendelsestilstander og alvorlighetsgrader](/docs/incidents/states-and-severities): Livssyklusen, og hva bekreftelse og løsning gjør.
- [Hendelsesnotater, eiere og feed](/docs/incidents/notes-owners-and-feed): Oppdateringer til kunder og til teamet ditt, og hvem som får høre om dem.
- [Koblede varsler](/docs/incidents/linked-alerts): Knytt varslene et avbrudd utløste til hendelsen som forklarer dem.
- [Episoder](/docs/incidents/episodes): Samle relaterte hendelser, og arbeid med dem som én.
- [Etteranalyser](/docs/incidents/postmortems): Skriv ned hva som skjedde, og publiser det på statussiden din.
- [Hendelsesinnstillinger og automatisering](/docs/incidents/settings): Maler, egendefinerte felt, roller, målinger og regler.
:::

## Kort fortalt

- **Et eget produkt** — åpne **Hendelser** fra menyen **Produkter** i topplinjen; listen ligger på `/dashboard/{projectId}/incidents`.
- **Tre forhåndsopprettede tilstander** — **Identifisert**, **Bekreftet** og **Løst** opprettes for hvert nytt prosjekt. Du kan legge til dine egne; de tre forhåndsopprettede kan gis nytt navn og ny farge, men aldri slettes.
- **Tre forhåndsopprettede alvorlighetsgrader** — **Kritisk hendelse**, **Større hendelse** og **Mindre hendelse**. En alvorlighetsgrad er en etikett med en farge og en rekkefølge — den har ingen egen atferd.
- **Fem veier inn** — veiviseren **Erklær hendelse**, **Opprett fra mal**, en kriterieregel på en monitor, `POST /api/incident` eller et [skjema](/docs/forms/index) som alle med lenken kan fylle ut.
- **Nummerert per prosjekt** — hver hendelse får et hendelsesnummer fra en teller per prosjekt, vist med prosjektets prefiks: `INC-42` i et nytt prosjekt, eller `#42` uten prefiks. Nummeret står foran tittelen på hendelsen på sidene dens, i nettleserfanen, i søket og i dialogene om den, så hendelser med samme tittel kan skilles fra hverandre.
- **To slags notater** — private notater (interne notater) for teamet ditt, offentlige notater for statussidens abonnenter.
- **Varsler knyttes til hendelser** — knytt varslene som hører til en hendelse, eller erklær en hendelse rett fra varsler — fra en varselliste eller fra et varsels egen side — og bekreft dem samtidig. Se [Koblede varsler](/docs/incidents/linked-alerts).
- **Innstillingene ligger under Hendelser, ikke under Prosjektinnstillinger** — tilstander, alvorlighetsgrader, maler, egendefinerte felt og regelmotorene ligger alle under **Hendelser → Innstillinger** og **Hendelser → Regler**.

## Slik fungerer det

Du kan erklære en hendelse for hånd klokken tre om natten, eller la en monitor erklære den i det øyeblikket kriteriene samsvarer. Uansett er hendelsen det samme objektet, med den samme livssyklusen og det samme papirsporet til slutt.

```mermaid title="Fra et problem til en koordinert respons"
flowchart TB
    subgraph ways["Fem veier inn"]
        direction LR
        wizard["Veiviser"]
        template["Mal"]
        monitor["Monitor"]
        api["API"]
        form["Skjema"]
        wizard ~~~ template ~~~ monitor
        api ~~~ form
    end
    ways --> incident["Ny hendelse"]
    incident --> rules["Hendelsesregler<br/>kjører"]
    rules --> oncall["Vaktpolicyer<br/>tilkaller"]
    rules --> owners["Eierne får<br/>beskjed"]
    rules --> pages["Statussider<br/>oppdateres"]
    oncall --> feed["Hendelse Feed"]
    owners --> feed
    pages --> feed
```

### 1. Den blir erklært

Fem veier fører til det samme objektet:

- **By hand** — klikk på **Erklær hendelse** i listen over hendelser. Det åpner veiviseren **Erklær ny hendelse**, som har tre trinn: **Hendelsesdetaljer**, **Berørte ressurser**, **Vakt og roller**. Det første trinnet spør om en tittel, en alvorlighetsgrad og en beskrivelse, og det de fleste hendelser aldri trenger, er brettet sammen under **Flere felt**. Bare det første trinnet spør om noe du må svare på: **Neste** går gjennom resten, og **Erklær hendelse** står på sammendraget til slutt.
  - **Fra varsler** — **Erklær hendelse** på et utvalg varsler, eller i overskriften til ett varsel, åpner den samme veiviseren, forhåndsutfylt fra varslene, knytter dem til den nye hendelsen og bekrefter dem, med mindre du fjerner haken, slik at de slutter å eskalere — se [Koblede varsler](/docs/incidents/linked-alerts).
  - **Fra Spør AI** — be om en hendelse i [Spør AI](/docs/ai/ask-ai): den erklærer den som deg, knyttet til ressursen du spurte fra siden til, for eksempel en verts. For å registrere et problem som noen allerede tar seg av, eller som allerede er over, ber du om den bekreftet eller løst: den starter i den tilstanden og tilkaller ingen — se [Erklært allerede bekreftet eller løst](/docs/incidents/declaring-incidents#erklært-allerede-bekreftet-eller-løst).
- **Fra en mal** — klikk på **Opprett fra mal** og velg en lagret **Hendelsesmal**. Maler forhåndsutfyller tittel, beskrivelse, alvorlighetsgrad, starttilstand, ressurser, vaktpolicyer, eiere og etiketter.
- **Fra en monitor** — en kriterieregel på en monitor med bryteren «erklær en hendelse» slått på oppretter hendelsen automatisk i det øyeblikket filtrene samsvarer. Titler og beskrivelser støtter der `{{variable}}`-maler.
- **Via API-et** — `POST /api/incident` med en API-nøkkel. Serveren fyller ut `declaredAt`, opprettelsestilstanden og hendelsesnummeret for deg.
- **Via et skjema** — noen utenfor teamet ditt fyller ut et skjema du har delt som en lenke, uten en OneUptime-konto. Hendelsen erklæres skjult for statussider, fra skjemaets hendelsesmal hvis det har en. Se [Skjemaer](/docs/forms/index).

Arbeidsflyter åpner også hendelser: [Huntress](/docs/integrations/huntress)-arbeidsflyten gjør hver hendelsesrapport som SOC-en sender, til én hendelse, som tilkaller vaktpolicyen du velger. Se [Opprette en hendelse](/docs/incidents/declaring-incidents) for gjennomgangen felt for felt.

### 2. De riktige personene får vite det

Ved opprettelsen kjører OneUptime automatiseringen du har satt opp: personvernregler, eierregler, etikettregler, vaktregler og runbook-regler. Alle vaktpolicyer som er knyttet til hendelsen — for hånd, fra en mal eller lagt til av en vaktregel som samsvarer — kjøres parallelt.

Eierne får beskjed via kanalene hver av dem har slått på under **Brukerinnstillinger → Varslingsinnstillinger**: e-post, SMS, taleanrop, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost eller webhook. Har en hendelse ingen eiere i det hele tatt, går varslingen til Prosjekteiere i stedet for å gå tapt.

Er hendelsen synlig på en statusside, og er varslinger til abonnenter slått på, får abonnentene også beskjed: abonnentene på hver statusside som viser en av monitorene, eller bare dem på sidene du har begrenset den til. Se [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience) for å gi hver målgruppe sin egen statusside.

> [!NOTE]
> Varslinger sendes av en planlagt jobb som kjører hvert minutt, så regn med opptil omtrent ett minutts forsinkelse i stedet for en umiddelbar sending.

### 3. Teamet ditt jobber med den

De som responderer, bekrefter hendelsen, legger til berørte ressurser, knytter varslene som hører til den, kjører runbooks, tildeler hendelsesroller og skriver ned det de finner ut — private notater til teamet, offentlige notater til kundene, pluss sidene **Rotårsak** og **Utbedring** når bildet blir klarere. Alt de gjør, havner i **Hendelsesfeed** på siden **Oversikt**.

### 4. Den blir løst

Et klikk på **Løs** flytter hendelsen til den løste tilstanden, registrerer det i tilstandstidslinjen, stopper varighetsklokken, gir fra seg monitorene den holder, og fjerner hendelsen fra den aktive delen av enhver statusside den ble vist på. Ingenting annet trenger å endres — en statusside viser bare hendelser i en tilstand over den løste tilstanden. Se [Hva løsning gjør](/docs/incidents/states-and-severities#hva-løsning-gjør).

Deretter kan du skrive en [etteranalyse](/docs/incidents/postmortems) og eventuelt publisere den på statussiden.

## Nøkkelbegreper

En håndfull ord går igjen på hver annen side i denne delen. Få dem på plass først. Se [Ordliste](/docs/introduction/glossary) for ordene som brukes på tvers av OneUptime.

| Begrep                 | Hva det betyr                                                                                                                                       |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Hendelse**           | Selve posten — tittel, beskrivelse, alvorlighetsgrad, gjeldende tilstand, berørte ressurser og alt som skrives på den under responsen.              |
| **Hendelsestilstand**  | Hvor hendelsen er i livssyklusen sin. En rad i prosjektet med navn, farge og `order`, pluss flaggene som gir den mening.                            |
| **Hendelsens alvorlighetsgrad** | Hvor ille det er. En rad i prosjektet med navn, farge og `order`. Ren klassifisering — ingenting i produktet behandler én alvorlighetsgrad spesielt. |
| **Hendelsesnummer**    | En teller per prosjekt, vist som `#42`, eller med et prefiks du setter opp, som `INC-42`.                                                           |
| **Berørte ressurser**  | Monitorene, vertene, Kubernetes-klyngene, Docker-vertene, tjenestene og annen infrastruktur du knytter til hendelsen.                              |
| **Offentlig notat**    | En oppdatering skrevet for statussidens lesere og abonnenter. Den vises på statussidens tidslinje.                                                  |
| **Privat notat**       | Et internt notat (modellen `IncidentInternalNote`) for teamet som responderer. Det når aldri en statusside.                                         |
| **Eier**               | En bruker eller et team med ansvar for hendelsen. Eierne får beskjed når den opprettes, når det publiseres notater, og når tilstanden endres.         |
| **Hendelsesfeed**      | Aktivitetstidslinjen du bare kan legge til i, på hendelsens **Oversikt**, med tilstandsendringer, notater, eierendringer, regelkjøringer og varslinger. |
| **Tilstandstidslinje** | Oversikten over hvilken tilstand hendelsen var i, når og hvor lenge — med abonnentenes varslingsstatus for hver overgang.                              |
| **Tilknyttet varsel**  | Et varsel som er knyttet til hendelsen som en del av responsen. Et varsel kan være knyttet til mer enn én hendelse og beholder sin egen tilstand.    |

## De tre tilstandene OneUptime oppretter for hvert prosjekt

Når et prosjekt opprettes, oppretter OneUptime nøyaktig tre hendelsestilstander, i denne rekkefølgen:

```mermaid title="Tilstandene hvert nytt prosjekt starter med"
stateDiagram-v2
    direction TB
    [*] --> Identified: erklært
    Identified --> Acknowledged: Bekreft
    Identified --> Resolved: Løs
    Acknowledged --> Resolved: Løs
    Resolved --> [*]
```

| Tilstand         | Rekkefølge | Farge              | Hva den betyr                                                             |
| ---------------- | ---------- | ------------------ | ------------------------------------------------------------------------- |
| **Identifisert**   | 1          | Rød (`#fd625e`)    | Tilstanden en helt ny hendelse havner i. Dette er opprettelsestilstanden. |
| **Bekreftet**    | 2          | Gul (`#ffbf53`)    | Noen har tatt hendelsen og jobber med den.                                |
| **Løst**         | 3          | Grønn (`#2ab57d`)  | Hendelsen er over. Det er løsningen som tar den bort fra statussiden din. |

Navnene er bare etiketter — det som faktisk styrer atferden, er tre booleans på tilstandens rad: `isCreatedState`, `isAcknowledgedState` og `isResolvedState`. Et prosjekt har én tilstand med hvert flagg.

Det skillet betyr mer enn det høres ut som:

- `isCreatedState` avgjør hvor en ny hendelse starter. Velges ingen tilstand uttrykkelig ved opprettelsen, finner OneUptime prosjektets opprettelsestilstand og bruker den.
- `isAcknowledgedState` og `isResolvedState` markerer den bekreftede og den løste tilstanden. Hvor en hendelses tilstand står i forhold til dem, styrer knappene **Bekreft** og **Løs** i hendelsens overskrift og telleren **Aktive hendelser** i sidemenyen: en hendelse i den bekreftede tilstanden eller en senere tilstand er bekreftet, og en hendelse i den løste tilstanden eller en senere tilstand er løst.
- **Aktive hendelser** er utelukkende definert som «den gjeldende tilstanden står over den løste tilstanden». En egen tilstand du legger til over den løste tilstanden, er derfor aktiv; en du plasserer etter den, teller som løst, slik den løste tilstanden selv gjør.

> [!NOTE]
> Den første forhåndsopprettede tilstanden heter **Identifisert**, selv om flere beskrivelser i produktet fortsatt kaller den opprettelsestilstanden («created»). Ser du etter «Created» i prosjektets liste over tilstander, er det raden som heter **Identifisert**.

Du kan legge til dine egne tilstander under **Hendelser → Innstillinger → Tilstander og alvorlighetsgrad → Hendelsesstatus**. En ny tilstand legges til rett over den løste tilstanden, og du drar radene for å endre rekkefølgen; kolonnen **Teller som** viser hva en hendelse i hver tilstand teller som — ikke bekreftet, bekreftet eller løst. De tre tilstandene med flagg har merket **Innebygd**: de beholder rekkefølgen sin og kan ikke slettes, men du kan gi dem nytt navn og ny farge og flytte dem, og derfor leser grensesnittet tilstandsnavn dynamisk.

Rekkefølgen håndheves og er ikke kosmetisk: en hendelse kan ikke gå til en tilstand som står tidligere i rekkefølgen enn den nåværende. Alle detaljer står i [Hendelsestilstander og alvorlighetsgrader](/docs/incidents/states-and-severities).

## De tre alvorlighetsgradene OneUptime oppretter for hvert prosjekt

Hvert nytt prosjekt får også tre alvorlighetsgrader:

| Alvorlighetsgrad      | Rekkefølge | Farge                    | Hva den betyr                                               |
| --------------------- | ---------- | ------------------------ | ----------------------------------------------------------- |
| **Kritisk hendelse** | 1          | Mørkerød (`#b70400`)     | Svært stor påvirkning på kundene, som krever umiddelbar respons. |
| **Større hendelse**    | 2          | Rød (`#fd625e`)          | Betydelig påvirkning, som vanligvis krever umiddelbar respons. |
| **Mindre hendelse**    | 3          | Gul (`#ffbf53`)          | Liten påvirkning, vanligvis håndtert i arbeidstiden.        |

Alvorlighetsgrader har `name`, `description`, `color` og `order` og ingenting annet. Det finnes ingen flagg, og ingen kodebane behandler «Kritisk hendelse» annerledes enn noen annen rad. Alvorlighetsgraden er hvordan mennesker prioriterer, og den kan brukes som treffkriterium når du skriver vaktregler — men å velge en alvorlighetsgrad tilkaller ikke i seg selv noen.

Rediger eller legg til alvorlighetsgrader under **Hendelser → Innstillinger → Tilstander og alvorlighetsgrad → Hendelsesalvor**. De fullstendige forhåndsopprettede beskrivelsene står i [Hendelsestilstander og alvorlighetsgrader](/docs/incidents/states-and-severities).

## Hvor hendelsene ligger i dashbordet

Åpne **Hendelser** fra menyen **Produkter** i topplinjen. Sidemenyen er delt inn i seksjoner:

| Seksjon       | Hva du gjør der                                                                                                                                                            |
| ------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Oversikt**  | **Alle hendelser**, **Aktive hendelser**, **Etteranalyser** og **Handlingspunkter** — den andre har et rødt merke med antallet hendelser i en tilstand over den løste tilstanden, den tredje viser etteranalysen for hver hendelse, for filtrering etter eier, alvorlighetsgrad eller status, og den fjerde viser handlingspunktene fra alle etteranalyser, med den tidligste fristen først. Se [Etteranalyser](/docs/incidents/postmortems#se-alle-handlingspunkter). |
| **Episoder**  | Hendelsesepisoder, en egen grupperingsfunksjon med egne sider.                                                                                                            |
| **KI**        | **Innsikt**, **Aktivitet**, **Innstillinger**: hva OneUptime AI har lært av hendelsene dine og alt den har gjort for dem, og hva den kan gjøre på egen hånd — med reglene for hvilke hendelser den undersøker og retter. Se [AI SRE](/docs/ai/ai-sre). |
| **Arbeidsområde** | Chatarbeidsområdene prosjektet har koblet til: **Slack**, **Microsoft Teams**, **Mattermost** og **Matrix**, hver med sine varslingsregler for hendelser. Er ingen av dem koblet til, inneholder den **Koble til et arbeidsområde**, en side som viser hvert av dem og hvordan det kobles til. |
| **Regler**    | Regelmotorene: **Alle regler**, **Grupperingsregler**, **Vaktregler**, **Eierregler**, **Runbook-regler**, **Personvernregler**, **Etikettregler**, **SLA-regler**, **Påminnelsesregler** og deretter **Revisjonslogger**: hvem som opprettet, endret eller slettet en av dem, og når. |
| **Innstillinger** | **Tilstander og alvorlighetsgrad**, **Maler og notater**, **Felt og arbeidsflyt**, **Nummerering**, **Dataoppbevaring**. |

**Oversikt** og **Episoder** er åpne; **KI**, **Arbeidsområde**, **Regler**, **Innstillinger** og **Utvikler** er brettet sammen som standard, slik at menyen åpner på listene du bruker hver dag. Klikk på tittelen til en seksjon for å brette den ut og finne sidene resten av denne dokumentasjonen viser til; en seksjon åpner seg også av seg selv når du er på en av sidene i den. Konfigurasjonen av hendelser ligger ikke under prosjektinnstillingene; den ligger helt her.

Selve listen over hendelser viser **Hendelsesnummer**, **Tittel**, **Tilstand**, **Alvorlighetsgrad**, **Bekreftet av** (hvem som gjorde det, med tidspunktet under pekeren), **Berørte ressurser**, **Erklært**, **Løst** (når det ble løst; kolonnen er skjult til du slår den på under **Kolonner** i menyen **⋯** på listen), **Varighet**, **Etiketter** og **Eiere**. Menyen **⋯** på slutten av raden til hver hendelse tilbyr **Bekreft** og **Løs** så lenge hendelsen kan ta det steget, **Endre tilstand**, **Endre alvorlighetsgrad**, **Tildel til meg** til du eier den, og **Legg til eier** for å gi den videre til noen andre. Velg flere hendelser for å gjøre det samme med alle samtidig.

## Hva hver side på en hendelse viser

Åpne en hendelse, og den egne sidemenyen grupperer sidene slik:

| Seksjon i sidemenyen | Sider                                                                                     |
| -------------------- | ----------------------------------------------------------------------------------------- |
| **Oversikt**         | **Oversikt**, **Tilstandstidslinje**, **SLA**                                             |
| **Undersøkelse**     | **Beskrivelse**, **Rotårsak**, **Utbedring**, **Runbooks**, **Etteranalyse**, **Tilknyttede varsler** |
| **Team**             | **Roller**, **Vaktutførelser**, **Eiere**                                                 |
| **Varslinger**          | **Varslingslogger**, **KI-aktivitet** — brettet sammen til du klikker på **Varslinger**            |
| **Notater**          | **Private notater**, **Offentlige notater**                                               |
| **Utvikler**         | **Terraform**, **Crossplane**, **API**, **CLI**, **AI-assistenter** — brettet sammen til du klikker på **Utvikler** |
| **Avansert**         | **Egendefinerte felt**, **Innstillinger**, **Revisjonslogger**, **Slett hendelse** — brettet sammen til du klikker på **Avansert** |

Hva hver side inneholder:

- **Oversikt** — responsen med ett blikk. Overskriften nevner **Hendelsesleder** — den som har prosjektets primære rolle under **Hendelsesroller** — og hendelsens **Eiere**, team først. Så lenge ingen har rollen og hendelsen er åpen, står **Tildel** på dens plass og åpner en liste over prosjektets personer rett under seg: klikk på noen for å gi dem rollen, så nevner toppen og **Hendelsesroller** dem med en gang. En løst hendelse viser **Ikke tildelt**. Så lenge hendelsen er åpen, gir hendelseslederens navn rollen videre: Pek på det, så vises en blyant etter rollens navn, en ring rundt navnet og **Klikk for å tildele på nytt** under det. Klikk på det, eller trykk Enter på det, så åpnes den samme listen under navnet, med personen som har rollen, avkrysset: Den du velger, overtar rollen i ett trinn, og overskriften, **Hendelsesroller** og feeden viser det med en gang. Å gi en rolle videre tilbys dem som kan endre hendelsens roller: rollene **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Hendelsesadministrator** og **Hendelsesmedlem**, eller **Edit Incident Member** i en egendefinert rolle, når tillatelsen deres når denne hendelsen. For alle andre er navnet vanlig tekst. **Tildel på nytt** på kortet **Hendelsesroller** gir enhver av hendelsens roller videre på samme måte, og krever den samme tillatelsen. Raden av tilstander i toppen viser hvor langt hendelsen har kommet: under hver tilstand den har nådd, når det var, hvem eller hva som flyttet den dit og hvor lenge etter at den ble erklært, og under den første hvor lenge etter at påvirkningen startet, når det er registrert. Hvor lenge den har vart, står ved siden av alvorlighetsgraden. Kortet **Hva som skjedde** står øverst på siden — hendelsens beskrivelse og **Rotårsak**, som ett **Rediger** endrer sammen — deretter kortet **OneUptime AI** — hva OneUptime AI fant, eller hvorfor den ikke startet — med **Hendelsesfeed** under dem. Når en monitor har erklært hendelsen, nevner **Evalueringsdetaljer** under rotårsaken filtrene som samsvarte, og hva hvert fant, og **Vis detaljer** legger til et utdrag av svaret og selve kontrollen. Se [Hva en hendelse eller et varsel tar vare på av kontrollen](/docs/monitor/criteria-and-statuses#hva-en-hendelse-eller-et-varsel-tar-vare-på-av-kontrollen). Når en målingsmonitor har erklært hendelsen, viser telemetrikortet målingene monitoren overvåket rundt starten av hendelsen, med verdien monitoren sammenlignet dem med tegnet som en linje, hendelsens egne øyeblikk merket i diagrammene og det monitoren evaluerte skravert: velg et annet tidsrom (timen eller dagen før den startet, fra starten til nå, det monitoren så, eller ditt eget), dra over et diagram for å zoome inn, eller bytt en måling, filtrer den eller legg til en til, alt uten å forlate hendelsen. Fanene for logger, spor og unntak følger det samme tidsrommet, og sidens adresse tar vare på det du endret, slik at en lenke til den åpner de samme diagrammene. Når en logg-, spor- eller unntaksmonitor har erklært den, viser kortet det monitorens spørring fant i vinduet den evaluerte, med de andre signalene på faner ved siden av: velg et annet tidsrom rundt hendelsen, eller ditt eget, og alle fanene følger; dra over volumdiagrammet for å zoome inn, og **Tilbakestill** går tilbake til det monitoren så. Ved siden av står kortet **Berørte ressurser**, med monitorstatusen hendelsen setter, kortet **Video Call**, kortet **Hendelsesdetaljer** (vaktpolicyer, abonnentvarsler, statussidene den er begrenset til, etiketter, hendelsesnummer og hendelsens ID på en liten linje **ID** nederst, ett klikk fra utklippstavlen), **Hendelsesroller** og hendelsens egendefinerte felt. Har prosjektet ditt [målinger](/docs/incidents/settings#målinger), sier et kort **Målinger** under **Hendelsesdetaljer** hva hver måling viser for denne hendelsen: **12 minutter**, **Har pågått i 5 minutter**, **Ikke nådd**.
- **Tilstandstidslinje** — hver tilstand hendelsen har vært i, tegnet som en tidslinje: et bånd med hver tilstand så lang som den varte, og under det hver endring med start og slutt, varighet og abonnentenes varslingsstatus. **Vis årsak** og **Vis logger** forklarer hvorfor hver endring skjedde, og **Tabell** viser de samme endringene som en tabell, med **Begynner den**, **Slutter den** og **Varighet**.
- **SLA** — oppfølging av SLA for denne hendelsen.
- **Beskrivelse**, **Rotårsak**, **Utbedring** — tre Markdown-sider. Beskrivelsen er den som vises på statussiden din. Siden Rotårsak viser også målingene bak hendelsen, slik oversiktens telemetrikort gjør, så du kan lese dem over et hvilket som helst tidsrom rundt hendelsen mens du skriver ned hvorfor den skjedde. Når hendelsen ikke har tatt vare på et øyeblikksbilde av en målingskontroll (en som er erklært for hånd på en målingsmonitor, for eksempel), viser siden målingene til den monitoren slik monitoren leser dem nå, og sier fra om det.
- **Runbooks** — runbook-kjøringene som er knyttet til denne hendelsen.
- **Etteranalyse** — rapporten og vedleggene, som du eventuelt kan publisere på statussiden. Teamet ditt skriver den sammen, på siden: alle som har den åpen, ser hver endring mens den skrives, og kan kommentere ordene i den og nevne personene den trenger. Det finnes ingen knapp for å lagre, og **Versjonshistorikk** tar vare på de tidligere versjonene. **Generate with AI** skriver et utkast til den for deg, og **Bruk mal** — vist når prosjektet har en mal for etteranalyse — starter den fra en mal. Vedleggene og statussiden ligger på kortet **Publisering**, under den: **Rediger publisering** spør om **Vedlegg til etteranalyse**, og deretter om **Publiser på statussiden**; bare mens det er slått på, spør den om **Varsle abonnenter** og **Etteranalyse publisert**, som settes til nå når du slår på publisering. Abonnentene får beskjed én gang, når etteranalysen publiseres: første gang statussiden viser den, noe som krever **Publiser på statussiden** slått på og et skrevet notat. Lagres den på nytt, eller redigeres den mens den er publisert, oppdateres statussiden, og ingen får beskjed; publiseres den på nytt etter å ha blitt tatt av statussiden, får de beskjed igjen. En etteranalyse som publiseres mens hendelsen er skjult, sendes når hendelsen gjøres synlig. Se [Etteranalysen](/docs/status-pages/subscribers#etteranalysen). Kortet **Etteranalyse** viser også hvor langt etteranalysen har kommet, for eksempel **Ikke startet**, **Utkast** eller **Fullført**, og hvem som eier den: se [Etteranalyser](/docs/incidents/postmortems).
- **Tilknyttede varsler** — varslene som er knyttet til denne hendelsen, med hvert varsels gjeldende tilstand, og hvem som knyttet det og når. Varsler har en tilsvarende side **Tilknyttede hendelser**. Se [Koblede varsler](/docs/incidents/linked-alerts).
- **Roller**, **Vaktutførelser**, **Eiere** — hvem som jobber med den, hvilke policyer som ble kjørt, og hvem som får beskjed.
- **Varslingslogger**, **KI-aktivitet**, **Revisjonslogger** — hva som ble sendt, og hva som ble endret.
- **Private notater** og **Offentlige notater** — hva teamet ditt og kundene dine fikk vite. Se [Hendelsesnotater, eiere og feed](/docs/incidents/notes-owners-and-feed).
- **Egendefinerte felt**, **Innstillinger**, **Slett hendelse** — siden **Innstillinger** inneholder **Synlig på statussiden** og **Privat hendelse**, kortet **Statussideomfang** som begrenser hendelsen til noen statussider, og kortet **Påminnelser**, der bryteren **Send påminnelser** lagres så snart du slår den om og viser når neste påminnelse sendes.

## Hvem fikk beskjed

En hendelses **Oversikt** har et kort, **Hvem fikk beskjed**. Det viser hvem OneUptime ga beskjed om hendelsen, hvordan, og hva som mislyktes, lest fra det som skjedde: kjøringene av vaktpolicyene og hver Slack-, Microsoft Teams- eller Mattermost-melding, e-post, SMS, hvert anrop, hver push-varsling, WhatsApp- og Telegram-melding og webhook som er sendt om den.

- De første ordene teller personene og kanalene som fikk beskjed, sier hvem som bekreftet hendelsen og hvor lenge etter den første tilkallingen, og hvor mange varslinger som mislyktes.
- Hver person får én linje: hvordan tilkallingen nådde dem (vaktpolicyen, nivået, teamet eller vaktplanen), hvordan, og hvor de står: **Bekreftet**, **Varslet**, **Sender**, **Mislyktes** eller **Ikke kalt opp**. **Vis detaljer** viser hver tilkalling og hver varsling i tidsrekkefølge, med hvorfor en mislyktes, eller hvorfor noen ikke ble kalt opp.
- Et team eller en vaktplan som ikke nådde noen, en policy som ikke har kalt opp ennå (for eksempel en som venter på arbeidstiden), kanalene det ble skrevet i og statussidens abonnenter får også én linje hver. En travel hendelse viser de første personene, og resten er ett klikk unna.
- Så lenge hendelsen er åpen, leser kortet på nytt med noen sekunders mellomrom i hendelsens første fem minutter, og deretter én gang i minuttet.
- Det viser bare det du allerede kan lese: kortet til en privat hendelse er for dem som kan åpne hendelsen, og varslinger eller kjøringer av vaktpolicyer du ikke kan åpne, telles under listen og nevnes aldri. **Varslingslogger** har hver melding i sin helhet.

## Slik passer hendelser inn i resten av OneUptime

- **Monitorer oppdager problemet; hendelser registrerer det.** En kriterieregel på en monitor kan erklære en hendelse automatisk og forhåndsutfylle tittel, alvorlighetsgrad, vaktpolicyer, eiere, etiketter og utbedringsnotater. Se [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating) for variablene som er tilgjengelige der.
- **Varsler er signalene; hendelser er responsen.** Knytt varslene en hendelse forklarer til den, fra begge sider, og to prosjektbrytere, som er slått på i nye prosjekter, bekrefter og løser de varslene sammen med hendelsen. Se [Koblede varsler](/docs/incidents/linked-alerts).
- **Vaktpolicyer står for tilkallingen.** Knytt policyer på trinnet **Vakt og roller** i veiviseren for å erklære, på en mal eller via **Hendelser → Regler → Vaktregler**. Hver regel som samsvarer, utløses — det som kjøres, er foreningen av alle treff pluss alt som er knyttet direkte, uten duplikater.
- **Runbooks forteller folk hva de skal gjøre.** Runbook-regler knytter automatisk til en prosedyre når en samsvarende hendelse opprettes, og de som responderer, kan starte en for hånd fra hendelsen. Se [Runbooks – Oversikt](/docs/runbooks/index).
- **Statussider informerer kundene.** En hendelse vises i en statussides aktive liste når siden viser en av monitorene, siden har hendelser slått på, hendelsen er merket som synlig på statussiden, og den gjeldende tilstanden står over den løste tilstanden. En hendelse som er begrenset til noen statussider, vises bare på dem. Private hendelser er alltid skjult for alle statussider. Se [Statussider – Oversikt](/docs/status-pages/index) og [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience).
- **Arbeidsflyter automatiserer rundt den.** Med utløserne **Ved oppretting: Hendelse**, **Ved oppdatering: Hendelse**, **Ved oppretting eller oppdatering: Hendelse** og **Ved sletting: Hendelse** bygger du automatisering uten kode på toppen av hendelsens livssyklus. Se [Oversikt over arbeidsflyter](/docs/workflows/index).

## Neste steg

:::cards
- [Opprette en hendelse](/docs/incidents/declaring-incidents): Gå gjennom veiviseren felt for felt, eller erklær fra en mal, en monitor eller API-et.
- [Hendelsestilstander og alvorlighetsgrader](/docs/incidents/states-and-severities): Legg til dine egne tilstander, og se nøyaktig hva hver av dem gjør.
- [Statussider – Oversikt](/docs/status-pages/index): Hvordan hendelser når kundene dine.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): Hvem som får beskjed når en hendelse beveger seg.
:::
