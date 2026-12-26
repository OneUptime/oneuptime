# Når OneUptime ikke mottar data

Mens OneUptime starter på nytt, blir oppgradert eller arbeider seg gjennom en kø, kan ingenting av det agentene, collectorene, sondene og heartbeat-avsenderne dine sender, nå monitorene dine. OneUptime registrerer når det skjer, og holder aldri den tiden mot en server, en vert eller noen annen ressurs: tiden ble ikke overvåket, så den er ikke nedetid.

## Slik fungerer det

Hver OneUptime-prosess som tar imot data, registrerer hvert 30. sekund at den mottar, så lenge den når databasene den lagrer data i. OneUptime utelater tre slags tid:

- Ingen mottak: ingen prosess har registrert noe på mer enn 90 sekunder. OneUptime var stoppet, startet på nytt, ble oppgradert eller nådde ikke en av databasene sine.
- Gjenoppkobling: de første 2 minuttene etter at OneUptime mottar igjen, mens agenter kobler til på nytt og sender det de har holdt tilbake.
- Innhenting: så lenge køen med data som venter på behandling er mer enn ett minutt bak, tiden siden de eldste dataene som fortsatt venter i den. For monitorer som leser telemetri, teller data som venter på å bli lagret, på samme måte, uansett hvilken server de venter på.

```mermaid title="Tid som OneUptime utelater"
flowchart TB
    receiving["Mottar"] -->|"ingen registrering på 90 sekunder"| down["Ingen mottak"]
    down -->|"en prosess registrerer igjen"| grace["Gjenoppkobling i 2 minutter"]
    grace --> again["Mottar"]
```

Noen bruker lengre tid enn disse 2 minuttene på å rapportere igjen, så OneUptime venter på dem før de regnes som tause:

- En infrastrukturagent fra en versjon før 18.8.0 kan ta en pause på 5 minutter før den prøver igjen. Serveren dens regnes som offline tidligst 6 minutter etter at OneUptime mottar igjen. Det samme gjelder en sonde fra en slik versjon som ble startet under hullet.
- En cron-jobb, eller noe annet som sender etter en tidsplan, sender ingenting to ganger. Det som ble sendt under hullet, er tapt, og det neste kommer når det er tid for det. Monitorer for innkommende forespørsler og innkommende e-post venter på det like lenge til som det ikke hadde kommet noe da OneUptime var tilbake, men ikke lenger enn minuttene i kriteriene sine, og høyst en time.

Det som allerede hadde vært taust for lenge før hullet, ventes det ikke på.

En omstart som tar under 90 sekunder, er ikke et hull: collectorer sender på nytt det de ikke fikk levert.

## Hva som endres i den tiden

| Hvor | Hva OneUptime gjør |
| --- | --- |
| Server- / VM-monitorer | Filteret **Er tilkoblet** teller bare minuttene OneUptime mottok: som standard er en server offline etter 3 minutter med stillhet som OneUptime kunne ha hørt. |
| Monitorer for innkommende forespørsler og innkommende e-post | **Mottatt innen (minutter)** og **Ikke mottatt innen (minutter)** teller bare minuttene OneUptime mottok. Når et slikt kriterium er oppfylt, sier årsaken hvor mange av minuttene som ble utelatt. |
| Verts-, Kubernetes-, Docker-, målings-, logg- og trace-monitorer og de andre monitorene som leser telemetri | En sjekk der vinduet inneholder tid uten mottak, venter til den tiden har forlatt vinduet, og aldri lenger enn 15 minutter etter at den sluttet. Inntil da endres ingenting: ingen statusendring, og ingen hendelse eller varsel åpnes eller løses. Så lenge OneUptime ligger bak, leser en sjekk fram til de eldste dataene som fortsatt venter, i stedet for fram til nå. |
| Filtre med **Evaluer disse kriteriene over en tidsperiode** | Når resultatene av tidligere sjekker har ventet i mer enn ett minutt på å bli lagret, vurderes ikke et slikt filter: det åpner og løser ingenting. Filtre på den siste sjekken vurderes som alltid. |
| Verter, klynger og resten av inventaret | En ressurs blir først **Frakoblet** når stillhetsterskelen, 15 minutter for de fleste, har gått mens OneUptime mottok. |
| Sonder og AI-agenter | Blir **Frakoblet** etter 3 minutter med stillhet mens OneUptime mottok. |
| **Tilgjengelighet**-diagrammer for verter, Docker- og Podman-verter og Kubernetes-klynger | Tiden skraveres som **Ikke overvåket**, og linjen brytes der i stedet for å falle til nede. Uptime-merket utelater den tiden; et intervall med data teller fortsatt som oppe. |
| Uptime på statussider og SLO-er | Begge beregnes fra monitorstatuser: uten falsk statusendring ingen falsk nedetid. |

