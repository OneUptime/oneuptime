# Grunnbegreper

OneUptime har mange produkter, men de hviler på en håndfull ideer: prosjekter, monitorer, hendelser og varsler, vakt, statussider og telemetri. Rundt dem finnes det du overvåker, det du installerer, og reglene som handler for deg. Denne siden forklarer hver idé med noen få setninger, viser hvordan de henger sammen, og lenker til sidene som dekker dem i detalj. Les den én gang, så blir alle de andre sidene i dokumentasjonen lettere å lese. Se [Ordliste](/docs/introduction/glossary) for ett ord om gangen, og [Hvilken skal jeg bruke?](/docs/introduction/which-one) for å velge mellom to ting som ligner på hverandre.

:::cards
- [Prosjekter og personer](#prosjekter-og-personer): Hvor alt ligger, og hvem som kan gjøre hva.
- [Monitorer og sonder](#monitorer-og-sonder): Hvordan OneUptime merker at noe er galt.
- [Hendelser og varsler](#hendelser-og-varsler): Oppføringen teamet ditt jobber ut fra.
- [Vakt](#vakt): Hvem som varsles, hvordan, og hvem som er neste.
:::

## Slik henger delene sammen

Et problem beveger seg i én retning gjennom OneUptime. Sonder og din egen telemetri mater monitorene. En monitors kriterier avgjør når noe er galt, og hva som åpnes: en hendelse, et varsel eller begge. Vaktpolicyer varsler folk om dem, og statussider forteller kundene dine om hendelser.

```mermaid title="Slik beveger et problem seg gjennom OneUptime"
flowchart TB
    probes["Sonder sjekker"] --> monitors["Monitorer"]
    telemetry["Apper og agenter<br/>sender telemetri"] --> monitors
    monitors -->|"erklærer"| incident["Hendelse"]
    monitors -->|"oppretter"| alert["Varsel"]
    incident --> policy["Vaktpolicy"]
    alert --> policy
    incident --> statuspage["Statusside"]
    policy --> person["Den som har vakt"]
    statuspage --> subscribers["Abonnenter"]
```

Siden til hver post sier også hva som bruker den. Kortet **Brukes av** for en monitor viser statussidene som viser den, monitorgruppene den er i, SLO-ene som måler den, kommende vedlikehold som nevner den, monitorene som er avhengige av den, reglene og malene som nevner den, og arbeidsflytene og dashbordene som bruker den. Det du ikke kan åpne, telles, men navngis ikke. Når du sletter eller arkiverer en post, sies det samme først, på dens egne sider og i listene.

## Prosjekter og personer

Et **prosjekt** inneholder alt: monitorer, hendelser, vaktpolicyer, statussider, telemetri og innstillinger. De fleste bedrifter trenger ett, og noen har ett per miljø eller forretningsområde. Ingenting du oppretter i ett prosjekt, er synlig i et annet.

**Kontoen** din er atskilt fra prosjektene dine. Én konto, med én e-post og ett passord, kan høre til så mange prosjekter du vil; bytt mellom dem med prosjektvelgeren øverst til venstre. Se [Kontoen din](/docs/introduction/your-account).

Folk er med i et prosjekt gjennom **team**, og et teams tillatelser avgjør hva medlemmene kan gjøre. Hvert nytt prosjekt starter med tre team: Owners, med deg i, Admin og Members. På OneUptime Cloud har hvert prosjekt sin egen plan.

:::cards
- [Brukere, team og tillatelser](/docs/permissions/index): Inviter folk, og bestem hva de kan gjøre.
:::

## Monitorer og sonder

En **monitor** sjekker én ting du kjører, og avgjør om den virker. De fleste monitorer sjekkes av **sonder**: maskiner som kjører sjekken etter en tidsplan, for eksempel ved å hente en side, kalle et API, pinge en vert eller spørre en database. OneUptime Cloud kjører sonder i flere regioner, en selvhostet installasjon kjører sine egne, og du kan legge til egendefinerte sonder i nettverket ditt. Andre monitorer leser i stedet det du sender: telemetrien fra appene dine, eller dataene en agent rapporterer fra serverne, Kubernetes-klyngene og resten av infrastrukturen din.

En monitors **kriterier** avgjør hva hvert resultat betyr. De sjekkes i rekkefølge, og det første som treffer, kan endre monitorens status, erklære en hendelse, opprette et varsel eller alle tre. Et som ikke endrer noen status, overlater statusen til det neste kriteriet som treffer og endrer den. Hvert nytt prosjekt har tre monitorstatuser: **I drift**, **Redusert** og **Offline**.

:::cards
- [Opprett en monitor](/docs/monitor/create-monitor): Velg en type, si hva som skal sjekkes, og hvor ofte.
- [Egendefinerte sonder](/docs/probe/custom-probe): Sjekk det bare ditt eget nettverk kan nå.
:::

## Det du overvåker

En monitor sjekker én ting. Rundt monitorene dine fører OneUptime en oversikt over det du kjører, og du møter disse postene i menyen:

- En **monitorgruppe** samler flere monitorer i én status, slik at en statusside kan vise noe som består av mange deler, for eksempel Checkout, som én rad.
- En **tjeneste** er en applikasjon eller mikrotjeneste du kjører. OneUptime legger den til første gang telemetrien dens kommer inn, og samler loggene, sporene, målingene, unntakene og hendelsene dens på én side.
- **Verter**, klynger i **Kubernetes** og resten av **Infrastruktur** er maskinene og plattformene du kjører, fylt ut av agentene du installerer.
- **Inventar** er én liste over alt sammen: tjenester, verter, klynger, enheter, skyressurser og de tingene som ikke sender telemetri i det hele tatt.

De møtes der et problem viser seg. Monitorene til en tjeneste kan samles i en monitorgruppe, et SLO måler dem, og når én av dem feiler, erklærer den en hendelse. Hendelsen oppgir tjenesten blant ressursene den påvirker, og statussiden viser gruppen og hendelsen.

```mermaid title="Én tjeneste, hva som overvåker den, og hvor den vises"
flowchart TB
    service["Tjeneste: Checkout"] -->|"overvåkes av"| monitors["Monitorene dens"]
    monitors --> group["Monitorgruppe"]
    monitors --> slo["SLO"]
    monitors -->|"erklærer"| incident["Hendelse"]
    group --> statuspage["Statusside"]
    incident --> statuspage
```

:::cards
- [Monitorgrupper](/docs/monitor/monitor-groups): Samle flere monitorer i én status.
- [Tjenester](/docs/telemetry/services): Hver applikasjon du kjører, med en egen side.
- [Inventar – Oversikt](/docs/inventory/overview): Alt OneUptime vet om miljøet ditt.
:::

## Pålitelighetsmål

Et **SLO** (service level objective) er et pålitelighetsmål for det du overvåker, for eksempel tilgjengelig 99,9 % av tiden over 30 dager. OneUptime måler det ut fra monitorene sine hvert 5. minutt. Nedetiden målet tillater, er feilbudsjettet: med mye igjen kan du ta sjanser, og med lite igjen senker du tempoet og investerer i stabilitet.

:::cards
- [SLO-er – Oversikt](/docs/slo/introduction): Sett et mål, og se hvor mye av budsjettet som er igjen.
:::

## Hendelser og varsler

Begge registrerer et problem, og begge kan varsle den som har vakt. Forskjellen er hvem problemet rammer.

| | Hendelse | Varsel |
| --- | --- | --- |
| **Hva det er** | Et problem som rammer brukerne dine, for eksempel et brudd eller en treghet | Et problem teamet ditt bør se på før brukerne blir rammet |
| **På statussider** | Kan vises, og gir abonnenter beskjed | Aldri |
| **Startstatuser** | **Identifisert**, **Bekreftet**, **Løst** | **Identifisert**, **Bekreftet**, **Løst** |
| **Startalvorlighetsgrader** | Critical Incident, Major Incident, Minor Incident | **Høy**, **Lav** |

Å bekrefte sier at noen tar seg av det, og hindrer vaktpolicyene i å varsle neste nivå. Å løse avslutter det. Du kan legge til egne statuser og alvorlighetsgrader, og koble varsler til hendelsen de viste seg å høre til.

En **episode** samler relaterte hendelser, eller relaterte varsler, slik at teamet ditt jobber med dem som én. Grupperingsregler avgjør hva som hører sammen.

:::cards
- [Hendelser – Oversikt](/docs/incidents/index): Hvordan hendelser erklæres, håndteres og løses.
- [Varsler – Oversikt](/docs/alerts/index): Hvor varsler kommer fra, og hvordan episoder grupperer dem.
- [Koblede varsler](/docs/incidents/linked-alerts): Koble varslene et brudd utløste, til hendelsen.
:::

## Vakt

En **vaktpolicy** avgjør hvem som varsles om en hendelse eller et varsel, og hvem som er neste hvis ingen svarer. **Eskaleringsreglene** er nivåene: hvert nivå varsler sine personer og venter så på at noen bekrefter før neste nivå varsles. Et nivå kan varsle personer, team eller en **vaktplan**, en rotasjon som til enhver tid vet hvem som har vakt.

Hvordan hver person nås, bestemmer de selv. I **Brukerinnstillinger** lagrer hver person måtene OneUptime kan nå dem på, som e-post, SMS, anrop, push-varslinger, Slack eller Microsoft Teams, og hvilke som brukes når de varsles.

:::cards
- [Vakt – Oversikt](/docs/on-call/index): Hvordan et varsel når frem, og hvor hver del finnes.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Varsle folk nivå for nivå til noen svarer.
- [Vaktplaner](/docs/on-call/schedules): Rotasjoner, lag og vaktbytter.
- [Slik når OneUptime deg](/docs/notifications/index): Metodene, reglene og innstillingene som avgjør hvordan hver person nås.
:::

## Statussider og vedlikehold

En **statusside** viser kundene dine om tjenestene virker. Du velger hvilke monitorer den viser, under navn kundene forstår. Mens en hendelse på en av de monitorene er aktiv, viser siden den, og **abonnentene** får beskjed på e-post, SMS, Slack, Microsoft Teams eller webhook. En statusside kan være offentlig, eller privat for dem du slipper inn.

**Planlagt vedlikehold** kunngjør planlagt arbeid på forhånd. En hendelse går gjennom **Planlagt**, **Pågående**, **Avsluttet** og **Fullført**, og statussidene du viser den på, forteller besøkende og abonnenter om den.

:::cards
- [Statussider – Oversikt](/docs/status-pages/index): Opprett en statusside, og bestem hva den viser.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): Hvem som får beskjed, og når.
- [Planlagt vedlikehold – Oversikt](/docs/scheduled-maintenance/index): Hvordan en hendelse forløper, og hva den setter på pause.
:::

## Telemetri

**Telemetri** er det systemene dine sender til OneUptime: logger, målinger, spor, unntak og profiler. Apper sender den med OpenTelemetry, og agentene til OneUptime sender den fra verter, Kubernetes-klynger, Docker-verter og resten av infrastrukturen. Hver avsender bruker en **inntaksnøkkel**, opprettet under **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler**. Du søker i telemetrien, viser den på dashbord og følger med på den med telemetrimonitorer, som åpner hendelser og varsler som alle andre monitorer. I menyen åpner **Logger**, **Målinger**, **Spor**, **Profiler** og **Unntak** hver sin type; **LLM-observerbarhet** følger samtalene til AI-en din, **Dataobserverbarhet** følger med på tabellene i databasene dine, og **Topologi** kartlegger hvordan alt henger sammen.

:::cards
- [OpenTelemetry](/docs/telemetry/open-telemetry): Send logger, målinger og spor fra appene dine.
- [Logg-monitor](/docs/monitor/logs-monitor): Få beskjed når et mønster dukker opp i loggene dine.
:::

## Sikkerhet

**Sikkerhetshendelser** lagrer sikkerhetshendelsene fra loggene dine, sikkerhetsverktøyene dine og alt annet du sender. Deteksjonsreglene gjør det de finner, om til sikkerhetssaker, som teamet ditt behandler i en kø, og som playbooks reagerer på. **Datasikkerhet** finner de sensitive dataene i bøttene, databasene og telemetrien din, og hva som er galt med måten de oppbevares på.

:::cards
- [Kom i gang med sikkerhet](/docs/telemetry/security-getting-started): Finn trusler i dataene du allerede har.
- [Oversikt over Datasikkerhet](/docs/data-security/index): Finn de sensitive dataene dine, og rett opp måten de oppbevares på.
:::

## Det du installerer, og nøklene

Det meste av OneUptime trenger ingen installasjon. Du installerer noe bare for å nå det OneUptime ikke kan se utenfra, og hver del kobler seg ut til OneUptime med en nøkkel:

- En egendefinert sonde kjører monitorenes sjekker inne i nettverket ditt, med egen sonde-ID og nøkkel.
- **OpenTelemetry Collector**, Kubernetes-agenten og Docker-agenten sender telemetri med en **inntaksnøkkel**. Infrastrukturagenten bak en Server / VM-monitor sender med den monitorens hemmelige nøkkel.
- En **Runner** kjører runbook-trinn inne i infrastrukturen din, med egen Runner-ID og nøkkel.

En inntaksnøkkel sender bare telemetri inn. En **API-nøkkel** er den andre typen: den lar et skript, CLI-en, Terraform eller en AI-assistent lese og endre prosjektet ditt, med tillatelsene du gir den. Ingen av dem virker i stedet for den andre.

:::cards
- [Hvilken skal jeg bruke?](/docs/introduction/which-one#sonde-agent-collector-eller-runner): Hva du skal installere, og nøkkelen hver av dem bruker.
- [Inntaksnøkler](/docs/telemetry/ingestion-keys): Opprett, avgrens og roter nøklene som sender telemetri.
:::

## Automatisering og AI

- **Arbeidsflyter** utfører handlinger når noe skjer, for eksempel en melding i Slack når en hendelse erklæres.
- **Runbooks** gjør en beredskapsprosedyre til trinn teamet ditt kan kjøre for hånd eller automatisk.
- **OneUptime AI** undersøker nye hendelser og varsler og legger det den fant ut på tidslinjen deres, og **Spør AI** svarer på spørsmål om prosjektet ditt. Et nytt prosjekt starter med AI slått på; bryteren **Aktiver AI** under **Prosjektinnstillinger → KI → AI-funksjoner** slår alt sammen av.

:::cards
- [Oversikt over arbeidsflyter](/docs/workflows/index): Automatiser handlinger med utløsere og komponenter.
- [AI SRE](/docs/ai/ai-sre): Hvordan OneUptime AI undersøker hendelser og varsler.
:::

## Etiketter og eiere

**Etiketter** er merker du setter på monitorer, hendelser, statussider og de fleste andre ressurser, for å filtrere og gruppere dem. Et teams tillatelser kan begrenses til ressurser med bestemte etiketter. **Eiere** er personene og teamene som har ansvaret for én ressurs: de får beskjed når noe skjer med den. Etikettregler og eierregler legger til etiketter og eiere på nye ressurser for deg.

:::cards
- [Etikett- og eierregler](/docs/configuration/label-and-owner-rules): Gi nye ressurser etiketter og eiere automatisk.
:::

## Typer regler

Mange ting i OneUptime kalles en regel. Hver av dem tar én avgjørelse for deg når noe nytt kommer inn, og de finnes i noen få familier. De fleste av dem ligger under **Regler** i sidemenyene til **Hendelser** og **Varsler**.

| Hva den avgjør | Regler |
| --- | --- |
| Hvem som tilkalles | **Vaktregler** velger vaktpolicyene en ny hendelse eller et nytt varsel kjører, og **Eskaleringsregler** i en policy tilkaller nivå for nivå |
| Hvem som eier den, og hvordan den merkes | **Eierregler**, **Etikettregler** og **Personvernregler** |
| Hva som hører sammen | **Grupperingsregler** åpner episoder og legger til i dem |
| Hva som kjører på den | **Runbook-regler** starter runbooks, og **AI-regler** avgjør hva OneUptime AI undersøker og retter |
| Når det skal følges opp | **SLA-regler** følger svar- og løsningstider, og **Påminnelsesregler** minner eierne på den mens den er åpen |

En monitors egne regler er kriteriene dens. «Slik når man meg» under **Brukerinnstillinger** er noe helt annet: hver persons egne trinn, som avgjør hvordan en tilkalling når frem til den personen.

:::cards
- [Hendelsesinnstillinger og automatisering](/docs/incidents/settings#regler-som-kjører-når-en-hendelse-opprettes): Reglene som kjører når en hendelse opprettes, i rekkefølge.
- [Slik når man meg](/docs/notifications/on-call-rules): Hvordan en tilkalling når frem til deg.
:::

## Neste steg

:::cards
- [Hurtigstart](/docs/introduction/quickstart): Ta ideene i bruk på femten minutter.
- [Ordliste](/docs/introduction/glossary): Hvert ord OneUptime bruker, forklart med en setning eller to.
- [Hvilken skal jeg bruke?](/docs/introduction/which-one): Hendelse eller varsel, arbeidsflyt eller runbook, og de andre som ligner hverandre.
- [Hendelser – Oversikt](/docs/incidents/index): Hva som skjer etter at en monitor erklærer en hendelse.
:::
