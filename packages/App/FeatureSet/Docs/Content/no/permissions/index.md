# Brukere, team og tillatelser

Alt i OneUptime lever inne i et **prosjekt**. Hvem som kan gjøre hva i prosjektet, kommer an på tre ting: **brukerne** i det, **teamene** brukerne tilhører, og **tillatelsene** som er gitt til teamene.

> [!IMPORTANT]
> **Brukere har aldri tillatelser direkte.** En brukers tilgang er unionen av tillatelsene til alle teamene brukeren tilhører i prosjektet. Vil du endre hva noen kan gjøre, endrer du teammedlemskapet deres eller tillatelsene til teamet.

**Eiere** er en egen idé. En eier er den som har ansvaret for en bestemt ressurs — en monitor, en hendelse, et dashbord. Eiere varsles om ressursene sine, og tillatelser kan om ønskelig snevres inn til «bare det jeg eier».

## Slik fungerer tilgang

```mermaid title="Slik får en person og en API-nøkkel tilgang"
flowchart TB
    User["En bruker<br/>(én konto)"]
    subgraph Project["Et prosjekt"]
        direction TB
        Key["En API-nøkkel"]
        Team["Team"]
        Allow["Tillatte<br/>tillatelser,<br/>hver med<br/>et omfang:<br/>Alle, Eide<br/>eller Etiketter"]
        Block["Blokkerte<br/>tillatelser,<br/>som alltid vinner"]
        KeyRules["Nøkkelens<br/>egne tillatte<br/>og blokkerte<br/>tillatelser"]
        Resources["Overvåkere,<br/>hendelser,<br/>statussider og mer"]
    end
    User -->|"medlem av"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"når"| Resources
    KeyRules -->|"når"| Resources
    Block -.->|"tar bort"| Resources
    Allow ~~~ Block
```

| Begrep | Hva det er |
| --- | --- |
| Bruker | Én OneUptime-konto. Én pålogging, et hvilket som helst antall prosjekter. |
| Prosjekt | Leietakergrensen. Monitorer, hendelser, team og data hører til nøyaktig ett prosjekt. |
| Team | En navngitt gruppe i et prosjekt som bærer tillatelser. |
| Teammedlem | En bruker som er invitert til et team og har godtatt. |
| Tillatelse | Én enkelt evne, f.eks. `CreateProjectMonitor`, eller en rolle som samler mange, f.eks. `MonitorAdmin`. |
| Egendefinert rolle | Et sett tillatelser du gir navn én gang og gir til team og API-nøkler. |
| Omfang | Hvor langt en tillatt rettighet rekker: alle ressurser, bare eide eller bare merkede. |
| Eier | En bruker eller et team som er markert som ansvarlig for én bestemt ressurs. |
| Etikett | Et merke du setter på ressurser, brukt til å begrense tillatelser og til å organisere. |

## Brukere

En brukerkonto er global for OneUptime-instansen — den samme påloggingen virker i alle prosjektene brukeren er invitert til.

En bruker er «i» et prosjekt når vedkommende er medlem av **minst ett team** i det. Det finnes ikke noe eget steg «legg bruker til i prosjekt»: å invitere noen til et prosjekt er å invitere dem til et team.

:::steps
1. Åpne **Brukere** fra menyen **Produkter**, under **Innstillinger**, og klikk på **Inviter bruker**. Listen viser alle i prosjektet og invitasjonsstatusen deres.
2. Skriv inn **E-post**. Den som ennå ikke har en OneUptime-konto, blir også bedt om et **Navn**.
3. Velg **Team**, som avgjør hva personen kan gjøre, og klikk på **Inviter**.
4. Personen godtar via klokken øverst til høyre, på **Prosjektinvitasjoner**, og er med i prosjektet fra da av.
:::

