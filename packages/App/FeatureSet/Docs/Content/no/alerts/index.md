# Varsler – Oversikt

Et varsel gjør teamet ditt oppmerksom på et problem som bør undersøkes før brukerne dine merker det: en disk som holder på å bli full, et sertifikat som snart utløper, en feilrate som sniker seg oppover. Varselet kan tilkalle den som har vakt og gi eierne beskjed, men det vises aldri på en statusside og gir aldri abonnentene dine beskjed. Denne siden forklarer hvor varsler kommer fra, hvor de finnes i dashbordet, og hvordan teamet ditt jobber med dem. Usikker på om et problem er et varsel eller en hendelse? [Hvilken skal jeg bruke?](/docs/introduction/which-one#hendelse-varsel-eller-en-annen-type-problem) stiller dem opp side om side.

:::cards
- [Varsler og hendelser](#varsler-og-hendelser): Hva et problem bør være, og hvordan de to henger sammen.
- [Hvor varsler kommer fra](#hvor-varsler-kommer-fra): Monitorer, SLO-er, chat, Spør AI, API-et eller manuelt.
- [Opprett et varsel manuelt](#opprett-et-varsel-manuelt): To trinn i dashbordet.
- [Svar på et varsel](#svar-på-et-varsel): Bekreft det, løs det eller erklær en hendelse.
:::

## Slik fungerer det

De fleste varsler utløses av en monitor der kriteriene samsvarer. Noen kommer fra en SLO som bruker opp feilbudsjettet sitt, en sikkerhetsregel, en tilkalling sendt fra Slack eller Microsoft Teams, Spør AI, eller en person. Uansett hvordan det kommer inn, er et varsel den samme posten, og de samme reglene kjører på det.

```mermaid title="Fra et signal til menneskene som håndterer det"
flowchart TB
    sources["Monitorer, SLO-er, chat,<br/>API-et eller en person"] --> alert["Nytt varsel"]
    alert --> rules["Varselregler kjører"]
    rules --> people["Vakten tilkalt,<br/>eiere varslet"]
    rules --> episode["Gruppert i<br/>en episode"]
```

- **Regler former det.** Personvern-, eier-, etikett- og vaktregler kjører i det øyeblikket et varsel opprettes, og runbook-regler starter prosedyrene som samsvarer. Se [Varselregler og innstillinger](/docs/alerts/settings).
- **Vaktpolicyer tilkaller mennesker.** Policyene varselet nevner, pluss dem vaktreglene legger til, tilkaller personene sine til noen bekrefter varselet.
- **Episoder samler støyen.** En grupperingsregel samler relaterte varsler i én episode, slik at tjue varsler fra ett avbrudd blir én oppgave. Se [Varselepisoder og grupperingsregler](/docs/alerts/episodes).

## Varsler og hendelser

Begge registrerer et problem, og begge kan tilkalle den som har vakt. Forskjellen er hvem problemet rammer.

|                              | Varsel                                                 | Hendelse                                          |
| ---------------------------- | ------------------------------------------------------ | ------------------------------------------------- |
| **Hva det er**               | Et problem teamet ditt bør undersøke før brukerne rammes | Et problem som rammer brukerne dine, som et avbrudd |
| **På statussider**           | Aldri                                                  | Kan vises og gir abonnenter beskjed               |
| **Notater**                  | Private notater, bare for de som kan se varselet                  | Offentlige notater for kunder og private notater  |
| **Starttilstander**          | **Identifisert**, **Bekreftet**, **Løst**                | **Identifisert**, **Bekreftet**, **Løst**           |
| **Startalvorlighetsgrader**  | **Høy**, **Lav**                                      | Critical Incident, Major Incident, Minor Incident |
| **Numre i et nytt prosjekt** | `ALT-42` og `AE-42` for episoder                       | `INC-42` og `IE-42` for episoder                  |

Utløs et varsel når teamet ditt bør se på noe før noen utenfor merker det, og erklær en hendelse når brukerne rammes. Viser det seg at et varsel er en del av et avbrudd, kan du erklære en hendelse fra det eller knytte det til hendelsen som forklarer det: se [Koblede varsler](/docs/incidents/linked-alerts).

## Hvor varsler kommer fra

- **Kriteriene til en monitor.** Under **Handlinger** for et kriterium slår du på **Når filtre samsvarer, opprett et varsel.** og fyller ut varselet det oppretter: **Varseltittel** og **Alvorlighetsgrad**, deretter, hver for seg sammenfoldet, **Beskrivelse**, **Eierskap og etiketter**, **Vakt** og **Flere felt**, som inneholder **Løs varsel automatisk**, **Privat varsel** og **Utbedringsnotater**. Et kriterium holder ett åpent varsel om gangen, ett per serie på en monitor som grupperer etter et felt, og **Løs varsel automatisk** løser det når kriteriet slutter å samsvare. Se [Opprett en monitor](/docs/monitor/create-monitor) og [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating).
- **Manuelt.** Klikk på **Opprett varsel** i varsellisten, eller på fanen **Varsler** for en monitor, en vert, en nettverksenhet eller en annen ressurs, som velger den ressursen for deg. Se [Opprett et varsel manuelt](#opprett-et-varsel-manuelt).
- **Spør AI.** Be om et varsel i [Spør AI](/docs/ai/ask-ai): den oppretter det som deg, knyttet til ressursen du spurte fra siden til, for eksempel en verts. For å registrere et problem som noen allerede tar seg av, eller som allerede er over, ber du om det bekreftet eller løst: det starter i den tilstanden og tilkaller ingen. Se [Opprettet allerede bekreftet eller løst](#opprettet-allerede-bekreftet-eller-løst).
- **Forbruksraten til en SLO.** En forbruksrateregel kan opprette et varsel når en SLO bruker feilbudsjettet sitt for raskt. Se [Forbruksratevarsler og -hendelser](/docs/slo/burn-rate-alerts).
- **Nettverkslokasjoner og sikkerhetshendelser.** En nettverkslokasjon som er satt til å varsle når den er usunn, åpner et varsel når den samlede helsestatusen ikke lenger er operativ, og deteksjonsreglene dine for sikkerhetshendelser åpner også varsler. Se [Nettverkslokasjoner (samlet helsestatus og oppetid)](/docs/monitor/network-sites) og [Sikkerhetshendelser (SIEM)](/docs/telemetry/security-events).
- **En tilkalling.** `/oneuptime page` i Slack eller Microsoft Teams, overalt unntatt i en hendelses eller et varsels egen kanal, åpner et varsel med meldingen din som tittel og tilkaller personene du nevner. Tilkallingsblokkene i en arbeidsflyt gjør det samme med tittelen og meldingen du gir dem. Se [Tilkall noen fra Slack](/docs/workspace-connections/slack#tilkall-noen-fra-slack) og [Paging](/docs/workflows/components#paging).
- **API-et, Terraform og arbeidsflyter.** Varsler er en vanlig ressurs: `/api/alert`, Terraform-ressursen `oneuptime_alert` og trinnet **Opprett Varsel (én post)** i en arbeidsflyt.

## Hvor varsler finnes i dashbordet

Åpne **Varsler** fra menyen **Produkter** i topplinjen. Varsellisten ligger på `/dashboard/{projectId}/alerts`, og sidemenyen inneholder alt om varsler:

| Seksjon           | Hva du gjør der                                                                                                           |
| ----------------- | ------------------------------------------------------------------------------------------------------------------------- |
| **Varsler**       | **Alle varsler** og **Aktive varsler**, der det røde merket teller varslene som ikke er løst ennå.                          |
| **Episoder** | **Alle episoder** og **Aktive episoder**: relaterte varsler samlet i ett problem å jobbe med. |
| **KI**            | **Innsikt**, **Aktivitet** og **Innstillinger**: hva OneUptime AI har lært av varslene dine, alt den har gjort, og hva den har lov til. |
| **Arbeidsområde** | **Slack**, **Microsoft Teams**, **Mattermost** og **Matrix**, avhengig av hva prosjektet har koblet til, eller **Koble til et arbeidsområde** når det ikke har noen av dem. |
| **Regler** | **Alle regler**, **Grupperingsregler**, **Vaktregler**, **Hendelsesregler**, **Eierregler**, **Runbook-regler**, **Personvernregler**, **Etikettregler**, **Påminnelsesregler**, **Revisjonslogger**. |
| **Innstillinger** | **Tilstander og alvorlighetsgrad**, **Maler og felt**, **Nummerering**, **Dataoppbevaring**. |

**Varsler** og **Episoder** er åpne; **KI**, **Arbeidsområde**, **Regler**, **Innstillinger** og **Utvikler** starter sammenfoldet, og en seksjon åpner seg selv når du er på en av sidene i den. Konfigurasjonen av varsler ligger her, ikke i **Prosjektinnstillinger**.

Listen viser **Varselnummer**, **Tittel**, **Tilstand**, **Alvorlighetsgrad**, **Bekreftet av** (hvem som gjorde det, med tidspunktet under pekeren), **Berørte ressurser** (tilknyttet infrastruktur eller tjenester, eller varselets monitor hvis ingen er tilknyttet), **Opprettet**, **Løst** (når det ble løst; kolonnen er skjult til du slår den på under **Kolonner** i menyen **⋯** på listen), **Varighet**, **Episode**, **Etiketter** og **Eiere**. Velg varsler for å handle på flere samtidig: **Bekreft**, **Løs**, **Endre tilstand**, **Endre alvorlighetsgrad**, **Tildel til meg**, **Legg til eier**, **Fjern eier**, **Legg til etiketter**, **Fjern etiketter**, **Knytt til en hendelse**, **Erklær hendelse** eller slett dem.

Menyen **⋯** på slutten av raden til hvert varsel gjør det samme for bare det varselet: **Bekreft** og **Løs** så lenge varselet kan ta det steget, **Endre tilstand**, **Endre alvorlighetsgrad**, **Tildel til meg** til du eier det, og **Legg til eier** for å gi det videre til noen andre.

## Opprett et varsel manuelt

:::steps
### Åpne skjemaet

Gå til **Varsler → Alle varsler**, og klikk på **Opprett varsel**. Skjemaet **Opprett nytt varsel** åpner på det første trinnet, **Varseldetaljer**.

### Beskriv varselet

Fyll ut **Tittel**, og velg en **Varselsalvor**; begge er påkrevd. Legg til en **Beskrivelse** hvis det hjelper. Under **Flere felt**, sammenfoldet, kan du velge en **Innledende tilstand**, legge til **Etiketter** eller slå på **Privat varsel**. Der venter også **Eiere**: du blir uansett eier av varselet du oppretter, og hvert team du er medlem av, er bare ett klikk unna under velgeren. En master-admin, som driver hele installasjonen, er det eneste unntaket: vedkommende blir ikke eier av det vedkommende oppretter.

### Velg hva det berører, og hvem som tilkalles

Klikk på **Neste** for å komme til **Ressurser og vakt**. Velg **Monitor** det gjelder, og eventuelle **Andre berørte ressurser**, som verter, nettverksenheter, Kubernetes-klynger eller tjenester. Under **Vaktpolicy** velger du policyene som skal kjøre når varselet opprettes.

### Opprett det

Klikk på **Neste** for å se gjennom sammendraget og deretter på **Opprett varsel**. Varselets egen side åpnes, og reglene begynner å kjøre. I sammendraget nevner raden **Eiere** hver eierregel som vil legge til noen, og hvem: se [Hvem som eier den](/docs/incidents/declaring-incidents#hvem-som-eier-den).
:::

Lar du **Innledende tilstand** stå tom, starter varselet der alle nye varsler gjør: i opprettelsestilstanden din, **Identifisert** i et nytt prosjekt. Velger du en senere tilstand, registrerer du et varsel som noen allerede håndterer, eller som allerede er over; se [Opprettet allerede bekreftet eller løst](#opprettet-allerede-bekreftet-eller-løst).

## Hva som skjer når et varsel opprettes

I det øyeblikket et varsel opprettes, går OneUptime gjennom disse trinnene, i denne rekkefølgen:

1. **Det får et nummer og en tilstand.** Varselnummeret kommer fra en teller per prosjekt og vises med prefikset ditt (`ALT-42`). Varselet starter i opprettelsestilstanden din, med mindre skjemaet, API-et, en arbeidsflyt eller Spør AI valgte en annen.
2. **Personvernregler kjører først**, slik at alt etter dem vet om varselet er privat.
3. **Eiere og etiketter legges til**: de som monitorens kriterier eller forespørselen nevner, deretter de fra samsvarende eier- og etikettregler.
4. **Vaktregler legger til policyene sine**, deretter starter runbook-regler de samsvarende runbookene.
5. **Grupperingsregler legger det i en episode**, når en av dem samsvarer. Se [Varselepisoder og grupperingsregler](/docs/alerts/episodes).
6. **Vaktpolicyer kjører.** Hver policy på varselet tilkaller personene sine parallelt; at én feiler, stopper ikke de andre. Deretter erklærer den første samsvarende hendelsesregelen en hendelse ut fra varselet, med en gang eller når ventetiden er over.
7. **Feeden og chatverktøyene dine får vite om det.** En oppføring **Varsel opprettet** skrives i **Varselsfeed** som feedens første oppføring, og kanalene som Slack- og Microsoft Teams-reglene dine nevner, får beskjed; en regel kan opprette en kanal for varselet. Reglene ser eierne og etikettene varselet ble opprettet med, så en regel som spør hvem som eier et varsel, eller hvilke etiketter det har, publiserer det også. Det som er sagt om varselet i mellomtiden, for eksempel eierne som nettopp ble lagt til og hvem som ble tilkalt, kommer etter **Varsel opprettet** i de kanalene. Tilkallingen venter aldri på Slack eller Microsoft Teams: når de er trege, er det bare disse meldingene som kommer sent, og en kanal opprettet for varselet legger til personene som allerede er tilkalt, når regelen dens legger til folk på vakt.
8. **Påminnelser planlegges**, når en påminnelsesregel samsvarer, og **OneUptime AI** undersøker varselet når **Undersøk nye varsler** er slått på under **Varsler → KI → Innstillinger**, og retter det når **Rett nye varsler automatisk** er slått på. Se [AI SRE](/docs/ai/ai-sre).

En bakgrunnsjobb gir varselets eiere beskjed omtrent ett minutt etter at det er opprettet, alle eierne det har da, og arbeidsflytutløseren **Ved oppretting: Varsel** starter alle arbeidsflyter som bygger på den.

Trinn 1 til 6 kjøres med en gang, på serveren som mottok opprettelsen. Trinn 7 og 8 kjøres i en bakgrunnsjobb, og hver arbeider kjører et fast antall slike jobber om gangen (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 som standard). I en storm av varsler venter de på tur i køen, og et prosjekt med færre nye varsler går først. Et varsel som er løst før jobben kjøres, får ingen egen kanal; meldingen **Varsel opprettet** går likevel til kanalene reglene dine nevner. Stopper den serveren før tilkallingene er ferdige, tar jobben over omtrent ett minutt senere. Den kjører hvert trinn som ikke ble ferdig, og ingenting kjøres to ganger: en policy som allerede har tilkalt, tilkaller ikke igjen.

For å gjøre personer og team til varselets eiere idet det opprettes, slik at denne beskjeden når dem og ikke Prosjekteiere, gir du dem med opprettelsen: over API-et sender du id-ene deres i `miscDataProps`, som `{ "ownerUsers": ["<user id>"], "ownerTeams": ["<team id>"] }`, med `POST /api/alert`; i en arbeidsflyt velger du dem under **Eierbrukere** og **Eierteam** i **Opprett Varsel (én post)**; over MCP gir du `ownerUsers` og `ownerTeams` til `create_alert`. En forespørsel der avsenderen ikke kan legge til de eierne, avvises før noe lagres. Eiere som en egen forespørsel legger til etter opprettelsen, får bare høre om det hvis de er lagt til innen det minuttet.

### Opprettet allerede bekreftet eller løst

Et varsel som starter i en senere tilstand, registrerer et problem som noen allerede tar seg av, så det behandles ikke som en ny nødsituasjon:

- **I eller etter bekreftet-tilstanden din** kjører ingen vaktpolicy. Varselet beholder policyene sine, og feeden sier på én linje hvorfor ingen ble tilkalt. Det kan bli med i en åpen episode, men åpner aldri en, for det ville tilkalle via episodens policyer.
- **I eller etter løst-tilstanden din** er varselet over: Det grupperes ikke i en episode, ingen runbook, automatisk utbedring eller hendelsesregel virker på det, OneUptime AI undersøker det ikke, og ingen Slack- eller Microsoft Teams-kanal opprettes for det.

Reglene, eierne, feeden og den første tilstanden skjer likevel i begge tilfeller. Hendelser følger samme regel: se [Erklært allerede bekreftet eller løst](/docs/incidents/declaring-incidents#erklært-allerede-bekreftet-eller-løst).

## Svar på et varsel

Åpne varselet. Toppen viser tilstanden, alvorlighetsgraden, hvor lenge det har vart, eierne og monitoren og episoden det hører til, med knappene neste steg trenger:

- **Bekreft** sier at noen tar seg av det. Det hindrer varselets vaktpolicyer i å tilkalle neste nivå.
- **Løs** lukker det. Varselet forlater **Aktive varsler**, og påminnelsene stopper.
- **Merk som {{state}}** flytter det til en egen tilstand, som "Under undersøkelse". Det er hovedknappen når den tilstanden er den neste i rekkefølgen din; pilen på hovedknappen viser de andre tilstandene.
- **Erklær hendelse** åpner en ny hendelse, forhåndsutfylt fra varselet, når det viser seg at problemet rammer brukerne. Se [Koblede varsler](/docs/incidents/linked-alerts).

Et bytte til en annen tilstand ber deg bekrefte, med et valgfritt privat notat sammenfoldet under **Legg til et privat notat**. Når du løser det fra toppen, er også **Legg til rotårsaken** sammenfoldet: hvorfor det skjedde, som blir varselets rotårsak, og som undersøkelsen til OneUptime AI måles mot. Hva hver tilstand gjør, står på [Varseltilstander og alvorlighetsgrader](/docs/alerts/states-and-severities).

Mens du jobber med det, skriver du ned det du lærer som **Private notater**, fyller ut sidene **Rotårsak** og **Utbedring** og legger til **Eiere**. Menyen **Handlinger** i **Varselsfeed** kjører også en runbook med **Kjør runbook**, eller tilkaller flere personer med **Kjør vaktpolicy**.

## Hva hver side av et varsel viser

| Seksjon i sidemenyen | Sider                                                                                                       |
| -------------------- | ----------------------------------------------------------------------------------------------------------- |
| **Oversikt** | **Oversikt** og **Tilstandstidslinje** |
| **Undersøkelse** | **Beskrivelse**, **Rotårsak**, **Utbedring**, **Runbooks**, **Tilknyttede hendelser**, **Private notater** |
| **Team** | **Vaktutførelser** og **Eiere**: hvem som ble tilkalt for varselet, og hvem som eier det |
| **Varslinger**           | **Varslingslogger** og **KI-aktivitet**: hver melding som er sendt om varselet, og alt AI har gjort for det      |
| **Utvikler**         | **Terraform**, **Crossplane**, **API**, **CLI** og **AI-assistenter**: varselet styrt fra kode                              |
| **Avansert** | **Egendefinerte felt**, **Innstillinger**, **Revisjonslogger**, **Slett varsel** |

**Oversikt**, **Undersøkelse** og **Team** er åpne; de andre seksjonene er sammenfoldet til du klikker på dem.

- **Oversikt** — raden av tilstander i toppen viser hvor langt varselet har kommet: under hver tilstand det har nådd, når det var, hvem eller hva som flyttet det dit og hvor lenge etter at det ble opprettet. Hvor lenge det har vart, står ved siden av alvorlighetsgraden, og under tilstandene står varselets **Eiere**, team først, og episoden. Kortet **Hva som skjedde** står øverst på siden — varselets beskrivelse og **Rotårsak** — deretter kortet **OneUptime AI** med **Spør OneUptime AI** nederst, og **Varselsfeed** registrerer alt som skjedde med varselet. Når en monitor har opprettet varselet, nevner **Evalueringsdetaljer** under rotårsaken filtrene som samsvarte, og hva hvert fant, og **Vis detaljer** legger til et utdrag av svaret og selve kontrollen. Se [Hva en hendelse eller et varsel tar vare på av kontrollen](/docs/monitor/criteria-and-statuses#hva-en-hendelse-eller-et-varsel-tar-vare-på-av-kontrollen). Når en målingsmonitor har opprettet varselet, viser telemetrikortet målingene monitoren overvåket rundt starten av varselet, med verdien monitoren sammenlignet dem med tegnet som en linje og varselets egne øyeblikk merket: velg et annet tidsrom, dra over et diagram for å zoome inn, eller bytt og legg til målinger rett der, og de andre fanene følger det samme tidsrommet. Når en logg-, spor- eller unntaksmonitor har opprettet det, viser kortet det monitorens spørring fant i vinduet den evaluerte: velg et annet tidsrom rundt varselet, eller ditt eget, og alle fanene følger; dra over volumdiagrammet for å zoome inn, og **Tilbakestill** går tilbake til det monitoren så. Ved siden av står kortet **Berørte ressurser** med monitoren først, kortet **Varseldetaljer** og varselets målinger.
- **Tilstandstidslinje** — hver tilstand varselet har vært i, når og hvor lenge. Se [Tilstandstidslinjen](/docs/alerts/states-and-severities#tilstandstidslinjen).
- **Beskrivelse**, **Rotårsak**, **Utbedring** — tre Markdown-sider. Siden Rotårsak viser også målingene bak varselet, slik oversiktens telemetrikort gjør, så du kan lese dem over et hvilket som helst tidsrom rundt varselet mens du skriver ned hvorfor det ble utløst. Når varselet ikke har tatt vare på et øyeblikksbilde av en målingskontroll (et som er opprettet for hånd på en målingsmonitor, for eksempel), viser siden målingene til den monitoren slik monitoren leser dem nå, og sier fra om det.
- **Tilknyttede hendelser** — hendelsene varselet er en del av, med **Knytt til hendelsen** og **Erklær hendelse**.
- **Innstillinger** — **Hvem kan se dette varselet** med bryteren **Privat varsel**, og **Påminnelser** med **Send påminnelser**. Hver bryter lagrer i det øyeblikket du slår den om.

## Private varsler

Et privat varsel ses bare av eierne, det vil si eierbrukerne og medlemmene av eierteamene, og av Prosjektadministratorer og Prosjekteiere. Ingen andre i prosjektet kan åpne det.

Gjør et varsel privat med **Privat varsel** under **Flere felt** i opprettelsesskjemaet eller i kriteriene til en monitor, med **Varsler → Regler → Personvernregler**, eller senere på siden **Innstillinger**, som spør **Gjøre dette varselet privat?** før varselet skjules. Er du ikke en av disse personene, mister du også selv tilgangen.

En episode som et privat varsel åpner, er ikke privat, så den viser aldri varselets tittel eller beskrivelse: Der tittelen eller beskrivelsen ville inneholdt dem, står det "Private alert".

## Hvem som får vite om et varsel

- **Vakten.** Varselets vaktpolicyer tilkaller personene sine, hver på den måten de har satt det opp under **Brukerinnstillinger → Slik når man meg** på fanen **Varsler**. Den som svarer på tilkallingen, bekrefter varselet, og tilkallingen stopper.
- **Eierne.** På e-post, med mindre de har valgt andre kanaler under **Brukerinnstillinger → Varslingsinnstillinger** på fanen **Varsler**: **Varsel opprettet**, **Varseltilstand endret** og **Påminnelse om varsel** er slått på som standard, og **Varselnotat publisert** og **Lagt til som varseleier** er slått av til noen slår dem på. Et varsel uten eiere gir i stedet Prosjekteiere beskjed. Den som varselets vakttilkalling allerede har nådd, får ikke beskjed på nytt om at det er opprettet. Stopper OneUptime mens den sender et varsel, får personene den ennå ikke hadde nådd, det når OneUptime er tilbake, noen minutter forsinket, og ingen får det to ganger.
- **Chatverktøyene dine.** **Varsler → Arbeidsområde** inneholder Slack- og Microsoft Teams-reglene som legger ut varsler og episoder i kanaler. Se [Slack](/docs/workspace-connections/slack) og [Microsoft Teams](/docs/workspace-connections/microsoft-teams).
- **Hvem fikk beskjed.** Et varsels **Oversikt** har et kort, **Hvem fikk beskjed**: hvem OneUptime ga beskjed om varselet, hvordan, og hva som mislyktes, mens det skjedde, én linje per person og kanal, med hver tilkalling og hver varsling under **Vis detaljer**. Det leser på nytt så lenge varselet er åpent, og viser bare det du allerede kan lese: varslinger du ikke kan åpne, telles og nevnes aldri.

## Feilsøking

:::details Ingen ble tilkalt for et nytt varsel
Åpne varselets side **Vaktutførelser**. Er den tom, hadde varselet ingen vaktpolicy: Ingen ble valgt i skjemaet eller i monitorens kriterier, og ingen vaktregel samsvarte. Ble varselet opprettet allerede bekreftet eller løst, sier feeden at ingen ble tilkalt, og hvorfor.
:::

:::details Monitoren feiler fortsatt, men det kommer ikke noe nytt varsel
Et kriterium holder ett åpent varsel om gangen. Til det varselet er løst, legger monitoren ikke til noe nytt for det samme kriteriet. Løs det, eller slå på **Løs varsel automatisk** slik at monitoren løser det når kriteriet slutter å samsvare.
:::

:::details En kollega kan åpne et varsel som jeg ikke finner
Varselet er sannsynligvis privat. Be en Prosjektadministrator om å legge deg til som eier eller slå av **Privat varsel** på varselets side **Innstillinger**.
:::

## Neste steg

:::cards
- [Varseltilstander og alvorlighetsgrader](/docs/alerts/states-and-severities): Hva bekreftelse og løsning gjør, og hvordan du legger til egne tilstander.
- [Varselepisoder og grupperingsregler](/docs/alerts/episodes): Gjør en flom av varsler til én oppgave.
- [Varselregler og innstillinger](/docs/alerts/settings): Tilkall, tildel eiere, sett etiketter og minn på automatisk.
- [Koblede varsler](/docs/incidents/linked-alerts): Knytt varsler til hendelsen som forklarer dem.
:::
