# Runners

En **runbook-agent**, som heter **Runner** i dashbordet, er en liten selvhostet prosess som kjører JavaScript-, Bash-, SSH- og kubectl-trinnene i runbookene dine **i din egen infrastruktur**. OneUptime Worker kjører aldri skriptene dine: den setter dem i kø, og Runneren som forfatteren av trinnet valgte, tar hver jobb, kjører den og sender resultatet tilbake. Denne siden er for dem som installerer og drifter Runnere. Et trinn som ikke velger noen Runner, kjører på [prosjektets standard-Runner](#prosjektets-standard-runner), hvis du har angitt en; ellers kjører et JavaScript-trinn på en [global Runner](#globale-runnere), en av dem OneUptime kjører for alle prosjekter.

:::cards
- [Installer en Runner](#installer-en-runner): Fra dashbordet til en tilkoblet container i fem trinn.
- [Pek et trinn mot en Runner](#pek-et-trinn-mot-en-runner): Bind et trinn til Runneren som skal kjøre det.
- [Prosjektets standard-Runner](#prosjektets-standard-runner): Runneren et trinn eller et koderepositorium kjører på når det ikke velger noen.
- [Globale Runnere](#globale-runnere): Runnerne OneUptime kjører for alle prosjekter, og hva de kjører.
- [Tidsavbrudd](#tidsavbrudd): Claim- og kjøringstidsavbrudd, og hvordan de virker sammen.
- [Miljøvariabler](#miljøvariabler): Hva containeren leser ved oppstart.
:::

## Slik fungerer det

```mermaid title="Hva som krysser nettverket mellom en Runner og OneUptime"
flowchart TB
    subgraph cloud["OneUptime"]
        direction LR
        worker["Workeren setter trinnet i kø"]
        ingest["Runner-API"]
    end
    subgraph yours["Din infrastruktur"]
        direction LR
        runner["Runner-container"]
        targets["Verter, klynger, interne tjenester"]
    end
    worker --> ingest
    runner -->|"Utgående HTTPS, Runner-ID og nøkkel"| ingest
    ingest -->|"Tatt jobb med hemmelighetene"| runner
    runner -->|"Skript, SSH eller Kubernetes-API"| targets
```

1. Du oppretter en Runner i OneUptime. OneUptime genererer en ID og en hemmelig nøkkel for den.
2. Du kjører Runner-containeren på en vert i infrastrukturen din med den ID-en, den nøkkelen og OneUptime-URL-en din.
3. Runneren ber OneUptime om arbeid hvert 5. sekund og melder hvert 60. sekund at den er i live.
4. Når du skriver et JavaScript-, Bash-, SSH- eller kubectl-trinn, velger du Runneren fra en nedtrekksliste under trinnets **Flere felt**. Trinnet bindes til den Runneren. Et trinn som ikke velger noen, kjører på prosjektets standard-Runner, hvis du har angitt en, og ellers kjører et JavaScript-trinn på **Global Runner**.
5. Når trinnet kjører, setter Workeren en jobb i kø med `targetAgentId` satt til den Runneren. Bare den Runneren kan ta den.
6. Runneren kjører jobben lokalt — `bash -c <script>` for Bash og kubectl, Runnerens egen JavaScript-sandkasse for JavaScript, en SSH-forbindelse som kjører skriptet med bash på maskinen — fanger resultatet, skjuler trinnets hemmeligheter i det og sender det tilbake. Worker gjenopptar runbooket med resultatet.

Runneren trenger bare **utgående HTTPS** til OneUptime-instansen din. Den godtar ingen innkommende forbindelser.

En Runner holder bare sin ID og nøkkel. Alt annet mottar den med jobben den tar: et skript med [runbook-variablene](/docs/runbooks/variables) det nevner satt inn, og nøkkelen eller passordet til et SSH-trinn eller kubeconfigen til et kubectl-trinn. Den får bare en hemmelighet når hemmeligheten tillater det. Derfor kan alle som har en Runners nøkkel, opptre som den Runneren: behandle nøkkelen som hemmelighetene den kan bruke.

## Hvorfor skript kjører på en Runner

Å kjøre skript på OneUptime Worker hadde to problemer:

- **Tillitsgrense.** Alle som kunne skrive et runbook, kunne kjøre kode på Workeren med tilgang til alt Workeren kunne nå.
- **Rekkevidde.** De fleste nyttige trinn virker på _din_ infrastruktur ("start denne tjenesten på nytt", "slå opp en post i den interne databasen vår"), ikke på OneUptimes.

Med Runnere kjører de trinnene på en vert du kontrollerer, og du bestemmer hva den verten har lov til. HTTP-forespørsels- og AI-trinn kjører fortsatt på Workeren, fordi de ikke trenger noe fra nettverket ditt.

## Globale Runnere

Globale Runnere er Runnerne OneUptime kjører for alle prosjekter. Et JavaScript-trinn som ikke velger sin egen Runner, kjører på en av dem, med mindre prosjektet har en [standard-Runner](#prosjektets-standard-runner), så du kan skrive det før du installerer noe som helst. **Runbooks → Runbook-agenter** viser dem under **Globale Runnere**, over dine egne Runnere, og nedtrekkslisten **Runner** i et JavaScript-trinn tilbyr **Global Runner** først, eller rett etter prosjektets standard-Runner. Nedtrekkslisten i et Bash-, SSH- eller kubectl-trinn viser den sist, nedtonet, med **Kjører bare JavaScript-trinn.** De trinnene kjører på en av dine egne Runnere, inne i nettverket ditt, aldri på en som alle prosjekter deler.

| | Global Runner | Din egen Runner |
| --- | --- | --- |
| Trinn den kjører | JavaScript | JavaScript, Bash, SSH og kubectl |
| Hva et trinn kan nå | Offentlige internettadresser | Det verten kan nå |
| Lengste kjøring for et trinn | 5 minutter | 1 time |
| Hemmelige variabler | De du lar globale Runnere bruke | De som viser den |
| Bash-kommandoene til OneUptime AI | Aldri | For AI-reglene som velger den |
| Koderettingene til OneUptime AI | Åpnet for gjennomgang uten å bli bygget eller testet | Bygget og testet før pull requesten åpnes |

En global Runner kjører trinnene til mange prosjekter, så hvert trinn holdes atskilt fra alle andre:

- Hvert trinn kjører i sin egen JavaScript-sandkasse, laget for det trinnet og kastet etterpå: ingen filer, ingen prosesser, ingen miljøvariabler og ingenting som tas vare på fra ett trinn til det neste. Selve sandkassen kjører i en prosess som startes bare for det ene trinnet, som en egen bruker: prosessen har ingenting av Runnerens nøkkel, innstillinger eller filer, og avsluttes med trinnet. Trinnets prosess har dessuten ikke eget nettverk — den kan ikke åpne noen socket — så kode som slapp ut av sandkassen, når ingenting av seg selv, verken klyngen din, Docker Compose-nettverket ditt, Kubernetes-API-et eller et sky-metadata-endepunkt; Runneren utfører trinnets HTTP-forespørsler for den, gjennom den samme kontrollen. Dette gjelder på Docker Compose og i Kubernetes, inkludert den begrensede sikkerhetskonteksten til OpenShift, uten noen ekstra capability.
- HTTP-forespørslene dens når bare offentlige internettadresser, aldri en privat, loopback- eller link-local-adresse eller et sky-metadata-endepunkt, så en global Runner når aldri nettverket ditt.
- Den får bare en hemmelig variabel når variabelens bryter **Globale Runnere kan bruke den** er slått på, og bare for et trinn i variabelens eget prosjekt.
- Et prosjekt kjører høyst tre trinn om gangen på globale Runnere, så ingen prosjekter holder dem for seg selv.

En global Runner tar også koderettingene til OneUptime AI, i hvert koderepositorium som jobber på **Global Runner**. Den skriver hver retting og pusher grenen dens, og OneUptime åpner pull requesten, men den kjører ingen kommando, heller ikke repositoriets oppsett-, bygge- og testkommandoer, så pull requesten sier at kontrollen ble hoppet over. Den når bare Git-servere på internett, over HTTPS, unntatt på en selvhostet OneUptime, der den også kan nå de private Git-serverne som serveren selv kan nå. Den handler bare for rettingene den tar, og får et repositoriums token bare mens den jobber med en retting der. Tokenet til et GitHub-repositorium når bare det ene repositoriet og pusher til det, men åpner ingen pull request; tokenet til et GitLab-repositorium er, der GitLab lar OneUptime lage det, et prosjekttilgangstoken laget for den ene rettingen, som bare når det ene prosjektet, pusher og ikke kaller noe API, og utløper av seg selv senest ved slutten av neste dag i UTC. Begge trekkes tilbake når rettingen er ferdig.

En global Runner som er eldre enn 14.0.94, eller som er startet med `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, tar ingen koderettinger, og OneUptime regner den ikke med for dem. Et repositorium på **Global Runner** sier da at ingen global Runner som er tilkoblet, tar AI-koderettinger, og siden **Globale Runnere** i Admin-dashbordet sier hvorfor under statusen til den Runneren.

En masteradministrator kan holde en global Runner helt unna koderettinger: bryteren **Kjører AI-koderettinger**, under **Flere felt** på siden **Globale Runnere** i administrasjonsdashbordet, er på som standard. Slått av gir OneUptime den Runneren ingen koderetting og ikke tokenet til noe repository, så den kjører bare JavaScript-trinn. På OneUptime Cloud jobber globale Runnere bare i GitHub- og GitLab-repositorier, med tokenet som lages for hver retting: et Forgejo-, Gitea- eller Git-repository nås med tilkoblingens eget token, så koderettingene kjører på en av dine egne Runnere, og det samme gjør et GitLab-repositorys når GitLab ikke lar OneUptime lage det tokenet. GitLab lager et bare for tokenet til noen med rollen Maintainer og omfanget `api`, på selvadministrert GitLab eller GitLab.com Premium eller Ultimate. En selvhostet installasjon som betjener flere leietakere hvis kode må holdes atskilt, kan slå på den samme regelen med `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY=true`; en installasjon med én leietaker er uendret.

Velg en av dine egne Runnere for et trinn som må nå nettverket ditt, eller for å holde trinnet på verter du kontrollerer. For å holde hvert trinn på dine egne Runnere slår du av **Bruk globale Runnere** nederst på **Runbooks → Runbook-agenter**. Et JavaScript-trinn som ikke velger noen Runner, kjører da på prosjektets standard-Runner eller feiler, hvis det ikke er angitt en, og sier fra, til det velger en av dine; et trinn som velger en av dine Runnere, beholder den uansett. Et koderepositorium som ikke velger noen Runner i innstillingene sine i Kode, jobber også på prosjektets standard-Runner eller, hvis det ikke er angitt en, på en global Runner, og trenger en av dine mens bryteren er av; se [Kode](/docs/ai/ai-agent#velg-repositoriets-runner).

### Hvor globale Runnere kommer fra

I OneUptime Cloud kjører OneUptime dem. En selvhostet installasjon kjører sin egen som standard, slik den kjører sine egne globale sonder: tjenesten `global-runner` i Docker Compose og deploymentet `globalRunner` i Helm-chartet. Den har sin egen nøkkel, `GLOBAL_RUNNER_KEY`, og ingenting annet fra serveren.

En masteradministrator kan legge til flere for å kjøre trinn og koderettinger fra andre verter: Åpne **Innstillinger** og deretter **Globale Runnere** i Admin-dashbordet, opprett en, og kjør kommandoen som **Vis ID og nøkkel** gir, på en vert som når internett. Behold standardinnstillingene for den containeren: en container som startes med `no-new-privileges`, eller uten kapabilitetene `SETUID` og `SETGID`, kan ikke kjøre hvert trinn som en egen bruker, så trinnene kjører som Runnerens egen bruker, fortsatt hvert i sin egen prosess, og loggen sier fra om det.

For å slå av den medfølgende setter du `GLOBAL_RUNNER_REPLICAS=0` i Docker Compose sin `config.env`, eller `globalRunner.enabled` til `false` i Helm-chartet. Helt uten global Runner viser **Runbooks → Runbook-agenter** bare dine egne Runnere, og hvert JavaScript-trinn og hvert koderepositorium velger en av dem.

### Når en global Runner slutter å sende heartbeats

En global Runner har ingen eiere å varsle, så OneUptime varsler hovedadministratorene når en slutter å sende heartbeats:

- **OneUptime-tilstand** i Admin Dashboard nevner hver global Runner som ikke har sendt heartbeat på 5 minutter, og siden når. Så lenge ingen annen global Runner sender heartbeats, er det noe som må rettes, siden runbook-trinn som bruker globale Runnere, venter og deretter feiler. Det forsvinner så snart Runneren sender heartbeat igjen.
- **Varslinger om brudd** sier fra når en global Runner går offline, og én gang til når ingen er det lenger, slik de gjør når e-post eller de globale sondene stopper. Se [Få beskjed når e-post eller sondene stopper](/docs/emails/email-providers#få-beskjed-når-e-post-eller-sondene-stopper).
- Sjekklisten på `/admin/setup` sier om en global Runner sender heartbeats, så lenge det finnes en.

En global Runner som aldri har sendt heartbeat, sies ikke å være offline, siden ingen har startet den ennå, og minuttene OneUptime selv var nede, telles ikke. Så lenge både Runbooks og Code er slått av på serveren, sies det ingenting om globale Runnere.

For å få en tilbake starter du containeren dens igjen på verten, og leser loggen for årsaken. For installasjonens egen sjekker du tjenesten `global-runner` i Docker Compose, eller deploymenten `globalRunner` i Helm-chartet. Slett en global Runner du har lagt til og som er borte for godt, på siden **Globale Runnere**.

Siden **Globale Runnere** sier også hver enkelts utgivelse under statusen, og når den er eldre enn serverens: Hent imaget på nytt, og start den på nytt.

## Før du begynner

- **En vert med Docker** i infrastrukturen din som kan nå OneUptime-URL-en din over HTTPS og systemene trinnene dine virker på.
- **En rolle som oppretter Runnere.** Prosjekteier, Prosjektadministrator, Prosjektmedlem og Runbook-administrator kan opprette en. Bare en Prosjekteier, Prosjektadministrator eller Runbook-administrator kan se nøkkelen til en Runner, som oppsettskommandoen inneholder. Bare de kan også velge nøkkelen til en Runner: en Runner som andre oppretter, får en nøkkel som OneUptime genererer, og opprettelsen viser dem ikke nøkkelen.

## Installer en Runner

### 1. Opprett agentposten

Gå til **Runbooks → Runbook-agenter**, og opprett en ny agent. Klikk **Opprett Runner**, og fyll ut feltene, alle på én side:

| Felt | Hvor | Merknader |
| --- | --- | --- |
| **Navn** | På siden | Et lesbart navn, typisk hvor den kjører og hva den kan nå, for eksempel `prod-eu-west-1`. Det er dette du velger når du skriver et trinn. |
| **Beskrivelse** | På siden | Valgfritt. En setning om hva denne verten kan nå. |
| **Kjører runbooks** | Under **Flere felt** | Slått på som standard. Lar denne Runneren ta runbook-trinn. |
| **Etiketter** | Under **Flere felt** | Valgfritt. |

En Runner henter en endring i funksjonene sine ved neste heartbeat; den trenger ikke å startes på nytt. AI er ikke en funksjon. Et koderepositorium velger i innstillingene sine i Kode Runneren AI jobber i det på, og siden til Runneren viser repositoriene som velger den. En AI-regel velger Runneren OneUptime AI kjører kommandoene sine på: Det er valget av en Runner der som lar kommandoene til OneUptime AI kjøre på den. Siden til Runneren viser også AI-reglene som velger den.

### 2. Kopier installasjonskommandoen

Klikk **Vis oppsettsinstruksjoner** i raden til Runneren. Dialogen **Oppsett av runbook-agent** viser en `docker run`-kommando som allerede inneholder ID-en og nøkkelen til denne Runneren. Den samme kommandoen står på Runnerens egen side under **Oppsettsinstruksjoner**.

Bare en Prosjekteier, Prosjektadministrator eller Runbook-administrator kan lese nøkkelen. Alle andre ser "Du har ikke tillatelse til å se nøkkelen til denne runbook-agenten" i stedet for kommandoen.

### 3. Kjør den på en vert i infrastrukturen din

Kjør kommandoen på en vert i miljøet ditt som kan:

- nå OneUptime-instansen din over HTTPS, og
- gjøre det trinnene dine trenger, for eksempel nå andre verter via SSH, kalle API-serveren til en klynge eller snakke med en database.

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

Hver OneUptime leverer installasjonsskriptet fra sin egen utgivelse: Kommandoen nedenfor laster det ned fra `https://oneuptime.com`, så på en selvdriftet OneUptime erstatter du den adressen med URL-en din. Installasjonsskriptet lagres først som `install.sh`, slik at du kan lese det før du kjører det.

```bash
curl -fsSL https://oneuptime.com/install/runner -o install.sh
ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  ONEUPTIME_RUNNER_ID=<runner-id> \
  ONEUPTIME_RUNNER_KEY=<runner-key> \
  bash install.sh
```

### 4. Kontroller at agenten er tilkoblet

Gå tilbake til **Runbooks → Runbook-agenter**. Innen et minutt etter at containeren har startet, skal Runnerens **Status** vise **Tilkoblet** med en fersk **Sist sett**. På Runnerens egen side viser kortet **Status for runbook-agent** dens **Versjon av runbook-agent** og **Vert**. Hvis den fortsetter å vise **Aldri tilkoblet** eller **Frakoblet**, se [Feilsøking](#feilsøking).

### 5. Hold agenten oppdatert

Når en agent kjører en eldre versjon enn OneUptime-en din, vises et varseltegn ved siden av **Versjon av runbook-agent** på siden dens. Velg det for å se hvordan du oppgraderer: hent det nye imaget, fjern containeren, og kjør deretter installasjonskommandoen fra trinn 2 på nytt. En agent som chartet til Kubernetes-agenten installerte, oppgraderes i stedet med chartet.

```bash
docker pull oneuptime/runner:{{RUNNER_IMAGE_TAG}}
docker rm -f oneuptime-runner
```

## Pek et trinn mot en Runner

:::steps
### Legg til et trinn som kjører på en Runner

Legg til et JavaScript-, Bash-, SSH- eller kubectl-trinn i runbookets **Trinn**.

### Velg Runneren

Åpne trinnets **Flere felt**: Nedtrekkslisten **Runner** viser alle Runnere i prosjektet og om de er tilkoblet, og den sammenslåtte linjen nevner Runneren trinnet kjører på. Hvis prosjektet ikke har noen ennå, sier trinnet det og viser deg til **Runbooks › Runners**. Det første valget er det et trinn som ikke velger noen Runner, kjører på: [prosjektets standard-Runner](#prosjektets-standard-runner), merket med **Prosjektstandard**, eller ellers, for et JavaScript-trinn, **Global Runner**.

### Lagre trinnene

Klikk **Lagre trinn**. Når en kjøring når trinnet, setter Workeren en jobb i kø til ID-en til den Runneren, og bare den Runneren kan ta den. Et trinn på **Global Runner** venter på den globale Runneren som er ledig.
:::

Bash kjøres med `bash -c`. JavaScript kjører i Runnerens egen JavaScript-sandkasse uten tilgang til filsystemet eller prosesser; det kan kalle offentlige HTTP-API-er med `axios`, men ikke adresser på et privat nettverk. Et SSH- eller kubectl-trinn logger på med en hemmelig [runbook-variabel](/docs/runbooks/variables), som må vise trinnets Runner under **Runnerne dine som kan bruke den**.

Trenger du mer enn én Runner? Opprett dem, og pek hvert trinn mot den riktige. For redundans kjører du en ekstra Runner og fordeler trinnene mellom dem, eller du har et reserve-runbook der trinnene peker mot den andre Runneren.

## Prosjektets standard-Runner

Et prosjekt kan gjøre en av sine egne Runnere til standarden sin, slik det gjør en Twilio-konfigurasjon til standarden sin. Hvert runbook-trinn som ikke velger noen Runner, kjører da på den: Bash-, SSH- og kubectl-trinn, og JavaScript-trinn, som ellers ville kjørt på en global Runner. Det samme gjør AI i hvert koderepositorium som ikke velger noen Runner i innstillingene sine i Kode.

For å gjøre en Runner til standard går du til **Runbooks → Runbook-agenter**, åpner menyen **⋯** på raden til Runneren, klikker **Angi som prosjektstandard** og bekrefter med **Gjør til prosjektstandard**. Eller åpne Runneren, og slå på **Bruk som prosjektstandard** på kortet **Prosjektstandard**. Listen merker standarden med **Prosjektstandard**, ved siden av navnet, og det samme gjør nedtrekkslisten **Runner** i et trinn, på det første valget. Et prosjekt har én standard-Runner: Å gjøre en annen Runner til standard erstatter den. **Slutt å bruke som prosjektstandard**, i samme meny, eller bryteren på siden til Runneren, slutter å bruke den.

Hvor et trinn som ikke velger noen Runner, kjører:

| Prosjektet | Et JavaScript-trinn | Et Bash-, SSH- eller kubectl-trinn |
| --- | --- | --- |
| Har en standard-Runner | Standard-Runneren | Standard-Runneren |
| Har ingen og bruker globale Runnere | En global Runner | Ingen steder: Trinnet feiler og sier at det ikke har noen Runner |
| Har ingen og bruker ikke globale Runnere | Ingen steder: Trinnet feiler og sier fra | Ingen steder: Trinnet feiler og sier at det ikke har noen Runner |

Et trinn som har valgt en Runner, beholder den, uansett hva standarden er, og et JavaScript-trinn kan fortsatt velge **Global Runner** selv. Å angi en standard endrer ikke noe lagret trinn.

Standarden er en av prosjektets egne Runnere som kjører runbook-trinn: ikke en global Runner, ikke Runneren i klyngen som Kubernetes-agenten installerte, og ikke en med **Kjører runbooks** slått av. Så lenge en Runner er standarden, forblir **Kjører runbooks** slått på. Når standarden ikke er tilkoblet, sier nedtrekkslisten i et trinn det, og et trinn på den venter på den, som på enhver Runner, til claim timeout er gått.

Runbook-trinn og koderepositorier som ikke velger noen Runner, bruker standarden og flytter med når en annen Runner blir standard. En AI-regel velger sin egen Runner, og en ny regel starter på standarden.

## Driftsmerknader

### Tidsavbrudd

To tidsavbrudd gjelder for hvert trinn som kjører på en Runner:

| Tidsavbrudd | Standard | Hva det styrer |
| --- | --- | --- |
| **Tidsavbrudd for overtakelse** | 2 minutter | Hvor lenge Workeren venter på at den valgte Runneren tar jobben. Hvis Runneren ikke tar den i tide, feiler trinnet på grunn av tidsavbrudd, og runbooket fortsetter (eller stopper, avhengig av **Fortsett ved feil**). |
| **Tidsavbrudd for kjøring** | 30 sekunder | Hvor lenge Runneren lar trinnet kjøre før den stopper det. Bash får `SIGKILL`; sandkassen til JavaScript rives ned. |

Begge kan settes per trinn. Åpne **Runbooks › runbooket ditt › Trinn**, fold ut trinnet, og angi **Tidsavbrudd for kjøring** og **Tidsavbrudd for overtakelse** (i sekunder) under **Flere felt**. La et felt stå tomt for å bruke standarden. Hver godtar 1 sekund til 1 time; verdier utenfor det intervallet begrenses når trinnet kjører.

Workerens samlede ventevindu er `claim timeout + execution timeout + a few seconds`. Velg verdier som passer trinnet.

To ting å huske når du senker claim timeout:

- Runneren ber om arbeid i en polling-syklus (`ONEUPTIME_RUNNER_POLL_INTERVAL_MS`, 5 sekunder som standard). En claim timeout kortere enn én syklus kan utløpe før en helt frisk Runner i det hele tatt har sett jobben, og trinnet feiler da med samme melding som en offline Runner gir.
- En Runner kjører én jobb om gangen som standard (`ONEUPTIME_RUNNER_CONCURRENCY`). Mens et langt trinn opptar den, venter andre trinn som peker mot samme Runner, ut sine egne claim timeouts. Hvis du øker en execution timeout til minutter, øker du claim timeout tilsvarende på trinnene som deler den Runneren, eller gir dem en annen Runner.

### Lease og heartbeat

```mermaid title="En jobb mellom OneUptime og Runneren sin"
sequenceDiagram
    participant O as OneUptime
    participant R as Runner
    O->>O: Sett en jobb i kø til denne Runneren
    R->>O: Ta neste jobb
    O-->>R: Jobben med en lease på 30 sekunder
    loop Hvert 10. sekund mens den kjører
        R->>O: Forny leasen
    end
    R->>O: Send resultatet
    O->>O: Registrer outputen, og fortsett kjøringen
```

Når en Runner tar en jobb, får den en kort lease (30 sekunder som standard). Mens trinnet kjører, fornyer Runneren leasen hvert 10. sekund. Hvis Runneren dør eller mister nettverket midt i et skript, utløper leasen, og Workeren markerer jobben som `TimedOut` i stedet for å vente for alltid.

Bash-underprosesser avbrytes **ikke** automatisk når leasen utløper (en JavaScript-sandkasse får også lov til å bli ferdig hvis den noen gang blir det), men Workeren slutter å vente på dem, og Runneren kan ikke sende inn et resultat etter at en annen har tatt over jobben. Utform skript slik at de trygt kan kjøres på nytt hvis det er viktig for deg at de kjører nøyaktig én gang.

### Hvis OneUptime Worker starter på nytt midt i et trinn

En runbook-kjøring kjører på én Worker fra start til slutt, så en utrulling eller et krasj kan avbryte den mens et trinn pågår. Hva som skjer deretter, avhenger av om kjøringen blir tatt opp igjen:

- **Den gjenopptas.** Workeren som tar den opp, finner jobben trinnet ditt allerede har opprettet, og **kobler seg på den igjen**. Den venter på den jobben i stedet for å sende Runneren din en ekstra kopi av skriptet. Hvis Runneren allerede var ferdig, brukes det registrerte resultatet uendret. Et trinn sendes høyst én gang per kjøring til en Runner.
- **Den gjenopptas ikke.** Hvis kjøringen aldri blir tatt opp igjen, markerer en opprydding den som `Failed` når den har passert claim- og kjøringsvinduet for det nåværende trinnet, med en melding som nevner trinnet. En kjøring blir aldri hengende i `Running`.

Det eneste dette ikke kan fortelle deg, er hvor langt et skript kom før Workeren forsvant. Et trinn som var midt i kjøringen, rapporteres som mislykket med en merknad om at det kanskje har kjørt delvis: kontroller målsystemet før du kjører runbooket på nytt.

### Ingen agent tilkoblet

Hvis den valgte Runneren er offline når trinnet kjører, venter jobben som `Pending` til claim timeout er gått, og så feiler trinnet med "No runbook agent picked up this step before the wait window expired." Siden **Runbook-agenter** er stedet der du kontrollerer dekningen før du kjører et runbook på ordentlig. Et trinn på en global Runner feiler i stedet med "No global Runner picked up this step before the wait window expired."

For at du skal høre om det før en runbook gjør det, får eierne av en Runner, på siden dens, beskjed én gang når den går offline, etter 5 minutter uten heartbeat, og én gang når den er tilbake. En Runner uten eiere varsler Prosjekteierne. Hver person velger hvordan de får høre om det med **Runner-status endret**, under **Brukerinnstillinger → Varslingsinnstillinger**: Den er på via e-post fra start.

### Grense for output

stdout og stderr til sammen er begrenset til **50 KB** per trinn. Lengre output kuttes med en markør. Trenger du en fullstendig logg, skriver du den fra skriptet til logglageret eller objektlageret ditt og viser URL-en med `echo`.

### Avbrytelse

Å avbryte en runbook-kjøring, fra kjøringssiden eller API-et, markerer straks alle jobbene dens i `Pending`, `Claimed` og `Running` som `Cancelled`. En Runner som allerede er midt i et skript, gjør arbeidet ferdig, men serveren godtar ikke resultatet, og ingen senere trinn i runbooket sendes ut.

### Samtidighet

Hver Runner kjører én jobb om gangen som standard. Vil du tillate flere, setter du `ONEUPTIME_RUNNER_CONCURRENCY` på containeren, men husk at Runneren deler verten med alt annet som kjører der.

## Miljøvariabler

Runneren leser disse ved oppstart:

| Variabel | Påkrevd | Standard | Merknader |
| --- | --- | --- | --- |
| `ONEUPTIME_URL` | ja | — | Basis-URL-en til OneUptime-instansen din, for eksempel `https://oneuptime.yourdomain.com`. |
| `ONEUPTIME_RUNNER_ID` | ja | — | Runnerens ID fra oppsettskommandoen. |
| `ONEUPTIME_RUNNER_KEY` | ja | — | Runnerens hemmelige nøkkel fra oppsettskommandoen. |
| `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` | nei | `5000` | Hvor ofte Runneren ber om nye jobber. En verdi under `1000` faller tilbake til standarden. |
| `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` | nei | `60000` | Hvor ofte Runneren melder at den er i live. En verdi under `5000` faller tilbake til standarden. |
| `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` | nei | `10000` | Hvor ofte Runneren fornyer leasen på en jobb som kjører. En verdi under `1000` faller tilbake til standarden. |
| `ONEUPTIME_RUNNER_CONCURRENCY` | nei | `1` | Maksimalt antall samtidige jobber på denne Runneren. |
| `ONEUPTIME_RUNNER_ENABLE_RUNBOOKS` | nei | — | Sett til `false` for å få denne Runneren til å slutte å ta runbook-trinn, uansett hva dashbordet sier. Den kan bare slå funksjonen av. |
| `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES` | nei | — | Sett til `false` for å få denne Runneren til å slutte å ta AI-koderettelser, også for et koderepositorium som velger den. Repositoriet sier da at denne Runneren ikke tar noen. |
| `ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS` | nei | — | Sett til `false` for å få denne Runneren til å slutte å kjøre AI-utbedringskommandoer, uansett hva dashbordet sier. |

## Bytt en agentnøkkel

Hvis en nøkkel lekker, tilbakestiller du den. Den gamle nøkkelen slutter å virke med en gang.

:::steps
### Tilbakestill nøkkelen

Åpne Runneren fra **Runbooks → Runbook-agenter**, klikk **Tilbakestill runbook-agentnøkkel**, og bekreft. Runneren slutter å koble til til den har den nye nøkkelen.

### Kjør containeren med den nye nøkkelen

Kopier den nye kommandoen fra Runnerens **Oppsettsinstruksjoner**, fjern den gamle containeren, og kjør den nye kommandoen på samme vert:

```bash
docker rm -f oneuptime-runner
```

### Kontroller at den kobler til igjen

Under **Runbooks → Runbook-agenter** går Runnerens **Status** tilbake til **Tilkoblet** innen et minutt.
:::

## Tillatelser

Administrasjon av agenter ligger i den eksisterende tillatelsesgruppen Runbooks:

- `CreateRunner`, `EditRunner`, `DeleteRunner`, `ReadRunner` — administrer agentposter.
- `RunbookAdmin`, `RunbookMember`, `RunbookViewer` (roller) — `RunbookAdmin` bygger runbooks, reglene deres og Runnerne de kjører på, og kjører dem. `RunbookMember` åpner runbooks og kjøringene deres og kjører dem — starter en kjøring, fullfører eller hopper over trinnene og avbryter den — men oppretter, endrer og sletter ingen runbooks eller Runnere. `RunbookViewer` leser runbooks og kjøringene deres og kjører ingenting. `RunbookAdmin` samler alle de detaljerte tillatelsene ovenfor.
- Globale Runnere hører ikke til noe prosjekt: Bare en masteradministrator legger til, endrer eller fjerner en, i Admin-dashbordet. Alle som kan lese et prosjekts Runnere, ser dem, og å slå av **Bruk globale Runnere** krever tillatelse til å redigere prosjektet.

Å utløse et runbook (og dermed sende trinnene til Runnere) krever en rolle som kjører runbooks — `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `RunbookAdmin` eller `RunbookMember` — eller `CreateRunbookExecution`; å fullføre, hoppe over eller avbryte en kjøring godtar også `EditRunbookExecution`. En rolle kjører bare runbookene omfanget dens når.

Nøkkelen til en Runner kan bare leses av Prosjekteiere, Prosjektadministratorer og Runbook-administratorer.

## API for agenter

For de nysgjerrige: Runneren bruker disse endepunktene, montert under `/runner-ingest`. Stien fra før sammenslåingen, `/runbook-agent-ingest`, betjenes fortsatt for agenter som ennå ikke er rullet ut på nytt, slik at en serveroppgradering ikke ødelegger dem. De autentiseres med Runnerens ID og nøkkel i JSON-body-en (`agentId` og `agentKey`) eller i headerne `x-agent-id` og `x-agent-key`.

| Endepunkt | Formål |
| --- | --- |
| `POST /heartbeat` | Livstegn. Oppdaterer Runnerens sist sett-tid, versjon og vertsinformasjon og returnerer funksjonene prosjektet har gitt den. |
| `POST /claim-next-job` | Ta atomisk den eldste jobben i `Pending` som er rettet mot ID-en til denne Runneren. Returnerer `{ job: null }` når det ikke er noe å gjøre. En global Runner tar i stedet det eldste trinnet som venter på en hvilken som helst global Runner. |
| `POST /job/:jobId/heartbeat` | Forny leasen til jobben. Returnerer 404 når leasen har utløpt eller jobben er avsluttet. |
| `POST /job/:jobId/result` | Send inn det endelige resultatet. Ignoreres hvis leasen allerede har gått videre. |
| `POST /disconnect` | Logg av ved en ryddig avslutning. |

Du skal ikke trenge å kalle dem manuelt: Runner-containeren gjør det. De er dokumentert her slik at du kan bygge din egen agent hvis du har en begrensning som vår ikke passer til.

## Feilsøking

:::details Runneren fortsetter å vise Aldri tilkoblet eller Frakoblet
- Sjekk containerens logger med `docker logs oneuptime-runner` for autentiserings- eller nettverksfeil.
- Kontroller at verten kan nå OneUptime-URL-en din, for eksempel med `curl`.
- Kontroller at ID og nøkkel er kopiert uten mellomrom, og at `ONEUPTIME_URL` er adressen du åpner OneUptime på.

**Aldri tilkoblet** betyr at Runneren aldri har meldt seg. **Frakoblet** betyr at den har det, men ikke i løpet av de siste 5 minuttene.
:::

:::details Trinn feiler med "No runbook agent picked up this step before the wait window expired."
Trinnets Runner tok ikke jobben innenfor sin claim timeout. Kontroller at Runneren er **Tilkoblet**, at **Kjører runbooks** er slått på for den, og at den ikke er opptatt med et langt trinn: den kjører én jobb om gangen med mindre du øker `ONEUPTIME_RUNNER_CONCURRENCY`. En claim timeout kortere enn polling-intervallet feiler på samme måte.
:::

:::details Trinn feiler med "The runbook agent stopped responding while this step was running."
Runneren tok jobben og sluttet så å fornye leasen: den krasjet, startet på nytt eller mistet nettverket. Kontroller at den er tilkoblet, og kontroller deretter målsystemet før du kjører runbooket på nytt.
:::

:::details Runneren logger "No capability is enabled"
Alle funksjoner er slått av for denne Runneren. Slå på **Kjører runbooks** på Runnerens side i OneUptime. Den henter endringen ved neste heartbeat.
:::

:::details Et trinn feiler fordi Runneren ikke får bruke en hemmelig variabel
Trinnet nevner en hemmelig variabel som ikke lar Runneren bruke den, så Runneren fikk den ikke, og trinnet ble ikke kjørt. Feilen nevner hemmeligheten og hva som må endres. Under **Runbooks → Innstillinger → Globale variabler**, eller runbookens **Innstillinger → Variabler**, legger du til Runneren under **Runnerne dine som kan bruke den**, eller slår på **Globale Runnere kan bruke den** for et trinn på en global Runner. Eller velg en Runner som hemmeligheten tillater.
:::

:::details Et kubectl-trinn feiler fordi Runneren er for gammel
Trinnet feilet med "This kubectl step runs a script, and this Runner is too old to run one, so it was not run." En Runner som er eldre enn kubectl-skript, kan ikke kjøre et. Et Kubernetes-trinn som ble flyttet til et kubectl-skript ved oppgraderingen, kjører fortsatt på den som handlingen det ble skrevet som, til skriptet eller kubeconfig-en endres. Oppdater Runneren, slik [Hold agenten oppdatert](#5-hold-agenten-oppdatert) viser, og kjør deretter runbooken på nytt.
:::

## Neste steg

:::cards
- [Skrive et runbook](/docs/runbooks/authoring): Skriv trinnene som kjører på Runneren din.
- [Runbook-variabler](/docs/runbooks/variables): Verdiene og hemmelighetene trinnene dine bruker, og Runnerne som får dem.
- [Runbook-konfigurasjon & sikkerhet](/docs/runbooks/configuration): Grenser, tillatelser og herding.
:::