> [!NOTE]
> Å utelate tid er ikke å fylle den inn. En ressurs vises aldri som oppe for tid da OneUptime ikke kunne høre den: den tiden blir rett og slett ikke vurdert. Så snart OneUptime mottar igjen, vurderes en ressurs som virkelig er nede, fra da av ut fra det den sender eller ikke sender.

## Selvhostede installasjoner

### Ved oppstart

Mens en OneUptime-prosess starter, svarer den på alle forespørsler unntatt statussjekkene sine med `503 Service Unavailable` og `Retry-After: 5`, og en nettleser får en side som laster seg selv inn på nytt. OpenTelemetry-collectorer og -SDK-er sender en slik forespørsel på nytt i stedet for å forkaste dataene. `/status/ready` feiler til prosessen er klar, så Kubernetes sender den ingen trafikk før det.

### Worker-replikaer

En prosess registrerer bare at OneUptime mottar når innkommende trafikk kan nå den. Hvis du kjører replikaer som bare behandler køer, uten ingress foran, setter du `RECEIVES_INGRESS_TRAFFIC` til `false` på dem. Ellers fortsetter de å registrere mens alle replikaer som tar imot trafikk er nede, og det bruddet teller igjen mot ressursene dine. Helm-chartet setter det allerede på worker-podene sine, og en enkelt OneUptime-container trenger ingenting.

```yaml title="Worker-container"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Hva som registreres

OneUptime begynner å føre denne registreringen når du oppgraderer til en versjon som har den; tid før det vurderes som alltid. Så lenge ingen prosess registrerer at den mottar, behandles tiden siden den siste registreringen som et hull i høyst én time; deretter teller stillhet igjen, slik at en registrering som ikke lenger skrives, ikke lenge kan skjule et brudd hos ressursene dine. Når OneUptime starter etter et lengre fravær, begynner timen med starten, slik at de første kontrollene ikke kaller noe offline på grunn av tiden den selv var borte. Registreringer lagres i 400 dager. Så lenge OneUptime ikke kan lese dem, kaller den ingenting stille eller offline, og serverens logg sier hvorfor.

Data som venter, har en lignende grense. Køen teller så lenge OneUptime arbeider med den. Telemetri som venter på å bli lagret, teller i én time, og i én time til når ClickHouse tar imot den igjen. Deretter vurderer monitorer uten det som fortsatt venter, slik at en kø eller database som står fast, ikke lenge kan gjøre dem tause, og serverens logg sier når de ikke lenger venter på telemetri.

OneUptime registrerer også telemetri den tok imot og deretter mistet, fordi ClickHouse avviste den til OneUptime ga opp. Den tiden utelates som resten. Versjoner før 18.8.0 holdt mottatt telemetri og jobber i kø i Valkey, så registreringene deres kan også si at telemetri ventet der for lenge, at Valkey mistet det den holdt, med køene som hadde jobber da, eller at scrub-reglene til et prosjekt ikke kunne leses. OneUptime-tilstand i Admin Dashboard viser begge registreringene for den siste uken, hver gang med når den startet og sluttet, hvor lenge den varte og hvorfor. Listen over det som trenger oppmerksomhet, `npm run doctor` og `diagnose.sh` nevner hver av dem i et døgn etterpå, og støttepakken inneholder den siste måneden av begge.

## Neste trinn

:::cards
- [Verts-monitor](/docs/monitor/host-monitor): Varsle på en verts målinger.
- [Server- / VM-monitor](/docs/monitor/server-monitor): Få vite når en servers agent slutter å rapportere.
- [Innkommende forespørsel-monitor](/docs/monitor/incoming-request-monitor): Gjør et heartbeat om til en dødmannsknapp.
- [Oppgradering](/docs/installation/upgrading): Oppgrader en selvhostet installasjon.
:::