- Invitasjoner oppretter et ventende teammedlem. Brukeren teller først som prosjektmedlem — og får først noen tillatelse — **etter å ha godtatt invitasjonen.** På en selvhostet server som [legger til personer uten invitasjon](/docs/permissions/inviting-people#legg-til-personer-uten-invitasjon), teller brukeren med med en gang.
- **Inviter bruker** starter på prosjektets medlemsteam: teamet som har `ProjectMember` for hele prosjektet, altså **Members** med mindre du har gitt det nytt navn. Velg et annet team for å gi personen mer eller mindre tilgang. Ingenting er valgt når du ikke selv kunne invitert til det teamet — å invitere noen gir dem teamets tillatelser, og du kan bare gi videre tillatelser du selv har — eller når prosjektet ikke har et slikt team. Administratordashbordet starter på det samme teamet overalt der en administrator av instansen legger noen til i et prosjekt: **Inviter bruker** på et prosjekt, **Legg til i prosjekt** på en bruker og på flere brukere samtidig, og prosjektene som er knyttet til en [global SSO-leverandør](/docs/identity/global-sso).
- Fjerner du en bruker fra alle team i et prosjekt, mister vedkommende tilgangen til prosjektet fra neste forespørsel — også mens vedkommende er pålogget. Kontoen og brukerens andre prosjekter berøres ikke. Brukeren tas ut av prosjektets vaktplaner, eskaleringsregler og overstyringer, av rollene i de åpne hendelsene og episodene og av eierne av ressursene; løste hendelser beholder hvem som eide og ledet dem.
- Fjerner du noens tilgang som hovedadministrator i Admin Dashboard på en selvhostet installasjon, mister vedkommende den fra neste forespørsel — også mens vedkommende er pålogget. Vedkommende forblir pålogget og beholder prosjektene vedkommende er medlem av.
- Den som forlater et prosjekt, får ikke lenger varslingene fra det. Personens egne varslingsmetoder, -regler og -innstillinger for prosjektet fjernes sammen med det siste teamet — e-post, SMS, anrop, WhatsApp, Telegram, push, webhook, Slack og Microsoft Teams, e-postsammendraget og e-posten som ennå ikke er sendt, nummeret for innkommende anrop og vaktpåminnelsene —, så den som blir med igjen, starter fra standardinnstillingene. Det som fortsatt nevner personen, som brukeren en regel for innkommende anrop ringer til eller en eier som beholdes på en løst hendelse, varsler ikke lenger personen: ingenting sendes på vegne av et prosjekt til noen som ikke er medlem, og en ventende invitasjon er ennå ikke et medlemskap. Disse stedene viser **Ikke lenger medlem** ved siden av navnet, slik at du kan sette inn en annen. Den som er invitert og ikke har akseptert ennå, viser i stedet **Invitasjon ikke akseptert ennå**. Hvis en overstyring sender noens varsler videre til en person som har forlatt prosjektet, varsles i stedet den som overstyringen dekker. Å forlate prosjektet kobler også fra MCP-klientene personen har koblet til prosjektet, og personens personlige lenke til vaktkalenderen viser deretter en tom kalender. På OneUptime Cloud bekrefter den som kommer tilbake via prosjektets enkel pålogging (SSO), den på nytt fra e-postkassen sin.
- Krever prosjektet SSO og brukeren ennå ikke har autentisert seg via identitetsleverandøren, behandles vedkommende som uautorisert SSO-bruker og ser ingenting før det er gjort. Se [SSO](/docs/identity/sso).
- Med SCIM satt opp kan identitetsleverandøren opprette, oppdatere og fjerne brukere og teammedlemskap automatisk. Se [SCIM](/docs/identity/scim).

## Team

Team er veien tillatelser når frem til mennesker. Hvert nytt prosjekt starter med tre:

| Team | Tillatelse det har | Kan redigeres |
| --- | --- | --- |
| Owners | `ProjectOwner` | Nei. Har alltid minst ett medlem. |
| Admin | `ProjectAdmin` | Nei |
| Members | `ProjectMember` | Ja — dette er et utgangspunkt, endre det fritt |

Teamene **Owners** og **Admin** er bevisst låst: tillatelsene deres kan ikke redigeres, og teamene kan verken slettes eller endre navn. Det er dette som hindrer at et prosjekt låser seg selv ute ved et uhell. Owners-teamet må alltid beholde minst ett medlem.

`ProjectOwner` er det høyeste tilgangsnivået: fakturering, sletting av prosjektet og alt en administrator kan gjøre. `ProjectAdmin` dekker alt bortsett fra fakturering og sletting av prosjektet.

Å slå SMS, telefonanrop, WhatsApp eller Telegram av eller på for prosjektet regnes som fakturering, fordi hver melding koster penger. Bare `ProjectOwner`, rollen `BillingAdmin` (**Faktureringsadministrator**) og tillatelsen `ManageProjectBilling` (**Manage Billing**) kan endre disse bryterne, under **Prosjektinnstillinger > Varslinger > Varslingskanaler** — ikke `ProjectAdmin`.

Å fylle på prosjektets forhåndsbetalte saldoer regnes også som fakturering. På OneUptime Cloud betales SMS, telefonanrop, WhatsApp og Telegram fra saldoen under **Prosjektinnstillinger > Varslinger > Varslingskanaler**, og KI fra AI-kredittene under **Prosjektinnstillinger > KI > AI-kreditter**. Bare en Prosjekteier eller noen med **Manage Billing** kan fylle dem på eller endre **Automatisk påfylling** for dem — ikke en Prosjektadministrator. En melding om en saldo som er i ferd med å gå tom, sier hvem som kan fylle den på, og bare de personene får en knapp **Fyll på saldo** som virker, eller en lenke til siden.

Opprett så mange ekstra team du vil — «Frontend-vakt», «Support», «Skrivebeskyttede revisorer» — og gi hvert av dem tillatelsene det trenger. På OneUptime Cloud krever det Scale-planen å opprette et team og endre tillatelsene til det.

**Å opprette et team** ber om et navn og teamets **Tilgang**, altså hva medlemmene av teamet kan gjøre:

| Tilgang | Hva medlemmene av teamet kan gjøre |
| --- | --- |
| Prosjektadministrator | Opprette, endre og slette alt i prosjektet, også innstillingene. Ikke fakturering, og ikke sletting av prosjektet. |
| Prosjektmedlem | Opprette, endre og slette monitorer, hendelser, statussider og prosjektets andre ressurser. |
| Leser | Lese alt i prosjektet og ikke endre noe. |
| Velg tillatelser senere | Ingenting ennå. Valgt fra start. |

:::steps
1. Åpne **Team** fra menyen **Produkter**, under **Innstillinger**, og klikk på **Opprett team**.
2. Skriv inn teamets **Navn**, og velg dets **Tilgang**. Et navn som et annet team i prosjektet allerede har, avvises uavhengig av store og små bokstaver og mellomrom, slik at hver teamvelger skiller teamene fra hverandre. Beskrivelsen ligger under **Flere felt**.
3. Opprett teamet. Et team med en rolle åpnes på siden **Medlemmer**, klart til å invitere personer; med **Velg tillatelser senere** åpnes det på siden **Tillatelser**, der du legger til en smalere rolle som `IncidentMember`, eller enkelttillatelser.
:::

Rollen du velger, blir teamets første tillatelse, for alle ressursene i prosjektet, så snart teamet finnes — akkurat som om du hadde lagt den til med **Legg til rolle** på teamets side Tillatelser. Du får bare tilbud om rollene du selv har, fordi alle du inviterer til teamet, får tillatelsene dets, og den som kan opprette team, men ikke endre hva de kan gjøre, blir ikke spurt. Kan rollen ikke legges til, opprettes teamet likevel, og en melding over listen lenker til det.

Hvor du finner det: åpne et team fra **Team** for å komme til **Medlemmer** og **Tillatelser**; de egendefinerte rollene og **Blokker tillatelser** ligger under **Flere innstillinger** nederst på siden Tillatelser, der den sammenfoldede overskriften viser hvor mange av hver teamet har. Listen **Team** merker et team som har samme navn som et annet team fra før navn måtte være forskjellige, med **Samme navn som et annet team**, og viser hvor mange det er: sammenlign medlemmene deres, og gi så ett av dem nytt navn med **Gi nytt navn** på raden til teamet.

Siden til et team har kortet **Brukes av**: vaktpolicyene der eskaleringsreglene varsler teamet, og alt teamet eier, fra monitorer og statussider til SLO-er, dashbord, infrastruktur og hendelser. Når du sletter et team, på siden dets eller fra listen, sies dette først: policyene slutter å varsle medlemmene, og teamet eier dem ikke lenger. Det du ikke kan åpne, telles, men navngis ikke.

## Tillatelser

En tillatelse er én evne. Det finnes to måter å dele dem ut på, og begge ligger på teamets fane **Tillatelser**.

### Roller

En rolle samler et helt produktområde på ett av tre nivåer:

- **Admin** — det Member gjør, pluss områdets egen konfigurasjon, som alvorlighetsgrader og tilstander for hendelser og varsler, monitorstatuser og vedlikeholdstilstander.
- **Member** — det daglige arbeidet: opprette, endre og slette områdets ressurser, med notater, eiere og maler. For statussider og vakt gjør Member alt Admin gjør.
- **Viewer** — bare lesing.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` og så videre. Roller er nesten alltid det du vil ha — de forblir riktige etter hvert som OneUptime legger til funksjoner, fordi en ny monitorrelatert tabell legges til de eksisterende monitorrollene i stedet for å kreve en ny tildeling fra deg.

**Legg til rolle** spør først hvor langt rollen rekker. **Hele prosjektet** viser de fire rollene som dekker hele prosjektet — Prosjekteier, Prosjektadministrator, Prosjektmedlem og Leser — hver med en linje om hva den er til. **Ett område** viser områdene, hvert med ikonet til produktet sitt: velg ett, og deretter nivået. **Søk etter roller** finner enhver rolle etter navn, område eller hva den gjør.

Arbeidsflyter og runbooks er unntaket. Begge kjører kode i prosjektet ditt — en arbeidsflyt sine steg, en runbook sine skript på Runnerne dine —, så `WorkflowMember` åpner arbeidsflyter og kjøringene deres og kjører dem manuelt, og `RunbookMember` åpner runbooks og kjøringene deres og kjører dem: den starter en kjøring, fullfører eller hopper over stegene og avbryter den. Ingen av dem oppretter, endrer eller sletter det de kjører; `WorkflowAdmin` og `RunbookAdmin` bygger dem. En rolle kjører bare runbookene omfanget når, så en `RunbookMember` begrenset til noen etiketter kjører runbookene som bærer dem. Se [Arbeidsflyttillatelser](/docs/workflows/configuration#tillatelser) og [Runbook-tillatelser](/docs/runbooks/configuration#tillatelser).

Et områdes regler (etikett-, eier-, vakt-, grupperings- og påminnelsesregler), egendefinerte felt, SLA-er og hemmeligheter er prosjektkonfigurasjon: de krever `ProjectAdmin`, uansett hvilken områderolle noen har. Det samme gjelder API-nøkler, team og tillatelsene deres, etiketter, SSO og domener — Settings-rollene tar seg av prosjektets tjenester, sonder, infrastruktur og integrasjoner, ikke av hvem som kan gjøre hva.

Fakturering har tre egne roller. `BillingViewer` leser prosjektets fakturering — planen og abonnementet, fakturaer, forbruk, saldoer, AI-kreditter, betalingsmetoder og kontaktopplysningene for fakturering — og endrer ingenting. `BillingMember` laster i tillegg ned fakturaer og endrer kontaktopplysningene for fakturering. `BillingAdmin` gjør det `BillingMember` gjør, og slår SMS, telefonanrop, WhatsApp og Telegram av og på. Å endre planen, betalingsmetodene eller saldoene, og å betale fakturaer, krever `ProjectOwner` eller **Manage Billing**; på faktureringssidene er de knappene låst for alle andre og sier hvem som kan bruke dem.

Alle {{PERMISSION_ROLE_COUNT}} roller står i [Tillatelsesreferansen](/docs/permissions/reference).

### Produktnivåer

Et produktnivå gir et team ett produkt, på ett nivå, og ingenting annet av prosjektet: `CloudAdmin`, `NetworkViewer`, `HostMember`. Hvert nivå gjør med produktets egne poster det en prosjektomfattende rolle gjør med alle poster:

- **Leser** leser der det samme som rollen Leser, og endrer ingenting.
- **Medlem** oppretter, endrer og sletter også produktets poster, slik et Prosjektmedlem gjør.
- **Administrator** gjør der også det en Prosjektadministrator gjør: produktets innstillinger, tilkoblingene og påloggingsinformasjonen dets, og etikett- og eierreglene dets.

Et nivå når aldri et annet produkt, og heller ikke prosjektets innstillinger, team, medlemmer, API-nøkler, SSO eller fakturering.

:::steps
1. Åpne teamets side **Tillatelser**.
2. Velg under **Produkttilgang** et nivå for hvert produkt teamet jobber med. Tøm et produkts nivå for å ta produktet fra teamet igjen.
:::

- **Monitorer, Hendelser og de andre områdene med egne roller** gis med **Legg til rolle**, under **Ett område**. Det samme gjelder Telemetry-rollene, for Logger, Målinger, Spor, Profiler og Unntak, og Security-rollene.
- **AI / LLM, Inventar og Skjemaer** har bare nivåene Leser og Administrator, fordi et Prosjektmedlem ikke endrer noe i dem.
- **Et nivå er en tillatelse som alle andre.** Du kan begrense det til noen etiketter eller til eide poster i tabellen med tillatelser, blokkere det, legge det i en egendefinert rolle eller gi det til en API-nøkkel. Som med alle tillatelser kan du bare gi et nivå hvis du har det selv, med mindre du er Prosjekteier. Hvis en blokkering tar en del av et nivå fra deg, kan du heller ikke gi det nivået; en Prosjekteier kan fortsatt, men ikke til en API-nøkkel. En arbeidsflyt handler som Prosjektadministrator, med mindre [Kjør som](/docs/workflows/configuration#kjør-som) sier noe annet, så det samme gjelder alt som lar noen bygge arbeidsflyter i hele prosjektet, for eksempel Prosjektmedlem eller `WorkflowAdmin`, hvis en blokkering tar en del av Prosjektadministrator fra deg.
- **Et nivå leser produktets poster, ikke telemetrien dets.** Et team med `HostViewer` ser prosjektets verter, og trenger også `TelemetryViewer` for diagrammene deres.
- **Monitorstatuser og sonder er felles for hele prosjektet.** Alle medlemmer leser hva en status heter, slik de leser etiketter. Den som kan sette opp noe en sonde arbeider for, for eksempel en nettverksenhet, et vCenter eller en database, velger en av prosjektets sonder til det.

### Granulære tillatelser

Hver enkelt evne kan også tildeles alene — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` og {{PERMISSION_TOTAL_COUNT}} andre. Bruk disse når en rolle er for bred og du må gi akkurat én ting.

En tillatelse til å endre eller slette noe når bare det du også kan lese, så gi den tilsvarende lesetillatelsen sammen med den: `EditProjectIncident` endrer ingen hendelse uten `ReadProjectIncident`. En post som leses gjennom en annen, for eksempel et notat på en hendelse, trenger også en tillatelse til å lese den andre posten: `ReadIncidentInternalNote` når ingen notater uten en tillatelse til å lese hendelser, og `CreateIncidentInternalNote` legger bare til et notat på en hendelse du kan lese. Rollene har allerede begge.

Dette er også nøklene du bruker når du oppretter API-nøkler, og dem API-et og Terraform-leverandøren forventer.

Hele listen står i [Tillatelsesreferansen](/docs/permissions/reference).

### Egendefinerte roller

En egendefinert rolle er et sett tillatelser du gir navn én gang og gir til team og API-nøkler: for eksempel en «Hendelsesansvarlig» med `IncidentMember`, `AlertMember` og `OnCallViewer`, eller en «Teamleder». Hvert team og hver nøkkel du gir den til, får de samme tillatelsene, og du endrer dem for alle på ett sted. På OneUptime Cloud krever egendefinerte roller Scale-planen, slik det å endre tillatelsene til et team gjør. Selvhostet er de en del av Enterprise Edition: på Community Edition gjelder rollene teamene og API-nøklene dine allerede har, fortsatt, og de kan tas fra et team eller en nøkkel eller slettes, men ikke opprettes eller endres.

:::steps
1. Åpne **Team** fra menyen **Produkter**, under **Innstillinger**. Utvid **Innstillinger** i sidemenyen, velg **Roller**, og klikk på **Opprett Egendefinert rolle**.
2. Skriv inn **Navn** og velg under **Tillatelser** de innebygde rollene den samler, for hver ressurs i prosjektet. Beskrivelsen ligger under **Flere felt**.
3. Opprett rollen. Den åpnes på sin side, der **Legg til rolle** legger til enda en innebygd rolle og **Legg til tillatelse** (i menyen **⋯** på kortet) én enkelt tillatelse, hver med omfang og etiketter, som på et team.
4. Klikk på **Gi til et team** under **Team med denne rollen**, eller på **Gi til en API-nøkkel** under **API-nøkler med denne rollen**. Siden **Tillatelser** til et team og siden til en API-nøkkel har også **Legg til egendefinert rolle**, under **Flere innstillinger**, og **Opprett team** og **Opprett API-nøkkel** tilbyr under **Tilgang** de egendefinerte rollene du kunne gitt.
:::

- Medlemmene i et team får hver tillatelse fra teamets egendefinerte roller, med samme omfang og samme etiketter, akkurat som om teamet hadde dem selv. En blokkering på teamet vinner fortsatt.
- En rolle forblir knyttet til teamene og API-nøklene som har den: en endring av den når alle med en gang, og rollens side sier hvor mange team, personer og nøkler det er. Den når også arbeidsflytene som kjører som den, og som rollens side viser under **Arbeidsflyter som kjører som denne rollen**. **Fjern** tar rollen fra ett team eller én nøkkel. Sletter du selve rollen, mister hvert team og hver nøkkel som har den, tillatelsene dens; de beholder alt annet de har. Arbeidsflyter som kjører som rollen, ville stoppe, så slettingen viser dem og spør hva de skal kjøre som fra nå av: standardtillatelsene eller en annen rolle du kunne gi et team. Den som ikke kan redigere arbeidsflyter, kan ikke slette den før de er endret.
- Du kan bare legge i en rolle, og gi et team eller en API-nøkkel som rolle, det du kunne gitt dem direkte: en rolle med en tillatelse du ikke har med samme eller et bredere omfang, eller som en blokkering tar en del av fra deg, avvises, og avvisningen nevner tillatelsen og blokkeringen. En rolle har aldri `ProjectOwner`, og **Owners** og **Admin** får aldri en.
- Siden **Tillatelser** til et team og siden til en API-nøkkel viser de egendefinerte rollene under **Flere innstillinger**, etter de egne tillatelsene; den sammenfoldede overskriften sier hvor mange de har. Det en rolle gir, endres på rollens side, ikke på teamets eller nøkkelens.
- En API-nøkkel får hver tillatelse fra de egendefinerte rollene sine, med de samme etikettene, som om nøkkelen hadde dem selv, og en blokkering på nøkkelen vinner fortsatt. En tillatelse som rollen begrenser til det noen eier, gir en nøkkel ingenting: en nøkkel eier ingenting.
- De innebygde rollene står under **Innebygde roller**, nederst på siden **Roller**.

### Tillat og blokker

Hvert team har to lister:

- **Tillatelser** (tillat) — hva dette teamet kan gjøre.
- **Blokker tillatelser** — hva dette teamet aldri kan gjøre, uansett en tillatt oppføring.

Begge ligger på teamets side **Tillatelser**. Få team trenger en blokkering, så blokkerte tillatelser er foldet sammen under **Flere innstillinger** nederst på siden.

> [!WARNING]
> **Blokkering vinner alltid.** En blokkeringsoppføring uten etiketter fjerner evnen helt for teamet. En blokkeringsoppføring med etiketter fjerner den bare for ressurser med de etikettene — nyttig for «dette teamet kan redigere overvåkere, unntatt dem med etiketten Production». En kjøring av et runbook har ingen etiketter, så for å starte kjøringer og føre dem videre teller runbookets etiketter.

En tillatelse kan ikke bære begrensningsetiketter i begge listene samtidig; OneUptime avviser den andre med en forklaring.

En brukers tillatte oppføringer legges sammen på tvers av alle teamene brukeren er med i, men en blokkering gjelder for alt brukeren gjør: en blokkering uten etiketter på ett team tar bort evnen også der et annet team tillater den, og en blokkeringsoppføring gir aldri noe. Har noen mindre tilgang enn du venter, sjekk hvert av teamene deres for en blokkering; har de mer, sjekk hvert team for en tillatelse.

### Endre en tilstand

En hendelse, et varsel, en varsels- eller hendelsesepisode og en vedlikeholdshendelse endrer tilstand, og en monitor endrer status, med en ny rad på tilstandstidslinjen. **Bekreft**, **Løs**, **Endre tilstand**, siden **Tilstandstidslinje**, API-et og arbeidsflyter legger alle til en. Å legge den til krever tidslinjens egen opprettingstillatelse, sammen med en tillatelse til å lese posten den endrer:

| For å endre tilstanden til | Kreves |
| --- | --- |
| En hendelse | **Create Incident State Timeline** |
| Et varsel | **Create Alert State Timeline** |
| En varselsepisode | **Create Alert Episode State Timeline** |
| En hendelsesepisode | **Create Incident Episode State Timeline** |
| En vedlikeholdshendelse | **Create Scheduled Maintenance State Timeline** |
| En overvåker (statusen) | **Create Monitor Status Timeline** |

Posten får deretter den nye tilstanden fra OneUptime selv, med det som hører med, som når en episode ble løst eller når en vedlikeholdshendelse neste gang minner abonnentene sine på den. En endring krever altså ikke også en tillatelse til å redigere posten: en egendefinert rolle med **Create Incident State Timeline**, men uten **Edit Incident**, endrer tilstanden til en hendelse. For å hindre et team i å endre tilstander, blokker tidslinjens opprettingstillatelse; en blokkering på **Edit Incident** lar tilstandsendringer være. Etiketter, eiere og private poster snevrer inn tidslinjens opprettingstillatelse slik de snevrer inn alle andre, gjennom posten den endrer tilstanden til: se reglene for omfang nedenfor.

Bare tilstanden skrives for deg. Et notat som sendes med en endring, sendes som deg og krever notatets egen tillatelse, som beskrevet i [Gi statussidens abonnenter beskjed om en tilstandsendring](/docs/incidents/states-and-severities#gi-statussideabonnenter-beskjed-om-en-tilstandsendring). Å bekrefte varslene til en hendelse mens du erklærer den, krever det samme som å bekrefte hvert av dem på sin egen side: **Create Alert State Timeline**, snevret inn gjennom hvert varsel, og ingen **Edit Alert**. Se [Bekreft varslene mens du erklærer](/docs/incidents/linked-alerts#bekreft-varslene-mens-du-erklærer).

## Omfang: hvor langt en tillatt rettighet rekker

Hver tillatt rettighet gis med et omfang: når du legger den til, ligger **Omfang** under **Flere felt** og starter på det første av disse svarene:

| Omfang | Betydning |
| --- | --- |
| Alle ressurser i prosjektet | Standarden, og det de fleste team trenger. Tillatelsen gjelder for alle ressurser som passer. |
| Bare ressurser de eier | Tillatelsen gjelder bare ressurser som personen som handler, eller teamet den er gitt til, eier – ikke ressurser som bare et annet av teamene deres eier. |
| Bare ressurser med bestemte etiketter | Tillatelsen gjelder bare ressurser som bærer minst én av de valgte etikettene. |

En rolle tilbys alle tre svarene. En enkelt tillatelse, lagt til med **Legg til tillatelse**, tilbys et omfang overalt der et omfang snevrer den inn, med bare svarene som gjør det: **Create Workflow** kan begrenses til arbeidsflytene et team eier, eller til noen etiketter, akkurat som **Edit Workflow** kan, mens en tillatelse på noe alle deler, som **Create Label**, ikke tilbyr noe omfang, fordi ingen ville snevre den inn. En API-nøkkels enkelttillatelse tar etiketter overalt der etiketter snevrer den inn. En blokkering er aldri begrenset til eide ressurser: den tar en tillatelse bort overalt eller, med etiketter, fra ressursene som har dem.

**Eide** er den enkleste måten å bygge en modell der «dere passer på deres egne tjenester»: gi et team `MonitorAdmin` med omfanget Eide, og gjør så teamet til eier av monitorene det har ansvaret for. Det snevrer inn alle ressurser som kan ha eiere — monitorer, hendelser, dashbord, tjenester, monitorgrupper, vaktplaner og lignende — og det som hører til dem, som lagene i en vaktplan. Sonder, Runnere, AI-agenter, vaktplaner, nettverkslokasjoner og hendelses- og vedlikeholdsmaler er det andre ressurser settes opp med, så en tillatelse med omfanget Eide leser fortsatt alle sammen, og du kan velge hvilken som helst av dem; den endrer og sletter bare dem du eller teamene dine eier. En Runners nøkkel, som lar den som har den, opptre som Runneren, vises bare på Runnerne du eller teamene dine eier. Prosjektkonfigurasjon (hendelsestilstander, etiketter) har ingen eier, så en rolle med omfanget Eide oppfører seg normalt der. Data Observabilitys egne sider holder seg også til omfanget ditt: **Oversikt**, **Problemer** og tallet ved **Oversikt** teller og viser bare tabellene, sjekkene og pipelinene du kan lese, og en handling på én tabell eller sjekk, som **Kjør nå**, når bare en du kan lese eller endre.

Et teams tillatelse med omfanget Eide rekker til det teamet eier, ikke til det personens andre team eier. Den som er med i to team, det ene med `IncidentMember` med omfanget Eide og det andre med `Viewer` med omfanget Eide, endrer hendelsene det første teamet eier og de vedkommende eier selv, og ser bare hendelsene det andre teamet eier. En tillatelse med omfanget Eide legger også bare til eiere på ressurser som personen eller teamet den er gitt til, eier, så det første teamet kan ikke gjøres til eier av det andre teamets hendelser for å komme rundt dette. En egendefinert rolles tillatelse med omfanget Eide rekker til det hvert team som har fått rollen, eier.

**Etiketter** er den mer manuelle varianten av samme idé: merk ressurser, og gi så tillatelser begrenset til de merkene.

En opplysning som bare de som kan endre en ressurs, kan lese, for eksempel en monitors hemmelige nøkler, en Runners nøkkel, en arbeidsflyts webhook-URL eller en nettverksenhets SNMP-legitimasjon, følger også etikettene. Med `Viewer` for hele prosjektet og `ProjectMember` begrenset til etiketten Production åpner du alle monitorer, og ser de hemmelige nøklene bare for monitorene med etiketten Production. Et filter på en slik opplysning når bare ressursene der du kan se den, og sortering etter den avvises: en liste tilbyr ikke å sortere etter den, og (i) ved siden av navnet dens forteller hvorfor. I et redigeringsskjema er en slik opplysning som du ikke kan se på denne ressursen, tom til å begynne med, og lar du den stå tom, beholdes det som er lagret. Det samme gjelder når OneUptime viser ressurser fra alle prosjektene dine, hvert prosjekt etter tillatelsene dine der, og når en opplysning leses gjennom en annen ressurs, for eksempel rapporten som en sonde fører over SNMP-trapmottakeren sin, og som en nettverksenhets **Oversikt** viser: du ser den bare der tillatelsen din til å lese den rekker.

**En detalj om én ressurs som vises på en annen, følger tillatelsene til den første.** Et datalagers følsomhet, eksponering og risikopoengsum, som tabellene, problemene, funnene, tilgangene og skanningene til lageret viser, leses bare der du kan lese dem på selve datalageret: med en tillatelse begrenset til noen etiketter, på datalagrene som har en av dem; med omfanget Eide, på datalagrene du eller teamene dine eier; og aldri på et datalager med en etikett som en blokkering tar bort. Det samme gjelder alle slike detaljer, for eksempel en skannings antall på funnene den sjekket, ID-en til en skykonto på datalagrene dens, og statusen til en playbook-kjøring på blokkeringene den laget, som du bare leser når du kan lese sikkerhetssaken den kjørte for. Andre steder står detaljen tom og vises aldri som noe den ikke er. Filtrering av en liste etter en slik detalj, for eksempel tabeller etter risikopoengsummen til datalageret deres, finner bare ressursene der du kan lese den, og sortering etter den avvises så lenge listen inneholder en der du ikke kan.

**Dashboard låser det tillatelsen din ikke når, og sier hvorfor.** På en ressurs utenfor den er **Rediger** og **Slett** låst, med beskjed om hvilke etiketter tillatelsen din er begrenset til, at den er begrenset til ressursene du eller teamene dine eier, eller begge deler. Det samme gjelder det som hører til ressursen, for eksempel eierne: på en monitor utenfor etikettene dine, eller en som verken du eller teamene dine eier når tillatelsen din har omfanget Eide, er **Legg til eier** låst, og eiere kan ikke fjernes. Det som hører til en monitor, men også nevner en annen ressurs med egne etiketter, for eksempel sondene som sjekker den, eller monitorene på en statusside, låses etter etikettene til begge: en tillatelse begrenset til etiketter når det gjennom hvilken som helst av dem, og en blokkering med etiketter tar det bort gjennom hvilken som helst av dem. Så en sondes **Slett** er låst når verken monitoren eller sonden har en etikett tillatelsen din er begrenset til, med beskjed om det, og når en av dem har en etikett en blokkering tar bort, med beskjed om hvilken. Å legge til en avgjøres når du lagrer, fordi sonden velges i skjemaet, og det samme gjelder en rad som nevner en ressurs du ikke kan lese. For å vite om du eier en ressurs, spør ressursens side OneUptime én gang om hvem som eier den, og tilbyr knappene som svaret avgjør, når det har kommet; en liste spør én gang for radene på skjermen. Lister låser hver rad på samme måte, og sletting av flere rader samtidig utelater dem du ikke kan slette, med beskjed om hvorfor.

**Å handle på hele prosjektet krever en tillatelse som når det.** **Kjør nå** for en regel bruker regelen på alle ressursene i prosjektet, og et nettverks regler for tildeling av steder, enhetsetiketter og automatisk import på alle nettverksenheter eller skanninger, så det krever tillatelser med omfang over alle ressursene i prosjektet: en tillatelse begrenset til etiketter eller til eide ressurser er ikke nok, og en blokkering med etiketter på ressursene en kjøring endrer, avviser kjøringen, fordi den også ville endret ressursene med de etikettene. En global brukeroverstyring gjelder for alle vaktpolicyer, så å legge til eller slette en krever på samme måte tillatelsen for overstyringer med omfang over alle ressursene i prosjektet; et team med omfang over det teamet eier, eller over noen etiketter, legger til overstyringer på de vaktplanene og policyene. Se [Hvem som kan legge til overstyringer](/docs/on-call/user-overrides#hvem-som-kan-legge-til-overstyringer). En helligdagskalender deles av hele prosjektet, så å opprette, redigere eller slette en, eller en helligdag i den, krever også tillatelsen for vaktplaner med omfang over alle ressursene i prosjektet; et team med et smalere omfang velger fortsatt en kalender til lagene i sine egne vaktplaner. Se [Helligdager](/docs/on-call/schedules#helligdager).

Noen roller gjelder per definisjon hele prosjektet og tilbyr ikke noe omfang i det hele tatt, fordi en avgrensning ville vært meningsløs — «Faktureringsadministrator, men bare for faktureringen jeg eier» beskriver ingenting:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Eiere

En eier er en bruker eller et team som er knyttet til én bestemt ressurs. De fleste ressurser som representerer noe du drifter — monitorer, hendelser, varsler, vedlikeholdshendelser, vaktpolicyer, dashbord, tjenester, statussider, arbeidsflyter, runbooks og SLO-er — har en fane **Eiere**.

Eiere har to oppgaver:

1. **Varsling.** Eiere er dem OneUptime sier fra til når noe skjer med ressursen — en monitor går ned, en hendelse opprettes, en SLO begynner å bruke av feilbudsjettet sitt.
2. **Tilgang, når du ber om det.** Eierskap er det tillatelsesomfanget `Owned` (Eide) løses mot. En bruker passer hvis vedkommende personlig er eier, eller hvis et av brukerens team er eier.

Eierskap alene gir ingenting. Å eie en monitor gir ikke rett til å redigere den med mindre et av teamene dine også har en monitortillatelse. Eierskap snevrer inn tilgang; det utvider den aldri.

Hvem som eier en ressurs, leses gjennom ressursen. Eierne av en monitor eller av en annen ressurs vises, leses, legges til og fjernes bare av noen som kan lese ressursen, og en tillatelse for eiere alene når ikke eierne av noen ressurs du ikke kan lese. Å legge til og fjerne eiere holder seg også til omfanget av tillatelsen som gir lov til det: med omfanget `Owned` når den bare ressursene som du eller et av teamene dine allerede eier, uansett hvor mange flere du kan lese, så det at du kan lese en monitor, lar deg ikke gjøre deg selv til eieren av den. En eier legges til eller fjernes, men flyttes aldri til en annen ressurs.

### Eiere av team

Et team har også eiere: personene og teamene som har ansvar for det. De vises på teamets side og i teamlisten, og legges til og fjernes med **Edit Team**. Teamene **Owners** og **Admin**, som følger med alle prosjekter, har ingen. For å legge til eller fjerne eiere for flere team på én gang merker du dem i teamlisten og velger **Legg til eier** eller **Fjern eier** under **Massehandlinger**; **Owners** og **Admin** hoppes over.

Seks teamtillatelser kan begrenses til omfanget Eide: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** og **Edit Team Permissions**. Med omfanget Eide rekker hver av dem bare til teamene som du eller teamet den er gitt til, eier, med medlemmene, tillatelsene, de egendefinerte rollene og samsvarsinnstillingene deres. Den som oppretter et team med **Create Team** med omfanget Eide, blir dets første eier. Lesing av team innsnevres aldri: et team velges overalt som eier, som vakthavende og som mottaker, så alle som kan lese team, ser alle team, hvem som er med i dem, og hva de kan gjøre.

Det er to måter å la folk ha ansvar for sine egne team på. Gjør et team til sin egen eier, og gi det **Invite New Members** og **Remove Team Members** med omfanget Eide: medlemmene inviterer da folk til teamet og fjerner dem. Eller legg til personer som eiere av teamene sine, og gi teamet **Members** de samme to tillatelsene med omfanget Eide: hver person har da ansvar for teamene vedkommende eier. Når du inviterer noen, gir du dem teamets tillatelser, og du kan bare gi videre tillatelser du selv har: et medlem av et team har tillatelsene gjennom teamet og kan derfor invitere folk til det, med mindre en blokkering tar en del av de tillatelsene fra medlemmet.

**Edit Team Permissions** med omfanget Eide gir tillatelser og egendefinerte roller bare til teamene den rekker til, og fjerner dem bare der; som overalt kan du bare gi det du selv har, og som ingen blokkering tar fra deg. Den endrer aldri selve en egendefinert rolle: en egendefinert rolle kan gis til ethvert team, så å endre den krever **Edit Team Permissions** for hele prosjektet.

## Etiketter

Etiketter er prosjektomfattende merker du setter på ressurser. De har to formål: filtrering og gruppering i dashbordet, og begrensning av tillatelser som beskrevet over.

En etikettbegrensning er oppfylt hvis ressursen bærer **minst én** av tillatelsens etiketter. En ressurs helt uten etiketter oppfyller ingen etikettbegrenset tillatelse.

En post uten egne etiketter, for eksempel et notat på en hendelse, en kunngjøring på en statusside eller en AI-innsikt om en tjeneste eller en vert, bærer etikettene til postene den hører til eller handler om. En tillatelse begrenset til etiketter når den når en av de postene bærer en av tillatelsens etiketter, og en blokkering med etiketter fjerner den når en av dem bærer en blokkert etikett, ved lesing, endring og sletting likt. En post som ikke handler om noen av dem, for eksempel en AI-innsikt om prosjektet som helhet, hører til prosjektet: en etikettbegrensning avgrenser den ikke, og en blokkering med etiketter fjerner den ikke. Etikettene fra en slettet statusside blir sittende på kunngjøringene dens: en blokkering med en av disse etikettene fjerner dem fortsatt, også etter at de er satt på andre sider. En AI-innsikt som ikke sier hva den handler om, leses bare av dem som kan lese alle innsikter.

Hvor du finner det: **Prosjektinnstillinger > Grunnleggende > Etiketter**. Fargen på en ny etikett er allerede valgt når skjemaet åpnes, en farge etikettene på siden ennå ikke bruker; velg en annen om du vil. På OneUptime Cloud krever det Growth-planen å opprette og endre etiketter.

## Telemetri

Logger, sporinger, målinger, unntak, profiler og øktavspillinger hører til ressursen som sendte dem: en tjeneste, en vert, en Kubernetes-klynge, en monitor, en RUM-applikasjon og lignende. En telemetritillatelse leser så langt omfanget rekker:

- **Alle ressurser** leser telemetrien til alle ressursene i prosjektet.
- **Eide** leser telemetrien til ressursene du eller et av teamene dine eier, og telemetri som ikke nevner noen ressurs.
- **Etiketter** leser telemetrien til ressursene som bærer en av tillatelsens etiketter.

En blokkering med etiketter på en telemetritillatelse utelater telemetrien til ressursene som bærer de etikettene, uansett hva annet du har. Det gjelder overalt der telemetri leses: utforskerne med sine diagrammer, filtre og attributtlister, eksporter, øktavspillinger og det AI-assistenten leser for deg. Det gjelder også etter at en ressurs er slettet, så lenge telemetrien oppbevares. Eide og Etiketter leser ikke lenger telemetrien til en slettet ressurs. Listen over målingsnavn viser målingene som en tjeneste du kan lese rapporterer, og målingene ingen tjeneste rapporterer, for eksempel verts- og klyngemålinger. Kan du også lese telemetrien til andre typer ressurser, for eksempel verter eller klynger, viser den alle målingsnavn.

Sletting av telemetri holder seg til de samme ressursene: en sletting når radene fra ressursene som både tillatelsen din til å lese signalet og tillatelsen din til å slette det når, minus dem en blokkering med etiketter på en av dem fjerner, og den gjøres i ett prosjekt om gangen.

Monitorlogger, SLO-historikk, nettverksflyter og kostnadsfordelinger for Kubernetes leses på samme måte, gjennom monitoren, SLO-en, nettverksenheten eller klyngen de hører til: Eide og Etiketter når radene til postene du kan lese, og en blokkering med etiketter utelater radene til postene som bærer de etikettene. Revisjonsloggen og trusseletterretningsindikatorene leses i hele prosjektet av den som kan lese dem.

## API-nøkler

API-nøkler får tillatelser direkte, på selve nøkkelen, eller gjennom de egendefinerte rollene de får — de tilhører ikke team og påvirkes ikke av teammedlemskap.

- Tildel de samme granulære tillatelsene, rollene og egendefinerte rollene som du ville gitt et team.
- Nøkler støtter **blokkerte tillatelser** og **etikettbegrensninger**, på samme måte som team.
- Nøkler støtter **ikke** omfanget Eide. Eierskap løses mot en bruker, og en nøkkel er ikke en bruker, så gi nøkler tilgangen de trenger eksplisitt. En egendefinert rolles tillatelse med omfanget Eide gir en nøkkel ingenting.

**Å opprette en nøkkel** ber om et navn og nøkkelens **Tilgang**:

| Tilgang | Hva nøkkelen kan gjøre |
| --- | --- |
| Prosjektadministrator | Opprette, endre og slette alt i prosjektet, også innstillingene. Ikke fakturering, og ikke sletting av prosjektet. |
| Prosjektmedlem | Opprette, endre og slette monitorer, hendelser, statussider og prosjektets andre ressurser, slik et prosjektmedlem kan. |
| Leser | Lese alt i prosjektet og ikke endre noe. |
| En egendefinert rolle | Alt rollen tillater, unntatt det den begrenser til ressurser noen eier. Vises når prosjektet ditt har en du kunne gitt. |
| Velg tillatelser senere | Ingenting ennå. Valgt fra start. |

:::steps
1. Åpne **Prosjektinnstillinger > Avansert > API-nøkler**, og klikk på **Opprett API-nøkkel**. På OneUptime Cloud krever API-nøkler Growth-planen.
2. Skriv inn nøkkelens **Navn**, og velg dens **Tilgang**. Beskrivelsen og utløpsdatoen ligger under **Flere felt**; en nøkkel utløper et år etter dagen den opprettes, med mindre du velger en annen dato, og den sammenfoldede delen sier det.
3. Opprett nøkkelen. OneUptime viser den én gang, i en dialog: kopier den der. Deretter åpnes siden dens.
:::

Rollen du velger, blir nøkkelens første tillatelse så snart nøkkelen finnes, akkurat som om du hadde lagt den til på nøkkelens side. Du får bare tilbud om rollene du selv har — en nøkkel kan aldri få mer enn personen som gir den har — og den som kan opprette nøkler, men ikke endre hva de kan gjøre, blir ikke spurt.

På siden til en nøkkel viser **Egendefinerte roller**, under **Flere innstillinger**, nøkkelens egendefinerte roller så snart prosjektet ditt har en, og **Legg til egendefinert rolle** gir den en til. **Legg til rolle** legger til en rolle fra den samme listen som fanen Tillatelser for et team tilbyr, og **Legg til tillatelse** (i kortets meny **⋯**) legger til én granulær tillatelse. **Blokker tillatelser** ligger under **Flere innstillinger** nederst på siden, der den sammenfoldede overskriften viser hvor mange nøkkelen har.

> [!TIP]
> Gi hver integrasjon sin egen nøkkel med det smaleste settet tillatelser som virker, slik at du kan trekke tilbake én uten å forstyrre de andre.

## Slik avgjør OneUptime om en forespørsel er tillatt

For en pålogget bruker, i rekkefølge:

```mermaid title="Slik avgjøres en forespørsel"
flowchart TB
    Request["En forespørsel"]
    Teams["Teamene dine i dette prosjektet<br/>(bare godtatte invitasjoner)"]
    Block{"En blokkering uten etiketter<br/>på denne operasjonen?"}
    Allow{"En tillatelse<br/>som tillater den?"}
    Scope["Snevre inn til omfanget:<br/>Alle, Eide eller Etiketter"]
    LabelBlocks["Utelate postene en blokkering<br/>med etiketter tar bort"]
    Read["Holde endringer og slettinger<br/>til det du kan lese"]
    Refused["Avvist"]
    Allowed["Tillatt, på de<br/>gjenværende postene"]
    Request --> Teams --> Block
    Block -->|"ja"| Refused
    Block -->|"nei"| Allow
    Allow -->|"nei"| Refused
    Allow -->|"ja"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Finn teamene brukeren tilhører i dette prosjektet — bare godtatte invitasjoner teller. En forespørsel når bare postene i dette prosjektet: en post i et annet prosjekt, angitt med sin id eller i et filter, behandles som om den ikke fantes.
2. Samle alle tillatelsesrader fra disse teamene — tillatte og blokkerte, hver med etiketter og omfang.
3. Sjekk blokkeringslisten først. En blokkering uten etiketter på en hvilken som helst tillatelse måltabellen godtar for denne operasjonen, avviser forespørselen umiddelbart, uansett hvilket team den er satt på.
4. Sjekk tillatelseslisten. Forespørselen trenger minst én tillatelse som måltabellen godtar for denne operasjonen. For en driftsressurs — en monitor, en hendelse, et dashbord og lignende — teller også den tilsvarende **All Operational Resources**-tillatelsen (Create, Read, Edit eller Delete), med mindre den selv er blokkert.
5. Bruk omfanget. Tildelinger med omfanget Eide snevrer spørringen inn til eide ressurser; etikettbaserte snevrer inn til treffende etiketter. Er en annen tildeling for samme operasjon bredere, vinner den bredere. En tildeling med omfanget Eide og en etikettbasert tildeling for samme operasjon, for eksempel på to team, når ressursene sine sammen: ressursene som bærer en av etikettene, og ressursene du eller teamet til den eide tildelingen eier. En post uten egne etiketter, for eksempel et notat på en hendelse, oppfyller en etikettbasert tildeling når en av postene den hører til, bærer en av tildelingens etiketter. Poster som leses gjennom en slik post, følger den: notatene på en sikkerhetssak nås når hendelsen saken nevner, bærer en av tildelingens etiketter. En **All Operational Resources**-tillatelse begrenset til etiketter snevrer inn på samme måte: den når driftsressursene som bærer en av etikettene dens, slik ressursens egen tillatelse begrenset til de samme etikettene ville gjort. En oppretting avgrenses på samme måte: en tillatelse til å opprette statussider begrenset til etiketter oppretter bare statussider som bærer en av etikettene dens, og en tillatelse til å opprette notater på hendelser begrenset til etiketter legger bare til notater på hendelser som bærer en av dem, med mindre en annen tillatelse for opprettingen når hele prosjektet; en oppretting utenfor dem avvises med en melding som nevner etikettene den tillater. En tillatelse til å opprette med omfanget Eide oppretter en ressurs med egne eiere, for eksempel en monitor eller en statusside, bare for en person, som blir eieren, og et notat bare på en hendelse som du eller et av teamene dine eier. En endring av etikettene en post bærer, avgrenses på samme måte: med en tillatelse til å endre den begrenset til etiketter beholder posten minst én av dem, med mindre en annen tillatelse til å endre den når hele prosjektet, og en endring som fjerner den siste av dem, avvises med en melding som nevner de tillatte etikettene. Når tillatelsen din til å opprette en type post bare når det du eier, blir du gjort til eier av det du oppretter før noe annet skjer med det, og opprettingen avvises uten at noe blir igjen hvis det ikke lar seg gjøre. En privat hendelse, et privat varsel eller en privat episode snevres inn ytterligere: bare tillatelsene til teamene som eier den, når den, i tillegg til alle tillatelsene til en person som er oppført som eier av den. Se [Private hendelser, varsler og episoder](/docs/permissions/index#private-hendelser-varsler-og-episoder).
6. Bruk etikettblokkeringer. En blokkering med etiketter avviser forespørselen hvis målressursen bærer én av dem. En blokkering med etiketter på en **All Operational Resources**-tillatelse fjerner ressursene som bærer de etikettene, fra det tillatelsen gir. Når en post ikke har egne etiketter, for eksempel et notat på en hendelse eller en kunngjøring på en statusside, utelater en blokkering med etiketter posten ved lesing, endring og sletting hvis en post den hører til, bærer en av de etikettene. En liste med poster fra alle prosjektene dine på én gang, for eksempel hendelsene på startsiden din, avgrenser hvert prosjekts poster med blokkeringene og tildelingene dine i det prosjektet. En blokkering med etiketter på en tillatelse til å opprette avviser en ny post som bærer en av etikettene dens eller, for en post uten egne etiketter, hører til en post som bærer en av dem. En blokkering med etiketter på en tillatelse til å endre hindrer deg i å gi en post en av etikettene dens eller, for en post uten egne etiketter, i å peke den mot en post som bærer en av dem.
7. Hold endringer og slettinger til det du har lov til å lese. En endring eller sletting avgrenses av lesetillatelsene dine i tillegg til tillatelsen for endringen: en post du ikke har lov til å lese — utenfor etikettene eller eierne dine, eller med en etikett som en blokkering av lesing tar bort — er ikke en du kan endre eller slette, og en blokkering uten etiketter av lesing av en type post tar også bort endring og sletting av den. En post som leses gjennom en annen, for eksempel et notat på en hendelse eller en kunngjøring på en statusside, nås bare gjennom en post du har lov til å lese: uten tillatelse til å lese hendelser når en tillatelse for notater ingen notater, en blokkering med etiketter av lesing av hendelser utelater notatene på hendelsene som bærer dem, og er tillatelsen din til å lese hendelser begrenset til omfanget Eide, når en tillatelse for notater bare notatene på hendelsene som du eller et av teamene dine eier. En slik post opprettes også bare under en post du har lov til å lese: et notat bare på en hendelse du har lov til å lese, og en kunngjøring bare på statussider du har lov til å lese, hver eneste av dem; å angi en post du ikke har lov til å lese, avvises som om den ikke fantes. Med en tillatelse som er begrenset til omfanget Eide, kommer en kunngjøring bare på statussider som du eller et av teamene dine eier, hver eneste av dem. Med en slik tillatelse må en lenke mellom to nettverksenheter eller to lokasjoner ha minst én ende som du eller et av teamene dine eier. En endring følger samme regel: en post som flyttes under en annen, for eksempel en kunngjøring som settes på en annen statusside, kommer bare under en post du har lov til å lese, og det den allerede hører under, blir som det er. Postene en oppretting eller en endring lister opp, for eksempel monitorene til en hendelse eller tjenestene til et varsel, holdes til tillatelsen din til å lese dem når du har en, og alltid til en blokkering med etiketter av lesing av dem: en post utenfor dem avvises som om den ikke fantes, mens en post som listen allerede har, blir stående. Den ene posten en oppretting eller en endring angir i et eget felt, for eksempel monitoren til et varsel eller monitoren en statusside viser, følger samme regel, og det gjør også postene en mal fyller inn, for eksempel monitorene og statussidene en hendelsesmal legger til en hendelse som meldes ut fra den; OneUptimes globale sonder og AI-agenter forblir åpne for alle prosjekter. En endring eller sletting av én post, angitt med ID-en, som ikke når noe, besvares som om posten ikke fantes (`404`) når du ikke har lov til å lese den, og avvises når du har lov til å lese den, men ikke endre den. En lesing av én post ut fra ID-en besvares med `404` på samme måte når posten ikke finnes eller du ikke har lov til å lese den.

Hvert felt i en post leses med postens egen lesetillatelse: en tillatelse for en annen type post åpner det aldri. Noen felt er bevisst snevrere. Hemmeligheter leses bare av personer som kan redigere eller administrere posten de hører til, for eksempel en monitors nøkler for innkommende forespørsler og innkommende e-post og dens serveragentnøkkel, eller et arbeidsflyts webhook- og e-postnøkler. Å se opptaket av en øktavspilling krever **Watch Session Replays**, ikke bare **List Session Replays**. Telemetri leses signal for signal: **Read Logs** leser logger, **Read Traces** leser sporinger, og **Read Metrics** leser målinger, målingsdiagrammer inkludert.

Felt følger samme regel. En blokkering uten etiketter på tillatelsen til et felt fjerner feltet, og for en driftsressurs åpner den tilsvarende **All Operational Resources**-tillatelsen hvert felt som alle som kan lese eller endre posten, kan åpne — men ikke et felt som er bevisst snevrere, som en hemmelig nøkkel.

En innstilling som inneholder påloggingsinformasjon, angis bare av noen som kan lese den. En oppretting eller en endring angir en SMTP-server, en leverandør for anrop og SMS, SNMP-påloggingsinformasjon, en videosamtaletilkobling, en API-nøkkel eller en ekstern MCP-server – som SMTP-serveren en statusside sender e-post med – bare når du kan lese den typen innstilling; en du ikke kan lese, avvises som om den ikke fantes, mens en post beholder den den allerede angir. Å søke etter numre å kjøpe hos en leverandør for anrop og SMS, eller vise numrene den eier, krever den samme lesetilgangen. Et arbeidsflytsteg handler som en Prosjektadministrator, men får aldri låne lesetilgangen til en innstilling som inneholder påloggingsinformasjon: det angir ingen av dem; det må en person som kan lese dem, gjøre.

Den samme regelen avgjør alt annet som spør om du har en tillatelse: handlinger som ikke er en enkel lesing eller skriving — å legge til SMS-, samtale- eller AI-kreditt, betale en faktura eller teste en varslingsregel — og knappene OneUptime viser. En knapp du ikke får bruke, vises låst og sier hvorfor; er en blokkering i et av teamene dine årsaken, navngir den den blokkerte tillatelsen.

Liveoppdateringer følger den samme regelen. Når en post opprettes, endres eller slettes, gir OneUptime beskjed til de åpne sidene til personene som får lese posten, og ingen andre. Det som begrenser hva du får lese, begrenser også liveoppdateringene dine: etiketter, eiere, en blokkering med etiketter, en privat hendelse eller en annens AI-samtale. Når en endring tar fra deg tilgangen til en post, for eksempel når den gjøres privat, får de åpne sidene dine også beskjed, slik at de slutter å vise den. En endring i tillatelsene dine, en blokkering eller at du ikke lenger er master admin, når de åpne sidene dine med en gang.

Liveoppdateringer slutter også med påloggingen som startet dem. Når du logger ut, endrer passordet ditt eller blir blokkert, stopper liveoppdateringene på de åpne sidene dine med en gang. En åpen side fornyer påloggingen sin hvert 15. minutt og fortsetter deretter med liveoppdateringene; kan påloggingen ikke fornyes, sender siden deg til påloggingssiden. Et prosjekt som krever SSO, gir bare liveoppdateringer til sider som er pålogget med SSO, akkurat som med alt annet.

Enhver innlogget bruker har i tillegg et lite sett automatiske tillatelser som dekker ting som å lese sin egen profil og sine egne varslingsregler. Dette er ikke administratorrettigheter, og de gir ikke tilgang til andres data.

Løste tillatelser bufres per bruker og prosjekt, og oppdateres når teammedlemskap eller teamtillatelser endres. Endrer du tillatelser og en bruker ikke ser endringen med én gang, be vedkommende laste siden på nytt.

### Private hendelser, varsler og episoder

En hendelse, et varsel eller en episode som er merket som privat, kan bare ses av eierne sine — personene som er oppført som eiere, og medlemmene av eierteamene som har godtatt invitasjonen sin — og av Prosjekteiere og Prosjektadministratorer.

En slik post endres bare med tillatelsene til teamene som eier den, og til personene som er oppført som eiere av den. Den som er oppført som eier, handler på den med alle tillatelsene vedkommende har. Alle andre handler bare på den med tillatelsene til teamene sine som eier den, hver med sitt eget omfang og sine egne etiketter: et annet teams tillatelse når ingen privat post som det teamet ikke eier. Det gjelder alt som gjøres med posten og det som hører til den — å redigere den, endre tilstanden, notatene, eierne, rollene, etikettene, de koblede varslene, episodemedlemmene og samtalene, og å slette den — fra dashbordet, API-et, massehandlinger, Slack, Microsoft Teams eller OneUptime AI. Prosjekteiere og Prosjektadministratorer endrer enhver privat post, og en API-nøkkel gjør det bare med `ProjectOwner` eller `ProjectAdmin`.

| Noen i team 1 og team 2 | En privat hendelse som team 2 eier | En offentlig hendelse som team 2 eier |
| --- | --- | --- |
| Team 1 har `ProjectMember`, team 2 har `Viewer` | Ser den og endrer ingenting | Endrer den via team 1 |
| Team 1 har `IncidentMember` med omfanget Eide, team 2 har `Viewer` | Ser den og endrer ingenting | Ser den og endrer ingenting |
| Team 2 har også `IncidentMember` | Endrer den via team 2 | Endrer den via begge teamene |

Et team som eier private poster, men ikke har noen tillatelser, et team som bare brukes til å samle personer, lar medlemmene sine se dem og endre ingen av dem. På siden til en privat post er en endring som personens team som eier den, ikke har lov til å gjøre, låst og sier hvorfor. For å tillate den gir du et team som eier den, tillatelsen, gjør et team med tillatelsen til eier eller gjør personen til eier.

Det som gjøres med en privat post, følger samme regel: å kalle ut noen om den (**Kjør vaktpolicy**, **Tilkall nå** og utkalling fra Slack, Microsoft Teams, Mattermost eller OneUptime AI), å starte en runbook for den eller føre den kjøringen videre, og å godkjenne, prøvekjøre eller avvise en rettelse OneUptime AI har foreslått for den. Hver av dem krever sin egen tillatelse, for eksempel å kalle ut via vaktpolicyer eller å starte runbook-kjøringer, og på en privat post låner bare teamene som eier den, den ut, i tillegg til personene som er oppgitt som dens eiere. Alle andre avvises med begrunnelsen, og ingenting kalles ut, kjøres eller endres.

Det som gjøres og sendes om en privat post, leses bare av dem som får lese posten: kjøringene av vaktpolicyer, runbook-kjøringene, rettelsene som er foreslått for den, og loggene over e-postene, SMS-ene, samtalene, push-varslingene, chatmeldingene, webhookene og AI-forespørslene OneUptime sendte om den. Personene som kalles ut om den, ser fortsatt utkallingen sin.

Når en privat post slettes, slettes alt dette sammen med den, uansett hvordan den slettes: én om gangen eller mange samtidig, fra dashbordet, API-et, Terraform eller MCP, gjennom lagringstiden for løste poster eller sammen med prosjektet. Runbook-kjøringer og rettelser slettes med hendelsen eller varselet de er knyttet til, privat eller ikke.

Kommandoene en Runner kjørte for en runbook-kjøring eller en rettelse, med det de skrev ut, leses bare av dem som får lese kjøringen eller rettelsen. De slettes sammen med kjøringen. Kommandoene til en slettet rettelse beholdes som en oversikt over hva som ble kjørt på infrastrukturen din, og bare Prosjekteiere og Prosjektadministratorer leser dem. Kommandoene OneUptime AI kjørte for sitt eget arbeid, følger det arbeidet. De fra en chat, i Spør AI eller i en hendelses eller et varsels AI-samtale, leses bare av personen som spurte, ikke av Prosjekteiere eller Prosjektadministratorer, og av ingen når chatten er slettet. De fra en undersøkelse leses av dem som får lese hendelsen eller varselet den undersøkte, og når den posten er slettet, bare av Prosjekteiere og Prosjektadministratorer. En API-nøkkel leser ingen chats kommandoer.

Arbeidet OneUptime AI gjør i koden din, følger også en privat hendelse eller et privat varsel. Code-oppgavene som er startet fra undersøkelsen av den eller fra en av rettelsene til den, svarene på dem og pull requestene de har åpnet, leses bare av dem som får lese posten, i Codes lister, filtre, søk og tellinger som på en oppgaves egen side, og når posten er slettet, bare av Prosjekteiere og Prosjektadministratorer. Å åpne en pull request fra en privat post, med **Åpne pull-forespørsel med retting**, med **Åpne en pull request til koden** under en av rettelsene til den eller for et av handlingspunktene i etteranalysen til den, krever det samme som å godkjenne rettelsene til den, gjennom teamene som eier den, i tillegg til personene som er oppgitt som dens eiere. Alle andre avvises med begrunnelsen, og på postens side er de knappene låst og forteller hvorfor. Alle med tilgang til repositoriet leser pull requesten, så en om en privat post sier hva endringen gjør og ingenting om posten, verken tittelen eller undersøkelsens analyse. En Runner fra før denne endringen får ikke en slik rettelse, og oppgaven mislykkes med beskjed om å oppdatere Runneren.

Arbeid som bare inneholder en privat hendelse eller et privat varsel, følger den også: en Code-oppgave noen ba om med posten som kontekst eller la den til i et svar, oppgaven til et handlingspunkt fra en etteranalyse, og en pull request OneUptime AI åpnet fra postens AI-samtale eller fra Spør AI om den. Hver av dem leses bare av dem som får lese alle postene den inneholder, og når en av dem er slettet, bare av Prosjekteiere og Prosjektadministratorer. Forespørselen for et handlingspunkt i en privat hendelse nevner hendelsen bare med nummeret og ber OneUptime AI holde den utenfor pull requesten.

Det OneUptime AI har lagret, eller som et svar senere la til en privat post i, følger posten slik den er nå:

- Produksjonsgjennomgangen av en pull request viser, teller og nevner bare hendelsene du får lese nå. OneUptime AIs punkter om de andre utelates. Kommentaren som allerede er lagt inn på pull requesten, blir stående som den var.
- En pull request OneUptime AI åpner fra en chat, inneholder også hendelsene og varslene chatten åpnet én etter én, og de fra en liste der pull requesten siterer tittelen.
- Rettingen av et unntak, rettings-pull requesten til en undersøkelse, ytelsesrettingen av en trace, pull requesten til koden for en retting og rettingen som pågår for en AI-innsikt eller en funksjon i Profiler, sier at en oppgave er skjult når den inneholder en privat hendelse eller et privat varsel du ikke kan åpne. De viser verken fremdriften eller pull requesten dens.

En post som nevner en privat post uten å være en del av den, for eksempel et Data Security-problem, en sikkerhetssak, en skjemainnsending, et øktopptak eller et offentlig varsel eller en offentlig hendelse i en privat episode, leses som før. Bare de som får lese den private posten, ser tittelen og de andre feltene der: for alle andre finner et filter på dem den ikke, og en liste som nevner den, kan ikke sorteres etter dem.

Arbeidsflyter handler ikke på private poster. Trinnene i en arbeidsflyt handler som Prosjektadministrator, men får aldri låne dens innsyn i private hendelser, varsler og episoder: de finner ingen, endrer ingen og legger ikke til noe i en, og en arbeidsflyt starter ikke på en slik post eller på noe som hører til den. Se [Hva arbeidsflyttrinn kan gjøre](/docs/workflows/configuration#hva-arbeidsflyttrinn-kan-gjøre).

### Regler som tilhører team

En vaktregel for hendelser eller varsler, en vaktregel for episoder, en eierregel for hendelser og en varslingsregel for Slack eller Microsoft Teams kan tilhøre team. En regel som ikke tilhører noe team, er prosjektets: alle som har tillatelser til å endre regler av den typen, kan endre den. En regel som tilhører team, endres og slettes bare med tillatelsene til teamene den tilhører, og av Prosjekteiere og Prosjektadministratorer. Alle som kan lese regler, leser den fortsatt og ser hvilke team den tilhører.

Velg teamene i regelens skjema, i **Ansvarlige team** under **Flere felt**. Det krever regeltypens tillatelse for ansvarlige team, for eksempel `CreateIncidentOnCallRuleOwningTeam`, som Prosjekteiere og Prosjektadministratorer har. Å legge til eller fjerne en regels team endrer regelen, så når en regel tilhører team, er det bare de teamene og Prosjekteiere og Prosjektadministratorer som endrer hvem den tilhører. I en liste over regler er en regel som bare tilhører andre team, skrivebeskyttet for deg: handlingene for å redigere og slette den er låst og nevner teamene den tilhører.

Hvert teams tillatelse rekker til reglene som teamet eier. Den som er med i to team, der det ene kan redigere vaktregler og det andre bare lese dem, redigerer alle regler som ikke tilhører noe team, og reglene til det første teamet, og leser bare reglene som bare tilhører det andre. En API-nøkkel endrer en regel som tilhører team, bare med `ProjectOwner` eller `ProjectAdmin`; et arbeidsflyttrinn handler som Prosjektadministrator. Gjennom API-et og Terraform er en regels ansvarlige team egne poster, for eksempel `oneuptime_incident_on_call_rule_owning_team`.

## Oppskrifter

**Et team som bare ser på.** Opprett teamet med **Leser** under **Tilgang**. For bare noen områder velger du **Velg tillatelser senere** og legger til de områdevise `*Viewer`-rollene teamet skal se.

**Vaktingeniører som drifter sine egne tjenester.** Gi teamet `MonitorAdmin`, `IncidentMember` og `OnCallMember` med omfanget **Eide**, og legg så til teamet som eier av monitorene, vaktpolicyene og vaktplanene det drifter. Det personene dets oppretter med disse tillatelsene, eier de allerede.

**Innleide holdt unna produksjon.** Gi teamet rollene det trenger med omfanget **Alle**, og legg så til en **blokkert tillatelse** (under **Flere innstillinger** på teamets side Tillatelser) for de sensitive evnene, begrenset til etiketten `Production`.

**En CI-pipeline som bare melder utrullinger.** Opprett en API-nøkkel med **Velg tillatelser senere**, og legg så bare til de granulære tillatelsene den trenger, på siden dens — ingen roller.

**Noen som ikke skal endre faktureringen eller se fakturaer.** Gi dem `ProjectMember`, ikke `ProjectAdmin`: en Prosjektadministrator kan ikke endre planen, betalingsmetodene eller saldoene, men leser og laster ned fakturaer. For å la noen lese faktureringssidene uten å endre noe, gi dem `BillingViewer`.

Når tilgangen ikke er som du venter:

:::details Noen kan ikke se eller endre noe de burde kunne
Sjekk at de har godtatt invitasjonen: et ventende teammedlem har ingen tillatelser. Åpne deretter hvert av teamene deres: en blokkering uten etiketter på et hvilket som helst team tar bort evnen, og et omfang **Eide** eller med etiketter når bare eide eller merkede ressurser. En låst knapp nevner tillatelsen den krever, eller blokkeringen som avviser den. For en privat hendelse, et privat varsel eller en privat episode teller bare tillatelsene til teamene som eier den, og til personene som er oppført som eiere av den: se [Private hendelser, varsler og episoder](/docs/permissions/index#private-hendelser-varsler-og-episoder).
:::

:::details Noen kan mer enn du venter
Tilgangen deres er unionen av alle teamene de er med i, så se etter en tillatelse på hvert team, også **Admin** og **Owners**. For å ta bort en evne uansett hva teamene deres tillater, legg til en blokkert tillatelse på et av teamene deres.
:::

## Neste steg

:::cards
- [Tillatelsesreferanse](/docs/permissions/reference): Alle roller og alle granulære tillatelser, generert fra OneUptimes kildekode.
- [SSO](/docs/identity/sso): La folk logge på med identitetsleverandøren din.
- [SCIM](/docs/identity/scim): Opprett brukere og teammedlemskap fra identitetsleverandøren din.
- [API-referanse](/docs/api-reference/api-reference): Kall API-et med en API-nøkkel og tillatelsene dens.
:::
