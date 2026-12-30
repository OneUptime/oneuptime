# Varselregler og innstillinger

Konfigurasjonen av varsler ligger under **Varsler**, ikke i **Prosjektinnstillinger**: reglene som virker på hvert nytt varsel, og innstillingene som former hvert varsel i prosjektet. Denne siden er oppslagsverket for hver av dem og for det som kjører av seg selv når et varsel opprettes.

:::cards
- [Reglene et nytt varsel går gjennom](#reglene-et-nytt-varsel-går-gjennom): I rekkefølge, og hva hver av dem gjør.
- [Vaktregler](#vaktregler): Tilkall de riktige personene uten å velge en policy hver gang.
- [Påminnelsesregler](#påminnelsesregler): Minn eiere på varselet så lenge det er åpent.
- [Innstillinger](#innstillinger): Notatmaler, egendefinerte felt, målinger, medlemskap i episoder, nummerering og dataoppbevaring.
:::

## Hvor varselinnstillingene ligger

Åpne **Varsler** fra menyen **Produkter** i topplinjen. Seksjonene **Regler** og **Innstillinger** i sidemenyen starter sammenfoldet, så fold dem ut først. Hver side her gjelder hele prosjektet, på adresser som begynner med `/dashboard/{projectId}/alerts/settings/`.

| Regelside             | Hva den gjør                                                                                   |
| --------------------- | ---------------------------------------------------------------------------------------------- |
| **Grupperingsregler** | Samler relaterte varsler i episoder. Se [Varselepisoder og grupperingsregler](/docs/alerts/episodes). |
| **Vaktregler**        | Kjører vaktpolicyer for samsvarende varsler og episoder.                                       |
| **Hendelsesregler** | Erklærer en hendelse ut fra samsvarende varsler, med en gang eller når et varsel forblir uløst. |
| **Eierregler**        | Legger til eiere på samsvarende varsler og episoder.                                           |
| **Runbook-regler**    | Starter runbooks for samsvarende varsler.                                                      |
| **Personvernregler**  | Gjør samsvarende varsler og episoder private.                                                  |
| **Etikettregler**     | Legger til etiketter på samsvarende varsler og episoder.                                       |
| **Påminnelsesregler**    | Minner eiere på med et intervall så lenge et varsel er åpent.                                  |

Seksjonen **Innstillinger** inneholder **Varselsstatus** og **Varselsalvor**, som er beskrevet på [Varseltilstander og alvorlighetsgrader](/docs/alerts/states-and-severities), og deretter **Notatmaler**, **Egendefinerte felt**, **Målinger**, **Medlemskap i episoder**, **Nummerering** og **Dataoppbevaring**, som er beskrevet nedenfor.

To andre seksjoner virker på varsler. **Varsler → KI → Innstillinger** avgjør hva OneUptime AI gjør på egen hånd: **Undersøk nye varsler**, slått på for nye prosjekter, og **Rett nye varsler automatisk**, slått av til du slår det på. Se [AI SRE](/docs/ai/ai-sre). **Varsler → Arbeidsområde** inneholder Slack- og Microsoft Teams-reglene som legger ut varsler og episoder i kanaler, og fanen **Sammendrag**. Se [Slack](/docs/workspace-connections/slack).

## Reglene et nytt varsel går gjennom

```mermaid title="Reglene et nytt varsel går gjennom, i rekkefølge"
flowchart TB
    subgraph shape["Hvem som ser og eier det"]
        direction LR
        privacy["Personvernregler"] --> owner["Eierregler"]
    end
    subgraph more["Hva det får med seg"]
        direction LR
        label["Etikettregler"] --> oncall["Vaktregler"] --> grouping["Grupperingsregler"]
    end
    subgraph page["Hva det starter"]
        direction LR
        runbook["Runbook-regler"] --> execute["Policyer kjører"]
    end
    subgraph follow["Etterpå"]
        direction LR
        reminder["Påminnelsesregler"]
    end
    shape --> more
    more --> page
    page --> follow
```

Reglene skiller seg i hvordan flere samsvar avgjøres:

- **Grupperingsregler**, **Hendelsesregler** og **Påminnelsesregler** kontrolleres ovenfra og ned i listen sin, og det første samsvaret vinner. Dra en regel for å endre plassen; en ny regel havner sist.
- **Vaktregler**, **Eierregler**, **Etikettregler**, **Personvernregler** og **Runbook-regler** virker alle når de samsvarer. Vaktpolicyer, eiere og etiketter som flere regler legger til, legges til én gang.

**Vaktregler**, **Eierregler**, **Etikettregler** og **Personvernregler** har to faner: **Varselsregler** for varsler og **Episoderegler**, som virker på samme måte på hver ny varselepisode. En ny regel starter aktivert; slå av **Aktivert** i redigeringsskjemaet for å sette den på pause, og listen viser en grønn **Aktivert** eller en grå **Deaktivert** for hver regel.

De fleste regler virker på varsler og episoder som opprettes etter at du har lagret dem. For å bruke en eier-, etikett- eller personvernregel på dem du allerede har, bruker du **Kjør nå**: se [Kjøre regler på eksisterende ressurser](/docs/configuration/run-rules-now). Påminnelsesregler er unntaket: Når du lagrer en, samsvares hvert åpent varsel på nytt. Endrer du bare navnet eller beskrivelsen, blir de neste påminnelsene som de er.

### Betingelser

Betingelsene i en regel avgjør hvilke varsler den virker på, og leses som setninger: "Hvis **Varseltittel** inneholder `database`", "Og **Monitoretiketter** har en av *Production*". En regel uten betingelser samsvarer med hvert varsel.

| Betingelse                                                    | Sammenligner med                                                                                               |
| ------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| **Monitorer**, **Alvorlighetsgrader for varsler**, **Varseletiketter**, **Monitoretiketter** | **Har en av**, **Har alle** eller **Har ingen av** verdiene du velger.                         |
| **Monitortype**, i etikett-, eier-, personvern- og grupperingsregler | **Er lik** eller **Er ikke lik** typen du velger. |
| **Varseltittel**, **Varselbeskrivelse**, **Monitornavn**, **Monitorbeskrivelse** | **Inneholder**, **Inneholder ikke**, **Er lik**, **Er ikke lik**, **Starter med**, **Slutter med**, uten hensyn til store og små bokstaver, eller **Samsvarer med mønster** og **Samsvarer ikke med mønster** for et regulært uttrykk eller et `*`-jokertegn. |

Med to eller flere betingelser velger du **Samsvar med alle**, der hver må stemme, eller **Samsvar med én**, der én er nok. Episoderegler samsvarer i stedet med en episodes alvorlighetsgrad, etiketter, tittel og beskrivelse.

## Vaktregler

**Varsler → Regler → Vaktregler** gjør tilkalling automatisk. Hver samsvarende regel legger til policyene sine på det nye varselet, og varselet kjører dem sammen med policyene det allerede hadde, hver én gang.

:::steps
### Velg varslene

Klikk på **Opprett Vaktregel for varsler**. Under **Treff** samsvarer **Alle varsler**, som en ny regel starter på, med hvert nytt varsel. For å snevre inn regelen velger du **Bare varsler som oppfyller betingelsene** og legger til betingelsene et varsel må oppfylle.

### Velg policyene

Under **Vaktpolicyer** velger du **Vaktpolicyer** regelen tilkaller. **Navn** følger dem, for eksempel "Tilkall Platform on-call", til du skriver inn ditt eget, og en **Beskrivelse** venter under **Flere felt**. Opprett deretter regelen.
:::

En alvorlighetsgrad tilkaller ingen på egen hånd: En vaktregel som samsvarer på **Alvorlighetsgrader for varsler**, er måten å sette opp "tilkall databaseteamet for hvert High-varsel" på. For å se hva som kjørte for ett varsel, åpner du siden **Vaktutførelser**. Hver person nås deretter på den måten de har satt opp under **Brukerinnstillinger → Slik når man meg** på fanen **Varsler**; se [Eskaleringsregler](/docs/on-call/escalation-rules).

En vaktregel kan også se på hvem som eier varselet. **Eier av varsel** med **Er en av** gjelder når en av personene og teamene du velger, er blant varselets eiere, og med **Er ingen av** når ingen av dem er det. Bare personene og teamene som er lagt til som eiere, teller: å være medlem av et eierteam teller ikke. Eiere legges ofte til etter at et varsel er opprettet, for hånd, av en arbeidsflyt eller fra Slack. Når en eier legges til eller fjernes fra et varsel som ikke er løst, sjekkes reglene med en **Eier av varsel**-betingelse på nytt: en regel som varselet nå passer til, varsler policyene sine én gang, og varselets feed sier hvorfor. **Når den går ned** sammenligner disse reglene med eierne et varsel fra en monitor får: personene og teamene kriteriene oppgir, eierne av nettverksenheten den overvåker, og dem eierregler legger til.

En regel tilkaller så snart et varsel samsvarer med den. For å la den vente på arbeidstiden i stedet, svarer du **Bare i arbeidstiden** på **Når skal denne regelen tilkalle?** under **Flere felt**. **Arbeidstid** starter som mandag til fredag, 09:00 til 17:00, i din egen tidssone: velg andre dager, et annet **Starttidspunkt** eller **Sluttidspunkt** eller en annen **Tidssone**, og en setning under valget forteller hva som skjer. I listen viser regelen arbeidstiden under navnet. Et varsel som samsvarer utenfor disse tidene, får en kjøring som venter og ikke tilkaller noen; når arbeidstiden begynner, tilkaller policyen sin første eskaleringsregel og eskalerer som vanlig. Blir varselet bekreftet eller løst først, blir ingen tilkalt. Endrer varselet seg mens det venter, slik at det nå samsvarer med en regel som tilkaller med en gang, for eksempel fordi alvorlighetsgraden heves, begynner kjøringen å tilkalle straks, og feeden til varselet forteller hvorfor. To regler som tilkaller den samme policyen, tilkaller den så snart en av dem tillater det: en regel for de høyeste alvorlighetsgradene som tilkaller med en gang, ved siden av en regel for resten som venter på arbeidstiden, holder nettene rolige.

Arbeidstiden kan også utelate helligdagene til et team: velg en helligdagskalender under **Helligdager**, nedenfor arbeidstiden (se [Vaktplaner](/docs/on-call/schedules)), så venter et varsel som samsvarer på en av helligdagene, til neste arbeidsdag. Med arbeidstid mandag til fredag, 08:00 til 16:00, i Europe/Copenhagen og en kalender med 25. desember starter tilkallingen for et varsel klokken 17:00 torsdag 24. desember først klokken 08:00 mandag 28. desember. I listen sier regelen under navnet at den ikke tilkaller på helligdager. Via API-et er kalenderen regelens `workingHoursHolidayCalendarId`.

Arbeidstid som skrives med API-et, Terraform eller MCP-serveren, ligger på dagene den nevner: `startTime` og `endTime` i hvert ukentlige tidsrom må falle på `startDay` og `endDay` i regelens `workingHoursTimezone`, ellers avvises skrivingen med en `400` som nevner tidsrommet og gir et tidspunkt på den nevnte dagen som kan sendes. En dag som utelates, fylles ut fra tiden, og en ny `workingHoursTimezone` som skrives uten arbeidstiden, beholder arbeidstiden på sin klokke, slik skjemaet gjør. En oppgradering av OneUptime flyttet hvert lagret tidsrom der tidene falt på en annen dag enn den det nevnte, og ikke på den dagen i noen tidssone, over til dagen det nevner, på samme klokkeslett, og sa det i feeden til hver vaktpolicy som regelen tilkaller. Et tidsrom som en tidssone kunne forklare, ble stående uendret, så det tilkaller som før: regelen viser **Arbeidstid å sjekke** under navnet, og skjemaet forteller hva tidsrommet ble lagret som. Velg dagene du mener, og lagre deretter regelen.

En regel tilkaller personene i policyene sine for å håndtere varselet: Den som bekrefter tilkallingen, bekrefter varselet. For å holde et team orientert mens et annet håndterer det, svarer du **Observatører** på **Tilkall personene i disse policyene som** under **Flere felt**. Tilkallingen deres sier at de er observatører, og bekrefter de den, sier det bare at de har sett den: Varselet blir ikke bekreftet, og ingen andres tilkalling stopper. Tilkallingen deres fortsetter til en av dem svarer eller varselet er løst, og i listen sier regelen under navnet at den tilkaller som observatører. En policy som én samsvarende regel tilkaller for å håndtere varselet og en annen som observatører, tilkaller for å håndtere det.

En regel kan tilhøre team. **Ansvarlige team** under **Flere felt** forbeholder den teamene du velger: bare medlemmene deres og Prosjektadministratorer kan redigere eller slette den, og alle andre som ser regler, ser den skrivebeskyttet. En regel som ikke tilhører noe team, kan endres av alle som kan redigere vaktregler, og episoderegler kan også tilhøre team. Se [Regler som tilhører team](/docs/permissions/index#regler-som-tilhører-team).

## Hendelsesregler

**Varsler → Regler → Hendelsesregler** gjør selv varsler om til hendelser. Den første regelen som samsvarer med et nytt varsel, ovenfra og ned i listen, erklærer en hendelse ut fra det, slik **Erklær hendelse** på varselets side ville gjort, og knytter varselet til den. Hendelsen starter med varselets eiere som sine eiere, og de får beskjed om den én gang, gjennom varslingen **Hendelse opprettet**.

:::steps
### Velg ut varslene

Under **Treff** samsvarer **Alle varsler**, som en ny regel starter med, med hvert nytt varsel. For å snevre den inn velger du **Bare varsler som oppfyller betingelsene** og legger til betingelsene et varsel må oppfylle.

### Beskriv hendelsen

Under **Hendelse** velger du **Hendelsesalvor**, eller lar feltet stå tomt for å gi hver hendelse alvoret som svarer til varselets. Sett **Declare After (Minutes)** over 0 for bare å erklære hendelsen hvis varselet fortsatt er uløst da. Regelens **Navn** følger alvoret, for eksempel "Declare SEV1 incidents", til du skriver inn ditt eget. Opprett så regelen.
:::

Hendelsen får varselets tittel, beskrivelse, monitor, berørte ressurser og etiketter, og er privat når varselet er det. Deretter kjører hendelsens egne regler som for enhver ny hendelse, så vaktreglene dens avgjør hvem som tilkalles. Et varsel som løses før ventetiden er over, blir aldri en hendelse, og et varsel som allerede er knyttet til en hendelse, blir latt være. **Vis på statussider**, under **Flere felt**, avgjør om hendelsen vises på statussidene som viser monitoren dens.

## Eier- og etikettregler

**Eierregler** legger til eierbrukere og -team på nye varsler som samsvarer, og **Etikettregler** legger til etiketter. Å opprette en tar to trinn: **Treff**, betingelsene, og deretter **Eiere** eller **Etiketter**, det regelen legger til. Regelens **Navn** følger det du velger, til du skriver ditt eget.

- **En regel kan arve.** Sammenfoldet under **Arv eiere** eller **Arv etiketter** gir seks brytere eierne eller etikettene videre fra varselets monitor, verter, Kubernetes-klynger, Docker-verter, Podman-verter og tjenester. Episoderegler har ingen slike brytere. En eierregels **Arv eiere** slutter med **Oppretterens team**: av teamene som står der, blir hvert team som personen som oppretter varselet, er med i, også eier.
- **En ny regel må legge til noe**: Velg minst én eier eller etikett, eller slå på en bryter. På en eierregel for hendelser eller varsler holder det også med et team under **Oppretterens team**.
- **Varsle eiere**, under **Flere felt** i en eierregel, avgjør om personene som legges til, får beskjed.

[Etikett- og eierregler](/docs/configuration/label-and-owner-rules) går gjennom skjemaet trinn for trinn for alle typer ressurser.

## Personvern- og runbook-regler

**Personvernregler** gjør nye varsler som samsvarer, private før noe annet kjører: Bare eierne deres og Prosjektadministratorer og Prosjekteiere kan se dem. En regel har to trinn: **Treff**, varslene den gjør private, og deretter **Navn**, allerede fylt ut som "Gjør varsler private". Se [Private varsler](/docs/alerts/index#private-varsler).

**Runbook-regler** starter en runbook når et nytt varsel samsvarer, med mindre varselet ble opprettet løst. Se [Runbook-regler](/docs/runbooks/rules).

## Påminnelsesregler

**Varsler → Regler → Påminnelsesregler** minner et varsels eiere på det så lenge det er åpent. Hvert nytt varsel får den første regelen som samsvarer, ovenfra og ned i listen.

:::steps
### Velg hvilke varsler det skal minnes om

Klikk på **Opprett Alert Reminder Rule**. Under **Treff** lar du **Alle varsler** være valgt for å minne om hvert varsel, eller du velger **Bare varsler som oppfyller betingelsene** og deretter **Alvorlighetsgrader for varsler** og **Etiketter** den gjelder for.

### Angi intervallet

Under **Påminnelser** angir du **Påminnelsesintervall (minutter)**, hvor ofte eierne minnes på, og **Stopp påminnelser når**: **Løst**, standarden, eller **Bekreftet**. **Navn** følger begge, for eksempel "Påminn hver 30 minutter til løst", til du skriver inn ditt eget. Opprett deretter regelen.
:::

Eiere får hver påminnelse som **Påminnelse om varsel**, som er slått på via e-post som standard. Et varsels regel samsvares på nytt når alvorlighetsgraden eller etikettene endres. For å stoppe påminnelsene for ett varsel slår du av **Send påminnelser** på siden **Innstillinger**; den lagrer i det øyeblikket du slår den om.

## Innstillinger

### Notatmaler

**Varsler → Innstillinger → Maler og felt → Notatmaler** inneholder ferdig tekst for private notater. Kortet **Maler for private notater for varsler** viser dem; **Opprett Notatmal for varsler** ber om **Malnavn**, **Malbeskrivelse** og **Notat**. En mal tilbys når noen skriver et privat notat på et varsel eller en episode, og når de bekrefter eller løser en, og teksten kan redigeres før den publiseres. Notatmaler for varsler er ren tekst: I motsetning til notatmaler for hendelser fyller de ikke ut noen variabler.

### Egendefinerte felt

**Varsler → Innstillinger → Maler og felt → Egendefinerte felt** legger til dine egne felt på hvert varsel, for eksempel et kundenivå eller en sakshenvisning. Fyll dem ut på varselets side **Egendefinerte felt**, eller via API-et som `customFields`. Et felt kan kopiere verdien sin fra et egendefinert felt på en monitor i stedet for å skrives inn: se [Felt som kopieres fra en monitor](/docs/incidents/settings#felt-som-kopieres-fra-en-monitor), som fungerer på samme måte for varsler.

### Målinger

**Varsler → Innstillinger → Maler og felt → Målinger** måler hvor lang tid ting tar for hvert varsel. Velg **Tid til bekreftelse** eller **Tid til løsning**, eller to egne tidspunkter, for eksempel når **Varselet blir opprettet**, og når det går inn i en tilstand du velger. Hver måling vises på varselets side og i diagrammer som `oneuptime.alert.measurement.<key>`. Se [Målinger](/docs/incidents/settings#målinger), som fungerer på samme måte for varsler.

**Tid til bekreftelse etter tilkalling** teller fra **Noen blir tilkalt for første gang**, når en vaktpolicy eller en direkte tilkalling første gang ga noen beskjed om varselet, i stedet for fra tidspunktet det ble opprettet: et varsel som oppstår om natten, men først fører til en tilkalling om morgenen, får ikke natten regnet med. Et varsel der ingen ble tilkalt, har ingen verdi. Se [Tid til bekreftelse etter tilkalling](/docs/incidents/settings#tid-til-bekreftelse-etter-tilkalling).

### Medlemskap i episoder

**Varsler → Innstillinger → Maler og felt → Medlemskap i episoder** avgjør om et varsel kan være i mer enn én episode. Slå på **Et varsel kan bare være i én episode**, så blir et varsel som er i en episode, ikke lagt til i noen annen, verken fra dashbordet eller via API-et, en arbeidsflyt eller en grupperingsregel, før det er tatt ut av den episoden. Bryteren er slått av til du slår den på, og bare Prosjekteiere og Prosjektadministratorer kan endre den. Å slå den på tar ikke noe varsel ut av en episode. Se [Én episode per hendelse](/docs/incidents/episodes#én-episode-per-hendelse), som fungerer på samme måte for varsler.

### Nummerering

**Varsler → Innstillinger → Nummerering** angir teksten foran varsel- og episodenumre: `ALT-` og `AE-` i et nytt prosjekt, eller `#` uten prefiks. **Oppdater** åpner **Nummerprefiks for varsel** og **Nummerprefiks for varselepisode**, med en forhåndsvisning mens du skriver. Bare varsler og episoder som opprettes etterpå, får det nye prefikset. Reglene for et prefiks står under [Nummerprefikser](/docs/incidents/settings#nummerprefikser).

Kortet **Neste nummer** under setter nummeret det neste varselet og den neste episoden får, for å fortsette numrene fra et annet verktøy: **Oppdater** åpner **Neste varselnummer** og **Neste nummer for varselepisode**, hver høyere enn det høyeste så langt. Se [Neste numre](/docs/incidents/settings#neste-numre).

### Dataoppbevaring

**Varsler → Innstillinger → Dataoppbevaring** sletter varsler når de har vært løst lenge nok, slik [Dataoppbevaring](/docs/incidents/settings#dataoppbevaring) gjør for hendelser. Kortet **Løste varsler** spør om **Slett etter**, **Aldri** til du velger en periode, og ber om bekreftelse før mer slettes, med **Slett gamle varsler**, og sier samtidig hvor mange varsler det sletter nå. Et varsel slettes med tidslinjen, notatene og filene som er lagt ved dem, med mindre noe annet fortsatt bruker en fil. Et varsel blir værende så lenge det ikke er løst, så lenge det er i en episode som fortsatt er åpen eller ble løst for kortere tid siden, og så lenge en hendelse det er knyttet til, blir værende. Bare Prosjekteiere og Prosjektadministratorer kan endre den; i API-et er det prosjektets `alertRetentionInDays`. På en selvdriftet server kan en hovedadministrator holde alle prosjekter til en grense og velge hva nye prosjekter starter med: se [En grense for hele serveren](/docs/incidents/settings#en-grense-for-hele-serveren).

> [!NOTE]
> På OneUptime Cloud krever notatmaler og egendefinerte felt planen **Growth** eller høyere.

## Arbeidsflyter

Hver varselmodell har arbeidsflytutløsere og -handlinger oppkalt etter seg: **Ved oppretting: Varsel**, **Ved oppdatering: Varsel**, **Ved oppretting eller oppdatering: Varsel** og **Ved sletting: Varsel**, det samme for **Varselsepisode**, **Tilstandstidslinje for varsel** og de andre, og handlinger som **Opprett Varsel (én post)** og **Oppdater Varsel (én post)**. Definisjonene av egendefinerte felt for varsler er det eneste unntaket: De har ingen arbeidsflytutløsere. Se [Oversikt over arbeidsflyter](/docs/workflows/index).

## Hvem som kan endre dem

Regler, egendefinerte felt og målinger krever en Prosjekteier eller Prosjektadministrator, eller en egendefinert rolle med regelens egen tillatelse. **Varselmedlem** jobber med varsler og episoder, notatene deres, eiere og tilstandstidslinjer og notatmaler, og **Varseladministrator** administrerer i tillegg varseltilstander og alvorlighetsgrader. Se [Brukere, team og tillatelser](/docs/permissions/index).

## Neste steg

:::cards
- [Varselepisoder og grupperingsregler](/docs/alerts/episodes): Grupperingsreglene i dybden.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hva som skjer når en vaktregel kjører en policy.
- [Etikett- og eierregler](/docs/configuration/label-and-owner-rules): Regelskjemaet trinn for trinn.
- [AI SRE](/docs/ai/ai-sre): Undersøk og rett nye varsler av seg selv.
:::
