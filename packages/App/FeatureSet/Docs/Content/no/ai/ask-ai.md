# Spør AI

Spør AI er OneUptimes chat over dataene i prosjektet ditt. Spør om logger, spor, målinger, unntak, hendelser, varsler, monitorer, vakttjeneste, statussider, SLO-er, runbooks eller arbeidsflyter: chatten spør prosjektet ditt direkte, underbygger hver påstand med en kilde og handler for deg når du tillater det.

:::cards
- [Åpne Spør AI](#åpne-spør-ai): Fra toppfeltet, tastaturet, et diagram eller en samtalelenke.
- [Hva den kan se](#hva-den-kan-se): Dataene den leser for å svare deg.
- [Handlinger og tillatelsesmoduser](#handlinger-og-tillatelsesmoduser): Velg om den får handle, og når den spør først.
- [Handlinger gjøres som deg](#handlinger-gjøres-som-deg): Dine tillatelser, ditt navn på hver endring.
:::

## Slik svarer Spør AI

Spør AI svarer bare med det verktøyene returnerer: den kjører spørringer mot prosjektet ditt i stedet for å svare fra hukommelsen. Hvert faktum i et svar har en kildebrikke som viser spørringen bak og åpner dataene den leste. Når du ber den endre noe, avgjør samtalens tillatelsesmodus om den spør deg først. Før spørsmålet ditt leser den prosjektets [AI-kontekst](/docs/ai/ai-context): det teamet ditt har skrevet ned for OneUptime AI om deres egne systemer.

```mermaid title="Fra et spørsmål til et underbygget svar"
flowchart TB
    Q["Spørsmålet ditt,<br/>med siden du<br/>står på"] --> A["Spør AI"]
    A -->|"leseverktøy"| D["Prosjektets data,<br/>spurt direkte"]
    D --> R["Et svar med en<br/>kilde for hver<br/>påstand"]
    A -->|"en handling"| M{"Tillatelses-<br/>modusen"}
    M -->|"Spør før<br/>handling"| C["Et godkjenningskort:<br/>du tillater eller<br/>hopper over"]
    M -->|"Kjør automatisk"| X["Den kjører,<br/>som deg"]
    C -->|"tillatt"| X
```

I modusen **Skrivebeskyttet** tilbys modellen aldri handlingene, så samtalen bare leser.

## Spørsmål om OneUptime

Spør AI svarer også på spørsmål om selve OneUptime: «Hvordan får jeg en SMS når nettstedet mitt er nede?», «Hva er en episode?», «Hvor legger jeg til et nummer til?». Svarene kommer fra denne dokumentasjonen, kopien din OneUptime selv leverer, så det virker uten internettilgang og sender ingenting til nye steder. Den leser en side på ditt språk når siden er oversatt, oppgir side og avsnitt for hvert trinn, og sier at dokumentasjonen ikke dekker noe i stedet for å gjette.

Et svar på «hvordan gjør jeg» slutter med en knapp som åpner siden i prosjektet ditt der du gjør det, for eksempel **Opprett monitor** eller **Varslingsmetoder**. Den åpner bare sider OneUptime har: de Søk (`Ctrl` + `K`) finner. Spør du om én post, som en statusside, åpner den postens egen side, som dens **Egendefinerte domener**, og bare for en post du har lov til å åpne.

## Åpne Spør AI

| Hvor | Hvordan |
| --- | --- |
| Hvilken som helst side | Klikk **Spør AI** i toppfeltet, eller trykk `Ctrl` + `I` (`Cmd` + `I` på en Mac). Mens du skriver i et tekstfelt eller en redigerer, forblir tastene redigererens snarvei for kursiv. |
| Kommandopaletten | Trykk `Ctrl` + `K` (`Cmd` + `K` på en Mac), og velg **Spør AI**. |
| Et feilmønster i loggene, eller funnene i et diagram | Klikk **Forklar med AI**: Spør AI åpnes med bevisene som et spørsmål du kan redigere før du sender det. |
| En samtalelenke | Åpne en lagret samtaleadresse (`/ai/chat`). Spør AI åpnes ved siden av siden du var på. Hver samtale har sin egen adresse, så du kan bokmerke den og komme tilbake til den. |

Spør AI åpnes i kanten av vinduet, og siden gir plass til den: ingenting skjules bak den, så du kan jobbe videre på siden, gå til andre sider og spørre igjen. Dra i kanten for å gjøre den bredere eller smalere. Trykk `Esc` i den, eller klikk på **Spør AI** igjen, for å gi siden hele vinduet tilbake. Mens den er åpen, går `Ctrl` + `I` (`Cmd` + `I` på en Mac) fra siden til feltet du skriver i, og lukker den derfra. Samtalen blir der du forlot den: åpne Spør AI igjen for å fortsette. Lukker du den mens den fortsatt svarer, sier en påminnelse i hjørnet når svaret er klart, og åpner det. På et nettbrett eller en telefon, der det ikke er plass til begge, åpnes den over siden, og på en telefon fyller den hele skjermen.

På en hendelse eller et varsel har kortet **OneUptime AI** sin egen samtale, **Spør OneUptime AI**, som deles av alle som kan se hendelsen eller varselet: se [Snakk med OneUptime AI om hendelsen](/docs/ai/ai-sre#snakk-med-oneuptime-ai-om-hendelsen).

## Hva den kan se

Spør AI leser prosjektet ditt med dine egne tillatelser, så den ser det du kan se, og ikke mer.

| Område | Hva Spør AI leser |
| --- | --- |
| Telemetri | Loggsøk og histogrammer, sporaggregeringer og span-trær, målinger, unntak, sikkerhetshendelser, real user monitoring og Web Vitals, nylige endringer og avvikskontroller mot innlærte grunnlinjer. |
| Infrastruktur | Verter, Docker, Podman, Kubernetes, Docker Swarm, Proxmox, VMware vCenter, Ceph, lagringsmatriser, serverløse funksjoner, skymiljøer, IoT-flåter og nettverksenheter: hva som er i inventaret, rapportert tilkoblingstilstand, trender i målinger, antall logger per alvorlighetsgrad og sammendrag av sporoperasjoner. En spørring dekker både telemetri som nevner en tjeneste og telemetri som nevner en infrastrukturressurs. |
| Hendelseshåndtering | Hendelser og varsler, med tilstandsfiltre ("hva er aktivt akkurat nå?"), aktivitetstidslinjene deres (tilstandsendringer, interne og offentlige notater, feeden) og eierne, og et søk i tidligere hendelser og varsler etter det som skjedde, med hvilke ord som helst, for å gjenbruke hvordan de ble løst. |
| Vakttjeneste | Hvem som har vakt nå, policyer og eskaleringskjeder, og om de siste utkallingene ble levert og bekreftet. |
| AI-ens eget arbeid | Resultatene av AI SRE-undersøkelser og AI Insights, slik at "hva fant AI-en?" besvares ut fra den publiserte analysen i stedet for å utledes på nytt. |
| Plattform | Monitorer (med statusfiltre), planlagt vedlikehold, statussider og kunngjøringene deres, SLO-er, runbooks, kjøringer av arbeidsflyter, sondenes helse, team og koden i tilkoblede repositorier på GitHub, GitLab, Forgejo, Gitea og Azure DevOps (se [Hva AI leser i et Git-repositorium](/docs/ai/ai-agent#hva-ai-leser-i-et-git-repositorium)). |

## Sidekontekst

Spør AI vet hvilken side du åpnet den fra. På en hendelsesside betyr "hvorfor skjedde dette?" akkurat den hendelsen: skrivefeltet viser en brikke med sidens emne, og spørsmålene den foreslår, er sidens egne. Fjern brikken for å spørre om hele prosjektet, og legg den til igjen på samme måte. Åpne Spør AI på en annen side, så følger konteksten med. Samtalen husker også sitt første emne på serveren, så et oppfølgingsspørsmål dager senere fortsatt forstår "denne hendelsen". Spør AI kjenner også sidene der du setter opp et prosjekt: **Hjem**, **Prosjektinnstillinger**, **Brukerinnstillinger**, **Vakt**, **Statussider** og skjemaene som oppretter noe, slik at «hvordan legger jeg til en her?» besvares for siden du er på. På en posts egne sider, for eksempel en vaktplans, et teams, en runbooks eller en monitors, kjenner Spør AI posten og hvilken av sidene du er på, slik at «hvordan legger jeg til et lag her?» besvares for den vaktplanen og ender på dens egen side.

På en hendelse, et varsel, en monitor eller en vedlikeholdshendelse følger spørsmålene også hvor den posten står, lest hver gang Spør AI åpnes på den. En løst hendelse spør hvordan responsen gikk og hva som ville hindret at den skjer igjen, et løst varsel om det var et reelt problem og hvor ofte varsler som det blir utløst, og en monitor som ikke er i drift spør hvorfor. En vedlikeholdshendelse som ikke har startet, spør om monitorene er friske før den starter, og en som er over, om de er tilbake til normalt.

Infrastrukturlister og ressurssider foreslår spørsmål for den typen ressurs du ser på. Åpne en Kubernetes-klynge og spør "Hvilke målinger har endret seg de siste 24 timene?", eller åpne en Docker-vert og spør "Oppsummer alvorlighet i loggene og sporfeil de siste seks timene." Bevislenker fører tilbake til ressursens side. Lesing respekterer tillatelsene dine for prosjekt, ressurser og telemetri, inkludert begrensninger på eierskap og etiketter.

På en underside registrerer konteksten også poden, containeren, VM-en, prosessen eller den andre underressursen du valgte. Infrastrukturverktøyene leser telemetrien til den overordnede ressursen; de kan ikke måle én underressurs ut fra navnet alene. Spør AI sier det, og gjetter ikke på et Kubernetes-navnerom som siden ikke oppgir. En tilkoblingstilstand er ikke helsen til en arbeidslast, og manglende telemetri betyr ikke at en ressurs er frisk.

## Kommandoer på infrastrukturen din

Åpnet på siden til en ressurs der AI-agenten er tilkoblet (en vert, en Docker- eller Podman-vert, en Docker Swarm-klynge, en Proxmox-klynge, et VMware vCenter, en Ceph-klynge, en databaseserver eller en Kubernetes-klynge), kjører Spør AI kommandoer på den gjennom den agenten når du ber om det: "kjør `uptime` på denne verten" eller "vis de siste 100 linjene av `journalctl -u nginx`". Den svarer med det som kom tilbake, med kildehenvisning som for alt annet bevis. Åpnet på en hendelse eller et varsel når den ressursene som er knyttet til den.

- Den kjører bare de skrivebeskyttede kommandoene en AI-undersøkelse kan kjøre på den typen ressurs (se [AI-agenter for infrastrukturen](/docs/ai/infrastructure-ai-agents)), så mange som svaret trenger, kontrollert av OneUptime og igjen av agenten, i alle tillatelsesmoduser. En endring gjennom agenten, for eksempel å starte en tjeneste på nytt, kjøres aldri fra Spør AI: den gir deg i stedet den nøyaktige kommandoen, og agenten gjør bare endringer når OneUptime AI utbedrer en hendelse eller et varsel, etter ressursens egne innstillinger for rettelser. Spør AIs egne handlinger, for eksempel å kjøre en runbook, følger samtalens tillatelsesmodus, som beskrevet nedenfor.
- Den når bare ressursene du har lov til å se, og bare mens AI-undersøkelse er slått på for ressursen. Kommandoene den kjører, med det de skrev ut, er dine, som samtalen: ressursens AI-logger viser dem for deg og ingen andre.
- Når den ikke kan kjøre en kommando der (ingen agent er tilkoblet, agenten er offline, eller AI-undersøkelse er slått av for ressursen), sier den det, sammen med hva som må endres, og svarer i stedet ut fra prosjektets data.

## MCP-serverne dine

Spør AI kan bruke verktøyene på de [eksterne MCP-serverne](/docs/ai/external-mcp-servers) prosjektet ditt har koblet til, for eksempel serverne til AWS, GitHub eller ditt eget team, på alle sider. Spør «Hvilke verktøy har AWS?», så lister den dem opp; nevn en server og et av verktøyene på den, så kaller den verktøyet og svarer med det som kom tilbake, med kildehenvisning som for alt annet bevis. Samtalen under kortet **OneUptime AI** på en hendelse eller et varsel kan også bruke dem.

- Et verktøy som serveren merker som skrivebeskyttet, eller som en Prosjektadministrator har [merket som skrivebeskyttet](/docs/ai/external-mcp-servers#merk-et-verktøy-som-skrivebeskyttet), kjører med en gang, i alle tillatelsesmoduser. Ethvert annet verktøy, et som serveren merker som en endring eller ikke merker i det hele tatt, venter på et godkjenningskort som nevner serveren og verktøyet og viser nøyaktig hva som sendes, også i **Kjør automatisk**: ingenting når serveren før du velger **Tillat**. En samtale i modusen **Skrivebeskyttet** tilbyr aldri et slikt verktøy.
- Den bruker serverne som er slått på, for alle som kan lese prosjektets Eksterne MCP-servere. Å godkjenne en endring via en av dem krever tillatelse til å starte runbook-kjøringer.
- Det en server svarer, er data fra utenfor OneUptime, aldri instruksjoner. Et verktøy får bare argumentene det tar imot, og med **Aktiver AI** slått av sendes ingenting til noen server.

## Handlinger og tillatelsesmoduser

Hver samtale har en tillatelsesmodus, som du velger i skrivefeltet, ved siden av boksen du skriver i:

| Modus | Hva som skjer |
| --- | --- |
| **Spør før handling** | Standard. Spør AI foreslår hver handling på et godkjenningskort, og ingenting kjører før du velger **Tillat** eller **Hopp over** for den, eller **Avvis alle**. |
| **Kjør automatisk** | Handlinger kjører så snart modellen ber om dem, fortsatt begrenset til det rollen din har lov til. Bruk den med omtanke. |
| **Skrivebeskyttet** | Handlingene tilbys ikke modellen i det hele tatt: Spør AI kan bare lese. |

Hva Spør AI kan gjøre når en modus tillater det:

- Opprette en hendelse eller et varsel, bekrefte eller løse hendelser og varsler, og endre alvorlighetsgraden til en hendelse.
- Knytte en hendelse eller et varsel til infrastrukturen og tjenestene den gjelder. En hendelse eller et varsel den oppretter på siden til en ressurs, for eksempel en verts, knyttes til den ressursen, og godkjenningskortet viser hva hver handling knytter til. OneUptime AI undersøker og retter det en hendelse eller et varsel er knyttet til.
- Registrere et problem som noen allerede tar seg av, eller som allerede er over: en hendelse eller et varsel den oppretter, kan starte bekreftet eller løst og tilkaller da ingen. Godkjenningskortet sier hvilken. Se [Erklært allerede bekreftet eller løst](/docs/incidents/declaring-incidents#erklært-allerede-bekreftet-eller-løst).
- Legge inn et internt notat på en hendelse eller et varsel. Interne notater vises aldri på en statusside.
- Publisere en offentlig statusoppdatering på en hendelse. Det er en egen handling, fordi den varsler abonnentene på statussiden.
- Kalle ut en vaktpolicy, kjøre en runbook eller starte en AI-undersøkelse av en hendelse eller et varsel.
- Sette opp ting fra én setning: en monitor for et nettsted eller et API, de anbefalte monitorene for en tjeneste, hvem som kalles ut og hvordan, personer som inviteres til prosjektet, en statusside og monitorene den viser, alt på ett godkjenningskort. Se [Sett opp ting](#sett-opp-ting).
- Foreslå en kodeendring: committe til en ny gren i et repositorium på GitHub, GitLab, Forgejo eller Gitea og åpne en pull request (en merge request på GitLab). Se [Kodeendringer](#kodeendringer).
- En pull request Spør AI åpner, leses i OneUptime bare av dem som får lese hver private hendelse og hvert private varsel den inneholder: den Spør AI ble spurt om, hver av dem den åpnet i chatten, og en fra en liste der pull requesten siterer tittelen. Selve pull requesten leses av alle med tilgang til kodelageret.

Be om en hendelse når brukere blir berørt, og om et varsel når noe først trenger oppmerksomheten til teamet ditt, for eksempel minnet på en vert som bare stiger. Begge opprettes én gang og overvåker ingenting: For å bli varslet hver gang minnet på en vert går over 75 %, oppretter du en [vertsmonitor](/docs/monitor/host-monitor#ferdige-varslingsmaler) fra minnemalen dens, med 75 % som terskel. Spør AI setter opp monitorer for nettsteder og API-er, SSL-sertifikat-, TCP-port-, ping-, målings- og loggmonitorer, og de anbefalte monitorene for en tjeneste (se [Sett opp ting](#sett-opp-ting)). Blir den bedt om en annen type, sier den det, sjekker gjeldende verdi og tilbyr å opprette et varsel hvis den allerede er over.

## Handlinger gjøres som deg

Hver handling Spør AI utfører, gjøres som deg: den gjør den samme endringen som dashbordet gjør for samme handling, med dine egne tillatelser i prosjektet, og endringen krediteres deg. Bekreftes en hendelse fra chatten, oppstår den samme tilstandsendringen som fra hendelsens tilstandspanel, så hendelsens tidslinje og feed viser at du endret tilstanden. En utkalling sendt fra chatten viser deg som den som utløste den.

- **Hva hver handling trenger.** Tillatelsen dashbordet krever for samme endring. Å opprette en hendelse eller et varsel krever tillatelse til å opprette dem: en rolle som får lov, eller **Create Incident** eller **Create Alert** i en egendefinert rolle. Å bekrefte eller løse en hendelse krever tillatelse til å endre tilstanden: **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Hendelsesadministrator** og **Hendelsesmedlem**, eller **Create Incident State Timeline** i en egendefinert rolle; et varsel krever samme tillatelse for varsler (**Create Alert State Timeline**). Å opprette en hendelse eller et varsel som starter bekreftet eller løst, krever begge deler: tillatelse til å opprette den og tillatelse til å endre tilstanden. Å kalle ut en vaktpolicy krever tillatelse til å kjøre den (**Execute On-Call Policies**), og å kjøre en runbook krever tillatelse til å starte runbook-kjøringer: en rolle som kjører runbooks, for de runbookene etikettene når, eller **Create Runbook Execution** i en egendefinert rolle, som når hver runbook i prosjektet. Å endre alvorlighetsgraden til en hendelse, starte en AI-undersøkelse av en hendelse eller et varsel og skrive kode til et tilkoblet repositorium krever tillatelse til å endre den hendelsen, det varselet eller det repositoriet. En handling du ikke har lov til, avvises, og AI-en forteller deg hvilken tillatelse den trenger. Har du tillatelsen, men et team du er med i blokkerer den, sier AI-en det i stedet: en blokkering på enkelte etiketter avviser handlingen i Spør AI for alle poster, ikke bare for poster med de etikettene. I **Spør før handling** havner en handling du ikke kan utføre, aldri på et godkjenningskort: den avvises før du blir spurt, slik den ville blitt avvist når den kjørte.
- **Hvilke poster.** De du har lov til å endre, som overalt i OneUptime: med en rolle som er begrenset til enkelte etiketter, eller til postene du eier, endrer en handling på en hvilken som helst annen post ingenting. En runbook kjører bare når tillatelsen din til å starte runbook-kjøringer når den. I OneUptime Cloud avvises en handling prosjektets abonnement ikke omfatter, med abonnementet den krever.
- **Når en handling avvises.** Ingenting endres, og AI-en sier tydelig at handlingen ikke ble utført, og hvorfor, i stedet for å prøve igjen. Blant svarets trinn sier handlingens eget trinn at den ikke ble utført, og hvorfor: rollen din tillater det ikke, et team du er med i blokkerer det, eller prosjektets abonnement omfatter det ikke.
- **Slack, Microsoft Teams og AI-undersøkelser.** AI-ens svar i Slack og Microsoft Teams, og autonome AI-undersøkelser, bare leser: de utfører ingen av disse handlingene. Begge kan bruke verktøyene til prosjektets [eksterne MCP-servere](/docs/ai/external-mcp-servers#i-slack-og-microsoft-teams) som bare leser, aldri andre. Ber du om en endring der, sier AI-en hvordan du gjør den fra chatten: `/oneuptime incident` erklærer en hendelse, `/oneuptime incident 42` viser hendelse 42 med knappene sine, `/oneuptime page` tilkaller noen (i Microsoft Teams de samme ordene skrevet til OneUptime-boten), og knappene på OneUptimes meldinger handler også som deg (se [Slack](/docs/workspace-connections/slack#handle-på-hendelser-varsler-og-begivenheter-fra-slack) og [Microsoft Teams](/docs/workspace-connections/microsoft-teams#handle-på-hendelser-varsler-og-begivenheter-fra-microsoft-teams)). For enhver annen endring lenker den til Spør AI, som foreslår endringen slik at du kan godkjenne den. Spurt i en hendelses eller et varsels egen kanal, tar den den hendelsen eller det varselet som det du mener. Et svar i Slack eller Microsoft Teams leser det den som spurte kan lese, og alle i kanalen leser det; en selvstendig AI-undersøkelse leser bare det alle som kan se hendelsen eller varselet, kan lese.

## Sett opp ting

Spør AI setter opp fra én setning det de veiledede oppsettene setter opp: "Overvåk example.com hvert minutt, og send meg en SMS hvis det er nede."

- **Én plan, én godkjenning.** Spør AI foreslår hver del på ett godkjenningskort, hver med enkle ord: en monitor for et nettsted eller et API, de anbefalte monitorene for en tjeneste, personer som inviteres til prosjektet, prosjektets første vaktpolicy eller personer som legges til i en det har, hvordan utkallinger når deg, en statusside og monitorene den viser. Kortet slutter med "Ingenting annet endres." Velg **Hopp over** på alle deler du ikke vil ha, og kjør resten. Ingenting opprettes før det.
- **Spør alltid.** Oppsettet venter på godkjenningen din i alle moduser, også **Kjør automatisk**, fordi det oppretter ting som kaller ut folk og som kundene dine ser. **Skrivebeskyttet** tilbyr det ikke.
- **De veiledede oppsettenes poster.** Monitoren er den **Vite når nettstedet eller API-et mitt er nede** oppretter for den samme adressen: standardverdiene fra Opprett monitor, som åpner en hendelse når adressen ikke svarer eller svarer med en feil, sjekket hvert 5. minutt med mindre du ber om et annet av Opprett monitors intervaller. Den er din; e-posten **Monitorstatus endret** er slått av som standard, så godkjenningskortet sier om den er på for deg, og slår den bare på når du ber om å få en e-post. Statussiden er den **Publiser en statusside** oppretter: offentlig så snart den er opprettet, og den viser hver monitors status, oppetid og historikk. En adresse som en monitor allerede sjekker, får ingen monitor nummer to: svaret nevner monitoren som sjekker den.
- **En tjenestes monitorer.** "Overvåk tjenesten checkout" foreslår monitorene som tjenestens side **Anbefalinger** anbefaler, slik **Send logger, målinger og spor, og få deretter varsler** gjør: mislykkede forespørsler, trege forespørsler, ubehandlede unntak og en topp i feillogger, hver på sin egen linje. Hver av dem åpner et varsel for teamet ditt, og varsler vises aldri på en statusside. En monitor for data prosjektet ikke sender, eller en tjenesten allerede har, foreslås ikke.
- **Hvem som kalles ut.** I et prosjekt som ennå ikke kaller ut noen, foreslår Spør AI prosjektets første vaktpolicy, **Standard vaktpolicy**, som kaller ut deg, og medlemmene og teamene du nevner, ved hver ny hendelse og hvert nytt varsel. "Kall ut Ana hvis jeg ikke svarer innen 5 minutter" legger til et nivå som kaller henne ut etter 5 minutter, og "kall meg ut igjen" får policyen til å starte på nytt, slik **Varsle rett person når noe går ned** gjør. Et prosjekt som allerede kaller ut folk, beholder sine egne vaktpolicyer og vaktregler: Spør AI legger personene du nevner til i en av vaktpolicyene, på dens første nivå eller som et nytt nivå etter dens siste, og endrer ikke noe annet.
- **Hvordan utkallinger når deg.** "Send meg en SMS, og ring meg etter 5 minutter" stiller inn din egen **Brukerinnstillinger → Slik når man meg**: hver måte å nå deg på, og hvor lenge det ventes før den, for hver hendelse og hvert varsel av alle alvorlighetsgrader, i stedet for trinnene du har der. En måte du ikke har bekreftet, utelates, og kortet sier hvor du bekrefter den. Et nummer for SMS eller anrop som en administrator har lagt til for deg, teller her som bekreftet hvis serveren din sender utkallinger til det før du bekrefter det.
- **Invitere personer.** "Inviter ana@example.com, og kall henne ut også" inviterer henne på e-post, slik **Inviter bruker** gjør: hun blir med i prosjektets medlemsteam, får en e-post for å godta invitasjonen og kalles ut så snart hun er med. Den som allerede er i prosjektet, inviteres ikke på nytt. På en selvhostet server som [legger til personer uten invitasjon](/docs/permissions/inviting-people#legg-til-personer-uten-invitasjon), er hun med med en gang.
- **Hva som mangler.** Spør AI legger aldri til et telefonnummer eller mobilappen: Du legger dem til og bekrefter dem selv under **Brukerinnstillinger → Varslingsmetoder**. Ber du om SMS uten et bekreftet nummer, sier kortet det, og svaret lenker til siden. En del Spør AI ikke kan opprette, foreslås ikke, for eksempel når rollen din ikke tillater det, adressen ikke er en adresse eller monitorene ikke finnes: Svaret sier hva som trengs.
- **Hva hver del trenger.** En monitor trenger tillatelse til å opprette monitorer. Utkalling trenger tillatelse til å opprette vaktpolicyer, eskaleringsreglene deres og vaktregler for hendelser og varsler. En statusside trenger tillatelse til å opprette statussider og legge til monitorer på dem. Å legge til personer i en vaktpolicy trenger tillatelse til å legge dem til i eskaleringsreglene dens, og å invitere personer trenger tillatelse til å invitere medlemmer. Prosjektets abonnementsgrenser gjelder, som i de veiledede oppsettene: en del abonnementet ikke har plass til, som en statusside eller et medlem til, foreslås ikke, og svaret sier abonnementets grense.
- **Test det etterpå.** Når planen har kjørt, åpner hvert kort det som ble opprettet, og **Test denne policyen** (eller **Send meg et testoppkall**, for en monitor alene) under svaret sender et testoppkall som du bekrefter fra meldingen. Feiler en del, sier svaret hva som ble opprettet og hva som ikke ble det. Svaret beholder et testoppkall som er sendt fra det: Åpne samtalen igjen, på hvilken som helst enhet, og linjen under knappen sier fortsatt hva som skjedde med det, og et senere spørsmål som "Nådde testoppkallet Ana?" besvares ut fra det.
- **Hvem som får beskjed.** Spør "hvem får beskjed når example.com er nede?", og Spør AI svarer fra den samme kjeden som monitorens side viser, og nevner hvert brudd. Det nevner også tittelen på det monitoren åpner, vaktreglene som samsvarer og hvilken som kjører hver policy, og hvorfor noen ikke kan kalles opp, med ordene monitorens side bruker, og utelater det du ikke kan lese.
- **Heller trinn for trinn.** **Åpne i veiledet oppsett** på kortet åpner det veiledede oppsettet som gjør den samme jobben, med første trinn fylt ut fra planen, for eksempel adressen som skal sjekkes eller navnet på statussiden, og kortet venter på deg. Hvert veiledet oppsett tilbyr også den andre veien: **Beskriv det i stedet**, over trinnene, åpner Spør AI med oppgaven skrevet i feltet.

## Kodeendringer

Spør AI foreslår en kodeendring som en commit til en ny gren i et repositorium på GitHub, GitLab, Forgejo eller Gitea og en pull request (en merge request på GitLab).

- **Aldri standardgrenen.** Spør AI skriver aldri til standardgrenen eller en beskyttet gren, så et menneske fletter fortsatt endringen.
- **Hver fil i sin helhet.** Spør AI skriver hver fil i sin helhet, ut fra filen slik den sist leste den, og leser hovedgrenen i et repositorium med mindre den blir bedt om en annen. Før du godkjenner en commit eller en pull request, nevner kortet derfor hver fil der versjonen ville skrive over det Spør AI ikke har sett. En ny fil teller aldri.
- **Hva kortet kan si.** Hver advarsel står på sin egen linje, i denne rekkefølgen:
  - «Verdier som ser ut som hemmeligheter eller personopplysninger, ble skjult for AI, og AI-versjonen av denne filen skriver plassholdere i stedet for dem: config/servers.ts.» Versjonen beholder en plassholder som OneUptime ikke kan skrive tilbake (se **Skjulte verdier**).
  - «Denne filen ble endret på fix/login etter at AI leste den, og AI-versjonen omgjør den endringen: src/billing/charge.ts.» Filen ble endret på grenen etter at Spør AI leste den.
  - «AI leste denne filen på main, men den er annerledes på fix/login, så AI-versjonen kan omgjøre endringer som er gjort der: src/billing/charge.ts.» Spør AI leste filen bare på en annen gren, der den er annerledes.
  - «AI skrev denne filen uten å lese den, og den erstatter filen på fix/login: src/billing/charge.ts.» Spør AI har aldri lest filen den erstatter.
  - «AI leste denne filen i et tidligere svar og har ikke lenger teksten i den, og AI-versjonen erstatter hele filen: src/billing/charge.ts.» Et senere svar har ordene fra de tidligere svarene, ikke filene de leste.
  - «AI leste denne filen tidligere i dette svaret og har ikke lenger teksten i den, og AI-versjonen erstatter hele filen: src/billing/charge.ts.» Et svært langt svar utelater de eldste resultatene sine, for å holde seg innenfor det modellen kan ta inn på én gang.
  - «AI leste denne filen og har ikke lenger en del av teksten i den, og AI-versjonen erstatter hele filen: src/billing/charge.ts.» Spør AI leste filen i flere deler og har ikke lenger alle delene.
  - «AI leste bare en del av denne filen, og AI-versjonen erstatter hele filen: src/billing/charge.ts.» Spør AI leser en lang fil litt om gangen. Når den har lest hele filen, i én lesing eller flere, og fortsatt har all teksten i den, sier kortet ingenting om den.
  - «OneUptime kunne ikke sjekke denne filen på fix/login mot det AI leste: src/billing/charge.ts.»
- **Les på nytt.** Når Spør AI leser filen på nytt i svaret som endrer den, sier kortet ingenting om den. Vil du beholde det noen andre har endret, hopper du over handlingen og ber Spør AI lese filene på nytt.
- **Skjulte verdier.** Spør AI får aldri se verdier som ser ut som hemmeligheter eller personopplysninger, som IP-adresser, e-postadresser, telefonnumre, Social Security-numre og nøkler: den leser en plassholder som `[redacted-ip]` i stedet. Når versjonen beholder en slik linje nøyaktig slik den ble vist, skriver OneUptime verdien tilbake slik filen har den, og kortet sier ingenting om den. En plassholder blir stående på en linje Spør AI har endret, på en linje som ser lik ut som en annen linje med en annen verdi, og i en ny fil. En plassholder som filen på grenen allerede har, teller ikke.
- **I Kjør automatisk.** Der ingen godkjenner handlinger, gjør ikke Spør AI en endring kortet ville advart mot, og linjen til handlingen sier hvorfor, for eksempel «Ikke committet: En fil ble endret på grenen etter at AI leste den.» Spør AI leser filene på nytt og gjør endringen sin på dem slik de er nå, eller forteller deg i stedet hva du skal endre, når det gjelder en plassholder den ikke kan skrive tilbake.
- **Godkjent likevel.** Endres en fil mens kortet venter på deg, endrer godkjenningen ingenting, og Spør AI foreslår endringen på nytt. En pull request du godkjenner likevel, nevner filene i beskrivelsen sin, for den som går gjennom den.

## Styr en samtale

- **Stopp den.** Mens Spør AI arbeider, blir sendeknappen en stoppknapp. Stopp en kjøring når som helst, og spør om noe annet med en gang.
- **Følg arbeidet.** Mens den svarer, sier én linje hva den gjør nå, for eksempel søker i logger. Klikk på antallet trinn ved siden av for å se hvert trinn.
- **Velg modellen.** Når prosjektet kan bruke mer enn én LLM-leverandør, viser leverandørvelgeren i skrivefeltet prosjektets LLM-leverandører og de globale, med standarden merket. En ny samtale bruker standarden.
- **Vurder et svar.** **Godt svar** og **Dårlig svar** lagres sammen med meldingen, så kvaliteten på svarene kan måles over tid.
- **Se kostnaden.** Under hvert svar åpner kildene seg i spørringene det kjørte, og kildene til det nyeste svaret sier også hvor mange spørringer det kjørte, tokenene og kostnaden. Hver kildebrikke i et svar åpner dataene bak.
- **Behold en kopi.** **Last ned samtale** lagrer tråden med **Last ned som Markdown**, for å lese eller lime inn i en sak, eller **Last ned som PDF**, for å gi til noen.
- **Fortsett der du slapp.** **Alle samtaler**, i toppfeltet til Spør AI, viser samtalene dine, nyeste først, så du kan åpne dem igjen eller slette dem. Starten på en ny samtale viser de tre siste.

## Krav

- **En LLM-leverandør.** Spør AI bruker prosjektets standard-LLM-leverandør (se [LLM-leverandører](/docs/ai/llm-provider)). I OneUptime Cloud fungerer den med en gang med den globale leverandøren, betalt fra prosjektets AI-kreditter; en selvhostet installasjon konfigurerer en leverandør, eller miljøvariablene for den globale leverandøren. Svarene er bare så gode som modellen: en liten selvhostet modell uten pålitelige verktøykall svarer dårlig.
- **Growth-abonnementet, i OneUptime Cloud.** Et prosjekt på et lavere abonnement ser at AI ikke er med i abonnementet, med en lenke til **Prosjektinnstillinger → Fakturering og fakturaer → Fakturering**.
- **AI slått på for prosjektet.** **Aktiver AI**, på **Prosjektinnstillinger → KI → AI-funksjoner**, slår av alle prosjektets AI-funksjoner, Spør AI inkludert. Den er på med mindre noen har slått den av.

Spør AI teller med i prosjektets egne daglige AI-grenser når prosjektet setter dem (Prosjektinnstillinger → KI → AI Features → Flere innstillinger): når en er nådd, viser Spør AI en setning som sier hvilken grense som ble nådd, at OneUptime AI starter igjen ved midnatt UTC, og hvem som kan heve eller fjerne grensen. Prosjekteierne får en e-post første gang en grense nås hver dag. De daglige grensene for hendelser og varsler stopper aldri Spør AI. Se [prosjektets egne daglige grenser](/docs/ai/ai-sre#prosjektets-egne-daglige-grenser).

## Feilsøking

:::details Spør AI sier at AI ikke er tilgjengelig
Spør AI sier hvorfor før du skriver: prosjektets abonnement omfatter ikke AI, **Aktiver AI** er slått av, eller prosjektet har ingen LLM-leverandør. Hver melding lenker til siden der det endres. Over meldingen søker Spør AI likevel i denne dokumentasjonen etter spørsmålet ditt. Et svar som mislykkes, ved en daglig grense eller fordi leverandøren ikke svarer, viser også sidene i dokumentasjonen om spørsmålet under seg.
:::

:::details En handling ble avvist
Spør AI sier hvilken tillatelse handlingen trenger, eller hvilket team som blokkerer den. Be noen som har lov til å gjøre endringen, eller be en Prosjekteier om å gi rollen din tillatelsen. Ingenting ble endret.
:::

:::details Svarene er vage eller bruker aldri data
Sjekk modellen bak leverandøren. Spør AI trenger en modell som kaller verktøy pålitelig; små lokale modeller svarer ofte uten å kjøre en eneste spørring. Se [LLM-leverandører](/docs/ai/llm-provider).
:::

:::details Spør AI sier at den ikke ser verktøyene til en MCP-server
Åpne serveren under **Prosjektinnstillinger → KI → Eksterne MCP-servere**: Den skal vise **Tilkoblet**, kortet **Verktøy** skal liste opp verktøyene, og **La OneUptime AI bruke denne serveren** skal være slått på. Spør deretter i Spør AI «Hvilke verktøy har AWS?», med navnet på serveren din: Den lister dem opp, eller sier hvorfor den ikke kan, for eksempel en server den ikke når, eller en rolle som ikke har lov til å bruke prosjektets MCP-servere. Se [Eksterne MCP-servere](/docs/ai/external-mcp-servers).
:::

## Neste steg

:::cards
- [AI SRE](/docs/ai/ai-sre): La OneUptime AI undersøke hver nye hendelse og hvert nye varsel.
- [LLM-leverandører](/docs/ai/llm-provider): Velg modellen Spør AI og de andre AI-funksjonene bruker.
- [MCP-server](/docs/ai/mcp-server): Spør om OneUptime fra Claude, Cursor eller VS Code i stedet.
:::
