# Brugere, teams og tilladelser

Alt i OneUptime lever inde i et **projekt**. Hvem der må hvad i det projekt, afhænger af tre ting: **brugerne** i det, de **teams**, brugerne tilhører, og de **tilladelser**, de teams har fået.

> [!IMPORTANT]
> **Brugere har aldrig tilladelser direkte.** En brugers adgang er foreningsmængden af tilladelserne fra alle de teams, brugeren tilhører i det projekt. Vil du ændre, hvad nogen må, ændrer du deres teammedlemskab eller det teams tilladelser.

**Ejere** er en anden ting. En ejer er den, der har ansvaret for en bestemt ressource — en monitor, en hændelse, et dashboard. Ejere får besked om deres ressourcer, og tilladelser kan valgfrit indsnævres til "kun det, jeg ejer".

## Sådan virker adgang

```mermaid title="Sådan får en person og en API-nøgle adgang"
flowchart TB
    User["En bruger<br/>(én konto)"]
    subgraph Project["Et projekt"]
        direction TB
        Key["En API-nøgle"]
        Team["Team"]
        Allow["Tilladte<br/>tilladelser,<br/>hver med<br/>et omfang:<br/>Alle, Ejede<br/>eller Labels"]
        Block["Blokerede<br/>tilladelser,<br/>der altid vinder"]
        KeyRules["Nøglens egne<br/>tilladte<br/>og blokerede<br/>tilladelser"]
        Resources["Monitorer,<br/>hændelser,<br/>statussider<br/>og mere"]
    end
    User -->|"medlem af"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"når"| Resources
    KeyRules -->|"når"| Resources
    Block -.->|"fjerner"| Resources
    Allow ~~~ Block
```

| Begreb | Hvad det er |
| --- | --- |
| Bruger | Én OneUptime-konto. Ét login, et vilkårligt antal projekter. |
| Projekt | Lejergrænsen. Monitorer, hændelser, teams og data hører til præcis ét projekt. |
| Team | En navngivet gruppe i et projekt, der bærer tilladelser. |
| Teammedlem | En bruger, der er inviteret til et team og har accepteret. |
| Tilladelse | Én enkelt evne, f.eks. `CreateProjectMonitor`, eller en rolle, der samler mange, f.eks. `MonitorAdmin`. |
| Brugerdefineret rolle | Et sæt tilladelser, du navngiver én gang og giver til teams og API-nøgler. |
| Omfang | Hvor langt en tilladt rettighed rækker: alle ressourcer, kun ejede eller kun mærkede. |
| Ejer | En bruger eller et team, der er markeret som ansvarlig for én bestemt ressource. |
| Label | Et mærke, du sætter på ressourcer, brugt til at begrænse tilladelser og til at organisere. |

## Brugere

En brugerkonto er global for OneUptime-instansen — det samme login virker i alle de projekter, brugeren er inviteret til.

En bruger er "i" et projekt, når vedkommende er medlem af **mindst ét team** i det. Der er ikke noget separat trin "føj bruger til projekt": at invitere nogen til et projekt er at invitere dem til et team.

:::steps
1. Åbn **Brugere** i menuen **Produkter** under **Indstillinger**, og klik på **Inviter bruger**. Listen viser alle i projektet og status for deres invitation.
2. Skriv personens **E-mail**. Den, der endnu ikke har en OneUptime-konto, bliver også bedt om et **Navn**.
3. Vælg personens **Team**, som afgør, hvad personen må, og klik på **Inviter**.
4. Personen accepterer via klokken øverst til højre på **Projektinvitationer** og er derefter med i projektet.
:::

- Invitationer opretter et afventende teammedlem. Brugeren tæller først som projektmedlem — og får først nogen tilladelse — **efter at have accepteret invitationen.** På en selvhostet server, der [tilføjer personer uden invitation](/docs/permissions/inviting-people#tilføj-personer-uden-invitation), tæller brugeren med med det samme.
- **Inviter bruger** starter på projektets medlemsteam: det team, der har `ProjectMember` for hele projektet, altså **Members**, medmindre du har omdøbt det. Vælg et andet team for at give personen mere eller mindre adgang. Intet er valgt, når du ikke selv ville kunne invitere til det team — at invitere nogen giver dem teamets tilladelser, og du kan kun give tilladelser videre, som du selv har — eller når projektet ikke har et sådant team. Administratordashboardet starter på det samme team, overalt hvor en administrator af instansen føjer nogen til et projekt: **Inviter bruger** på et projekt, **Føj til projekt** på en bruger og på flere brugere på én gang, og de projekter, der er knyttet til en [global SSO-udbyder](/docs/identity/global-sso).
- Fjernes en bruger fra alle teams i et projekt, mistes adgangen til projektet fra brugerens næste forespørgsel — også mens brugeren er logget ind. Kontoen og brugerens andre projekter berøres ikke. Brugeren fjernes fra projektets vagtplaner, eskaleringsregler og overrides, fra rollerne i dets åbne hændelser og episoder og fra ejerne af dets ressourcer; løste hændelser beholder oplysningen om, hvem der ejede og ledte dem.
- På en selvhostet installation mister en person, hvis adgang som hovedadministrator fjernes i Admin Dashboard, den fra sin næste forespørgsel — også mens personen er logget ind. Personen forbliver logget ind og beholder de projekter, vedkommende er medlem af.
- Den, der forlader et projekt, får ikke længere dets notifikationer. Personens egne notifikationsmetoder, -regler og -indstillinger for projektet fjernes sammen med det sidste team — e-mail, SMS, opkald, WhatsApp, Telegram, push, webhook, Slack og Microsoft Teams, e-mailopsamlingen og den endnu ikke sendte e-mail, nummeret til indgående opkald og vagtpåmindelserne —, så en ny tilmelding starter fra standardindstillingerne. Det, der stadig nævner personen, som brugeren en regel for indgående opkald ringer til eller en ejer, der bevares på en løst hændelse, sender ikke længere noget til personen: intet sendes på et projekts vegne til nogen, der ikke er medlem, og en afventende invitation er endnu ikke et medlemskab. Disse steder viser **Ikke længere medlem** ved siden af navnet, så du kan sætte en anden ind. Den, der er inviteret og endnu ikke har accepteret, viser i stedet **Invitation endnu ikke accepteret**. Hvis en override sender nogens kald videre til en person, der har forladt projektet, bliver den person, overriden dækker, kaldt i stedet. At forlade projektet afbryder også de MCP-klienter, personen har forbundet til projektet, og personens personlige link til vagtkalenderen viser derefter en tom kalender. På OneUptime Cloud bekræfter en, der vender tilbage via projektets single sign-on, det igen fra sin mailboks.
- Hvis projektet kræver SSO, og en bruger endnu ikke har godkendt sig via identitetsudbyderen, behandles vedkommende som uautoriseret SSO-bruger og ser intet, før det sker. Se [SSO](/docs/identity/sso).
- Med SCIM opsat kan din identitetsudbyder automatisk oprette, opdatere og fjerne brugere og deres teammedlemskaber. Se [SCIM](/docs/identity/scim).

## Teams

Teams er vejen, ad hvilken tilladelser når frem til mennesker. Hvert nyt projekt starter med tre:

| Team | Tilladelse, det har | Kan redigeres |
| --- | --- | --- |
| Owners | `ProjectOwner` | Nej. Har altid mindst ét medlem. |
| Admin | `ProjectAdmin` | Nej |
| Members | `ProjectMember` | Ja — dette er et udgangspunkt, ret det frit |

Teamsene **Owners** og **Admin** er bevidst låst: deres tilladelser kan ikke redigeres, og teamsene kan hverken slettes eller omdøbes. Det er dét, der forhindrer, at et projekt ved et uheld låser sig selv ude. Owners-teamet skal altid beholde mindst ét medlem.

`ProjectOwner` er det højeste adgangsniveau: fakturering, sletning af projektet og alt, hvad en administrator kan. `ProjectAdmin` dækker alt undtagen fakturering og sletning af projektet.

At slå SMS, telefonopkald, WhatsApp eller Telegram til eller fra for projektet hører under fakturering, fordi hver besked koster penge. Kun `ProjectOwner`, rollen `BillingAdmin` (**Faktureringsadministrator**) og tilladelsen `ManageProjectBilling` (**Manage Billing**) kan slå dem til eller fra, under **Projektindstillinger > Notifikationer > Notifikationskanaler** — ikke `ProjectAdmin`.

At tilføje til projektets forudbetalte saldi hører også under fakturering. På OneUptime Cloud betales SMS, telefonopkald, WhatsApp og Telegram fra saldoen under **Projektindstillinger > Notifikationer > Notifikationskanaler**, og AI fra AI-kreditterne under **Projektindstillinger > AI > AI-kreditter**. Kun en Projektejer eller nogen med **Manage Billing** kan tilføje til dem eller ændre deres **Automatisk genopfyldning** — en Projektadministrator kan ikke. En besked om en saldo, der er ved at løbe tør, nævner, hvem der kan fylde den op, og kun de personer får en knap **Tilføj til saldo**, der virker, eller et link til siden.

Opret så mange ekstra teams, du vil — "Frontend-vagt", "Support", "Skrivebeskyttede revisorer" — og giv hvert enkelt de tilladelser, det har brug for. På OneUptime Cloud kræver det Scale-planen at oprette et team og ændre dets tilladelser.

**At oprette et team** beder om et navn og teamets **Adgang**, altså hvad teamets medlemmer må:

| Adgang | Hvad teamets medlemmer må |
| --- | --- |
| Projektadministrator | Oprette, ændre og slette alt i projektet, også dets indstillinger. Ikke fakturering, og ikke sletning af projektet. |
| Projektmedlem | Oprette, ændre og slette monitorer, hændelser, statussider og projektets øvrige ressourcer. |
| Seer | Læse alt i projektet og ikke ændre noget. |
| Vælg tilladelser senere | Intet endnu. Valgt fra start. |

:::steps
1. Åbn **Teams** i menuen **Produkter** under **Indstillinger**, og klik på **Opret team**.
2. Skriv teamets **Navn**, og vælg dets **Adgang**. Et navn, som et andet team i projektet allerede har, afvises, uanset store og små bogstaver og mellemrum, så teamene kan skelnes fra hinanden i enhver teamvælger. Beskrivelsen ligger under **Flere felter**.
3. Opret teamet. Et team med en rolle åbner på sin side **Medlemmer**, klar til at invitere personer; med **Vælg tilladelser senere** åbner det på sin side **Tilladelser**, hvor du tilføjer en snævrere rolle som `IncidentMember` eller enkelte tilladelser.
:::

Den rolle, du vælger, bliver teamets første tilladelse, for alle ressourcer i projektet, så snart teamet findes — præcis som hvis du havde tilføjet den med **Tilføj rolle** på teamets side Tilladelser. Du får kun tilbudt de roller, du selv har, fordi alle, du inviterer til teamet, får dets tilladelser, og den, der må oprette teams, men ikke ændre, hvad de må, bliver ikke spurgt. Kan rollen ikke tilføjes, oprettes teamet alligevel, og en besked over listen linker til det.

Hvor du finder det: åbn et team under **Teams** for at komme til **Medlemmer** og **Tilladelser**; dets brugerdefinerede roller og **Bloker tilladelser** ligger under **Yderligere indstillinger** nederst på siden Tilladelser, hvis sammenklappede overskrift viser, hvor mange af hver teamet har. Listen **Teams** markerer et team, der har samme navn som et andet team fra dengang, navne ikke behøvede at være forskellige, med **Samme navn som et andet team** og viser, hvor mange der er: sammenlign deres medlemmer, og omdøb så ét af dem med **Omdøb** i dets række.

Et teams side har et kort **Bruges af**: de vagtpolitikker, hvis eskaleringsregler tilkalder teamet, og alt det, teamet ejer, fra monitorer og statussider til SLOs, dashboards, infrastruktur og hændelser. Når du sletter et team, på dets side eller fra listen, siges dette først: dets politikker holder op med at tilkalde dets medlemmer, og det ejer dem ikke længere. Det, du ikke må åbne, tælles, men nævnes ikke.

## Tilladelser

En tilladelse er én evne. Der er to måder at give dem på, og begge ligger på teamets fane **Tilladelser**.

### Roller

En rolle samler et helt produktområde på ét af tre niveauer:

- **Admin** — det, Member gør, plus områdets egen konfiguration, som alvorlighedsgrader og tilstande for hændelser og advarsler, monitorstatusser og vedligeholdelsestilstande.
- **Member** — det daglige arbejde: oprette, ændre og slette områdets ressourcer med deres noter, ejere og skabeloner. For statussider og vagter gør Member alt, hvad Admin gør.
- **Viewer** — kun læsning.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` og så videre. Roller er næsten altid det, du vil have — de forbliver korrekte, efterhånden som OneUptime tilføjer funktioner, fordi en ny monitorrelateret tabel føjes til de eksisterende monitorroller i stedet for at kræve en ny tildeling fra dig.

**Tilføj rolle** spørger først, hvor langt rollen rækker. **Hele projektet** viser de fire roller, der dækker hele projektet — Projektejer, Projektadministrator, Projektmedlem og Seer — hver med en linje om, hvad den er til. **Ét område** viser områderne, hvert med sit produkts ikon: vælg et, og derefter niveauet. **Søg roller** finder enhver rolle ud fra navn, område eller hvad den gør.

Arbejdsgange og runbooks er undtagelsen. Begge kører kode i dit projekt — en arbejdsgang sine trin, en runbook sine scripts på dine Runners —, så `WorkflowMember` åbner arbejdsgange og deres kørsler og kører dem manuelt, og `RunbookMember` åbner runbooks og deres kørsler og kører dem: den starter en kørsel, fuldfører eller springer dens trin over og annullerer den. Ingen af dem opretter, ændrer eller sletter det, de kører; `WorkflowAdmin` og `RunbookAdmin` bygger dem. En rolle kører kun de runbooks, dens omfang når, så en `RunbookMember` begrænset til nogle labels kører de runbooks, der bærer dem. Se [Arbejdsgangstilladelser](/docs/workflows/configuration#tilladelser) og [Runbook-tilladelser](/docs/runbooks/configuration#tilladelser).

Et områdes regler (label-, ejer-, vagt-, grupperings- og påmindelsesregler), brugerdefinerede felter, SLA'er og hemmeligheder er projektkonfiguration: de kræver `ProjectAdmin`, uanset hvilken områderolle nogen har. Det samme gælder API-nøgler, teams og deres tilladelser, labels, SSO og domæner — Settings-rollerne tager sig af projektets tjenester, sonder, infrastruktur og integrationer, ikke af hvem der må hvad.

Fakturering har tre roller for sig selv. `BillingViewer` læser projektets fakturering — planen og abonnementet, fakturaer, forbrug, saldi, AI-kreditter, betalingsmetoder og faktureringskontaktoplysningerne — og ændrer intet. `BillingMember` henter desuden fakturaer og ændrer faktureringskontaktoplysningerne. `BillingAdmin` gør det, `BillingMember` gør, og slår SMS, telefonopkald, WhatsApp og Telegram til og fra. At ændre planen, betalingsmetoderne eller saldiene og at betale fakturaer kræver `ProjectOwner` eller **Manage Billing**; på faktureringssiderne er de knapper låst for alle andre og siger, hvem der må.

Alle {{PERMISSION_ROLE_COUNT}} roller står i [Tilladelsesreferencen](/docs/permissions/reference).

### Produktniveauer

Et produktniveau giver et team ét produkt, på ét niveau, og intet andet af projektet: `CloudAdmin`, `NetworkViewer`, `HostMember`. Hvert niveau gør med produktets egne poster, hvad en projektdækkende rolle gør med alle poster:

- **Seer** læser dér, hvad rollen Seer læser, og ændrer intet.
- **Medlem** opretter, ændrer og sletter også produktets poster, som et Projektmedlem gør.
- **Administrator** gør dér også, hvad en Projektadministrator gør: produktets indstillinger, dets forbindelser og legitimationsoplysninger og dets label- og ejerregler.

Et niveau når aldrig et andet produkt og heller ikke projektets indstillinger, teams, medlemmer, API-nøgler, SSO eller fakturering.

:::steps
1. Åbn teamets side **Tilladelser**.
2. Vælg under **Produktadgang** et niveau for hvert produkt, teamet arbejder med. Ryd et produkts niveau for at tage produktet fra teamet igen.
:::

- **Monitorer, Hændelser og de andre områder med egne roller** gives med **Tilføj rolle** under **Ét område**. Det samme gælder Telemetry-rollerne for Protokoller, Metrikker, Spor, Profiler og Undtagelser samt Security-rollerne.
- **AI / LLM, Inventar og Formularer** har kun niveauerne Seer og Administrator, fordi et Projektmedlem ikke ændrer noget i dem.
- **Et niveau er en tilladelse som alle andre.** Du kan begrænse det til nogle labels eller til ejede poster i tabellen med tilladelser, blokere det, lægge det i en brugerdefineret rolle eller give det til en API-nøgle. Som med alle tilladelser kan du kun give et niveau, hvis du selv har det, medmindre du er Projektejer. Hvis en blokering tager en del af et niveau fra dig, kan du heller ikke give det niveau; en Projektejer kan stadig, men ikke til en API-nøgle. En arbejdsgang handler som Projektadministrator, medmindre dens [Kør som](/docs/workflows/configuration#kør-som) siger noget andet, så det samme gælder alt, der lader nogen bygge arbejdsgange i hele projektet, f.eks. Projektmedlem eller `WorkflowAdmin`, hvis en blokering tager en del af Projektadministrator fra dig.
- **Et niveau læser produktets poster, ikke dets telemetri.** Et team med `HostViewer` ser projektets værter og har også brug for `TelemetryViewer` til deres diagrammer.
- **Monitorstatusser og sonder er fælles for hele projektet.** Alle medlemmer læser, hvad en status hedder, ligesom de læser labels. Den, der må sætte noget op, som en sonde arbejder for, f.eks. en netværksenhed, et vCenter eller en database, vælger en af projektets sonder til det.

### Granulære tilladelser

Hver enkelt evne kan også tildeles for sig — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` og {{PERMISSION_TOTAL_COUNT}} andre. Brug dem, når en rolle er for bred, og du skal give præcis én ting.

En tilladelse til at ændre eller slette noget når kun det, du også må læse, så giv den tilsvarende læsetilladelse med: `EditProjectIncident` ændrer ingen hændelse uden `ReadProjectIncident`. En post, der læses gennem en anden, f.eks. en note på en hændelse, kræver også en tilladelse til at læse den anden post: `ReadIncidentInternalNote` når ingen note uden en tilladelse til at læse hændelser, og `CreateIncidentInternalNote` tilføjer kun en note på en hændelse, du må læse. Rollerne indeholder allerede begge.

Det er også de nøgler, du bruger, når du opretter API-nøgler, og dem, API'et og Terraform-provideren forventer.

Den fulde liste står i [Tilladelsesreferencen](/docs/permissions/reference).

### Brugerdefinerede roller

En brugerdefineret rolle er et sæt tilladelser, du navngiver én gang og giver til teams og API-nøgler: fx en "Hændelsesansvarlig" med `IncidentMember`, `AlertMember` og `OnCallViewer` eller en "Teamleder". Hvert team og hver nøgle, du giver den, får de samme tilladelser, og du ændrer dem for dem alle ét sted. På OneUptime Cloud kræver brugerdefinerede roller Scale-planen, ligesom det at ændre et teams tilladelser. Ved selvhosting er de en del af Enterprise Edition: på Community Edition gælder de roller, dine teams og API-nøgler allerede har, fortsat, og de kan tages fra et team eller en nøgle eller slettes, men ikke oprettes eller ændres.

:::steps
1. Åbn **Teams** i menuen **Produkter** under **Indstillinger**. Fold **Indstillinger** ud i sidemenuen, vælg **Roller**, og klik på **Opret Brugerdefineret rolle**.
2. Skriv dens **Navn**, og vælg under **Tilladelser** de indbyggede roller, den samler, for hver ressource i projektet. Beskrivelsen ligger under **Flere felter**.
3. Opret rollen. Den åbner på sin side, hvor **Tilføj rolle** tilføjer endnu en indbygget rolle og **Tilføj tilladelse** (i menuen **⋯** på kortet) en enkelt tilladelse, hver med et omfang og etiketter, som på et team.
4. Klik på **Giv til et team** under **Teams med denne rolle**, eller på **Giv til en API-nøgle** under **API-nøgler med denne rolle**. Et teams side **Tilladelser** og en API-nøgles side har også **Tilføj brugerdefineret rolle**, under **Yderligere indstillinger**, og **Opret team** og **Opret API-nøgle** tilbyder under **Adgang** de brugerdefinerede roller, du kunne give.
:::

- Et teams medlemmer får hver tilladelse fra teamets brugerdefinerede roller, med samme omfang og samme etiketter, præcis som hvis teamet selv havde dem. En blokering på teamet vinder stadig.
- En rolle forbliver knyttet til de teams og API-nøgler, der har den: en ændring af den når dem alle med det samme, og rollens side fortæller, hvor mange teams, personer og nøgler det er. Den når også de arbejdsgange, der kører som den, og som rollens side viser under **Arbejdsgange, der kører som denne rolle**. **Fjern** tager rollen fra ét team eller én nøgle. Sletter du selve rollen, mister hvert team og hver nøgle, der har den, dens tilladelser; de beholder alt det andet, de har. Arbejdsgange, der kører som rollen, ville stoppe, så dens sletning viser dem og spørger, hvad de skal køre som fremover: standardtilladelserne eller en anden rolle, du kunne give et team. Den, der ikke kan redigere arbejdsgange, kan ikke slette den, før de er ændret.
- Du kan kun lægge i en rolle, og give et team eller en API-nøgle som rolle, hvad du kunne give det direkte: en rolle med en tilladelse, du ikke har med samme eller et bredere omfang, eller som en blokering tager en del af fra dig, afvises, og afvisningen nævner tilladelsen og blokeringen. En rolle indeholder aldrig `ProjectOwner`, og **Owners** og **Admin** får aldrig en.
- Et teams side **Tilladelser** og en API-nøgles side viser deres brugerdefinerede roller under **Yderligere indstillinger**, efter deres egne tilladelser; den sammenklappede overskrift siger, hvor mange de har. Hvad en rolle giver, ændres på rollens side, ikke på teamets eller nøglens.
- En API-nøgle får hver tilladelse fra sine brugerdefinerede roller, med de samme etiketter, som hvis nøglen selv havde dem, og en blokering på nøglen vinder stadig. En tilladelse, som rollen begrænser til det, nogen ejer, giver en nøgle intet: en nøgle ejer intet.
- De indbyggede roller står under **Indbyggede roller** nederst på siden **Roller**.

### Tillad og blokér

Hvert team har to lister:

- **Tilladelser** (tillad) — hvad dette team må.
- **Bloker tilladelser** — hvad dette team aldrig må, uanset nogen tilladt post.

Begge ligger på teamets side **Tilladelser**. Få teams har brug for en blokering, så blokerede tilladelser er klappet sammen under **Yderligere indstillinger** nederst på siden.

> [!WARNING]
> **Blokering vinder altid.** En blokeringspost uden labels fjerner evnen helt for teamet. En blokeringspost med labels fjerner den kun for ressourcer med de labels — nyttigt til "dette team må redigere monitorer, undtagen dem med label Production". En kørsel af et runbook har ingen labels, så når det gælder at starte kørsler og føre dem videre, tæller runbookets labels.

En tilladelse kan ikke bære begrænsningslabels i begge lister på én gang; OneUptime afviser den anden med en forklaring.

En brugers tilladte poster lægges sammen på tværs af alle brugerens teams, men en blokering gælder for alt, brugeren gør: en blokering uden labels på ét team fjerner evnen, også hvor et andet team tillader den, og en blokeringspost giver aldrig noget. Har nogen mindre adgang, end du forventer, så tjek hvert af deres teams for en blokering; har de mere, så tjek hvert team for en tilladelse.

### Ændring af en tilstand

En hændelse, en advarsel, en advarsels- eller hændelsesepisode og en vedligeholdelseshændelse skifter tilstand, og en monitor skifter status, med en ny række på deres tilstandstidslinje. **Bekræft**, **Løs**, **Skift tilstand**, siden **Tilstandstidslinje**, API'et og arbejdsgange tilføjer alle en. At tilføje den kræver tidslinjens egen oprettelsestilladelse sammen med en tilladelse til at læse den post, den ændrer:

| For at ændre tilstanden for | Kræves |
| --- | --- |
| En hændelse | **Create Incident State Timeline** |
| En advarsel | **Create Alert State Timeline** |
| En advarselsepisode | **Create Alert Episode State Timeline** |
| En hændelsesepisode | **Create Incident Episode State Timeline** |
| En vedligeholdelseshændelse | **Create Scheduled Maintenance State Timeline** |
| En monitor (dens status) | **Create Monitor Status Timeline** |

Posten får derefter den nye tilstand fra OneUptime selv, med det, der følger med, som hvornår en episode blev løst, eller hvornår en vedligeholdelseshændelse næste gang minder sine abonnenter om den. En ændring kræver altså ikke også en tilladelse til at redigere posten: en brugerdefineret rolle med **Create Incident State Timeline**, men uden **Edit Incident**, ændrer en hændelses tilstand. Vil du forhindre et team i at ændre tilstande, så bloker tidslinjens oprettelsestilladelse; en blokering af **Edit Incident** lader tilstandsændringer være. Labels, ejere og private poster indsnævrer tidslinjens oprettelsestilladelse, som de indsnævrer enhver anden, gennem den post, hvis tilstand den ændrer: se reglerne for omfang nedenfor.

Kun tilstanden skrives for dig. En note, der sendes med en ændring, sendes som dig og kræver notens egen tilladelse, som beskrevet i [Giv statussidens abonnenter besked om en tilstandsændring](/docs/incidents/states-and-severities#giv-statussideabonnenter-besked-om-en-tilstandsændring). At bekræfte en hændelses advarsler, mens du erklærer den, kræver det samme som at bekræfte hver af dem på deres egen side: **Create Alert State Timeline**, indsnævret gennem hver advarsel, og ingen **Edit Alert**. Se [Bekræft advarslerne, mens du erklærer](/docs/incidents/linked-alerts#bekræft-advarslerne-mens-du-erklærer).

## Omfang: hvor langt en tilladt rettighed rækker

Hver tilladt rettighed gives med et omfang: når du tilføjer den, ligger **Omfang** under **Flere felter** og starter på det første af disse svar:

| Omfang | Betydning |
| --- | --- |
| Alle ressourcer i projektet | Standarden, og hvad de fleste teams har brug for. Tilladelsen gælder for alle matchende ressourcer. |
| Kun ressourcer, de ejer | Tilladelsen gælder kun for ressourcer, som den handlende person eller det team, den er givet til, ejer — ikke for ressourcer, som kun et andet af vedkommendes teams ejer. |
| Kun ressourcer med bestemte etiketter | Tilladelsen gælder kun for ressourcer, der bærer mindst én af de valgte etiketter. |

En rolle tilbydes alle tre svar. En enkelt tilladelse, tilføjet med **Tilføj tilladelse**, tilbydes et omfang overalt, hvor et omfang indsnævrer den, med kun de svar, der gør det: **Create Workflow** kan begrænses til de arbejdsgange, et team ejer, eller til nogle labels, ligesom **Edit Workflow** kan, mens en tilladelse til noget, alle deler, som **Create Label**, ikke tilbyder noget omfang, fordi intet ville indsnævre den. En API-nøgles enkelte tilladelse tager labels overalt, hvor labels indsnævrer den. En blokering er aldrig begrænset til ejede ressourcer: den fjerner en tilladelse overalt eller, med labels, fra de ressourcer, der bærer dem.

**Ejede** er den enkleste måde at bygge en model på, hvor "I passer på jeres egne tjenester": giv et team `MonitorAdmin` med omfanget Ejede, og gør så teamet til ejer af de monitorer, det har ansvaret for. Det indsnævrer alle ressourcer, der kan have ejere — monitorer, hændelser, dashboards, tjenester, monitorgrupper, vagtplaner og lignende — og det, der hører til dem, såsom en vagtplans lag. Sonder, Runnere, AI-agenter, vagtplaner, netværkslokationer samt hændelses- og vedligeholdelsesskabeloner er det, andre ressourcer sættes op med, så en tilladelse med omfanget Ejede læser stadig dem alle, og du kan vælge enhver af dem; den ændrer og sletter kun dem, du eller dine teams ejer. En Runners nøgle, som lader den, der har den, optræde som Runneren, vises kun på de Runnere, du eller dine teams ejer. Projektkonfiguration (hændelsestilstande, labels) har ingen ejer, så en rolle med omfanget Ejede opfører sig normalt der. Data Observabilitys egne sider holder sig også til dit omfang: **Oversigt**, **Problemer** og tallet ved **Oversigt** tæller og viser kun de tabeller, tjek og pipelines, du må læse, og en handling på én tabel eller ét tjek, såsom **Kør nu**, når kun en, du må læse eller ændre.

Hvert teams tilladelse med omfanget Ejede rækker til det, teamet selv ejer, ikke til det, personens andre teams ejer. En person på to teams, hvor det ene har fået `IncidentMember` med omfanget Ejede og det andet `Viewer` med omfanget Ejede, ændrer de hændelser, det første team ejer, og dem, personen selv ejer, og ser kun de hændelser, det andet team ejer. En tilladelse med omfanget Ejede tilføjer også kun ejere til ressourcer, som personen eller det team, den er givet til, ejer, så det første team kan ikke gøres til ejer af det andet teams hændelser for at komme uden om det. En brugerdefineret rolles tilladelse med omfanget Ejede rækker til det, hvert team, der har fået rollen, ejer.

**Labels** er den mere manuelle udgave af samme idé: mærk ressourcer, og giv så tilladelser begrænset til de mærker.

En oplysning, som kun de, der må ændre en ressource, kan læse, f.eks. en monitors hemmelige nøgler, en Runners nøgle, en arbejdsgangs webhook-URL eller en netværksenheds SNMP-legitimationsoplysninger, følger også etiketterne. Med `Viewer` for hele projektet og `ProjectMember` begrænset til etiketten Production åbner du alle monitorer og ser kun de hemmelige nøgler for monitorerne med etiketten Production. Et filter på en sådan oplysning når kun de ressourcer, hvor du må se den, og sortering efter den afvises: en liste tilbyder ikke at sortere efter den, og (i) ved siden af dens navn fortæller hvorfor. I en redigeringsformular er en sådan oplysning, som du ikke må se på denne ressource, tom fra start, og lader du den stå tom, bevares det, der er gemt. Det samme gælder, når OneUptime viser ressourcer fra alle dine projekter, hvert projekt efter dine tilladelser dér, og når en oplysning læses gennem en anden ressource, f.eks. den rapport, som en sonde fører over sin SNMP-trapmodtager, og som en netværksenheds **Oversigt** viser: du ser den kun dér, hvor din tilladelse til at læse den rækker.

**En detalje om én ressource, der vises på en anden, følger den første ressources tilladelser.** Et datalagers følsomhed, eksponering og risikoscore, som dets tabeller, problemer, fund, adgange og scanninger viser, læses kun, hvor du må læse dem på selve datalageret: med en tilladelse begrænset til nogle etiketter på de datalagre, der har en af dem; med omfanget Ejede på de datalagre, du eller dine teams ejer; og aldrig på et datalager med en etiket, som en blokering fjerner. Det samme gælder enhver sådan detalje, såsom en scannings antal på de fund, den har tjekket, en cloud-kontos ID på dens datalagre og en playbook-kørsels status på de blokeringer, den har lavet, som du kun læser, når du må læse den sikkerhedssag, den kørte for. Andre steder står detaljen tom og vises aldrig som noget, den ikke er. Filtrering af en liste efter en sådan detalje, såsom tabeller efter deres datalagers risikoscore, finder kun de ressourcer, hvor du må læse den, og sortering efter den afvises, så længe listen indeholder en, hvor du ikke må.

**Dashboardet låser det, din tilladelse ikke når, og siger hvorfor.** På en ressource uden for den er **Rediger** og **Slet** låst, med besked om, hvilke etiketter din tilladelse er begrænset til, at den er begrænset til de ressourcer, du eller dine teams ejer, eller begge dele. Det samme gælder det, der hører til ressourcen, såsom dens ejere: på en monitor uden for dine etiketter eller en, som hverken du eller dine teams ejer, når din tilladelse har omfanget Ejede, er **Tilføj ejer** låst, og ejere kan ikke fjernes. Det, der hører til en monitor, men også nævner en anden ressource med egne etiketter, såsom de sonder, der tjekker den, eller en statussides monitorer, låses efter begges etiketter: en tilladelse begrænset til etiketter når det gennem den ene eller den anden, og en blokering med etiketter fjerner det gennem den ene eller den anden. Så en sondes **Slet** er låst, når hverken monitoren eller sonden har en etiket, som din tilladelse er begrænset til, med besked om det, og når en af dem har en etiket, som en blokering fjerner, med besked om hvilken. Tilføjelse af en afgøres, når du gemmer, fordi sonden vælges i formularen, og det samme gælder en række, der nævner en ressource, du ikke må læse. For at vide, om du ejer en ressource, spørger dens side OneUptime én gang, hvem der ejer den, og tilbyder de knapper, som svaret afgør, når det er kommet; en liste spørger én gang for rækkerne på skærmen. Lister låser hver række på samme måde, og sletning af flere rækker på én gang udelader dem, du ikke må slette, med besked om hvorfor.

**At handle på hele projektet kræver en tilladelse, der når det.** En regels **Kør nu** anvender reglen på alle projektets ressourcer, og et netværks regler for site-tildeling, enhedslabels og automatisk import på alle netværksenheder eller scanninger, så det kræver tilladelser med omfang over alle ressourcer i projektet: en tilladelse begrænset til labels eller til ejede ressourcer er ikke nok, og en blokering med labels på de ressourcer, en kørsel ændrer, afviser kørslen, fordi den også ville ændre ressourcerne med de labels. En global brugertilsidesættelse gælder for alle vagtpolitikker, så det at tilføje eller slette en kræver på samme måde tilladelsen til tilsidesættelser med omfang over alle ressourcer i projektet; et team med omfang over det, teamet ejer, eller over nogle labels, tilføjer tilsidesættelser i de vagtplaner og politikker. Se [Hvem der må tilføje tilsidesættelser](/docs/on-call/user-overrides#hvem-der-må-tilføje-tilsidesættelser). En helligdagskalender deles af hele projektet, så det at oprette, redigere eller slette en, eller en helligdag i den, kræver også tilladelsen til vagtplaner med omfang over alle ressourcer i projektet; et team med et snævrere omfang vælger stadig en kalender til lagene i sine egne vagtplaner. Se [Helligdage](/docs/on-call/schedules#helligdage).

Nogle roller gælder per definition hele projektet og tilbyder slet ikke noget omfang, fordi en indsnævring ville være meningsløs — "Faktureringsadministrator, men kun for den fakturering, jeg ejer" beskriver ingenting:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Ejere

En ejer er en bruger eller et team, der er knyttet til én bestemt ressource. De fleste ressourcer, der repræsenterer noget, du driver — monitorer, hændelser, advarsler, vedligeholdelseshændelser, vagtpolitikker, dashboards, tjenester, statussider, arbejdsgange, runbooks og SLO'er — har en fane **Ejere**.

Ejere har to opgaver:

1. **Notifikation.** Ejere er dem, OneUptime giver besked, når der sker noget med ressourcen — en monitor går ned, en hændelse oprettes, et SLO begynder at bruge af sit fejlbudget.
2. **Adgang, når du beder om det.** Ejerskab er dét, tilladelsesomfanget `Owned` (Ejede) opløses imod. En bruger matcher, hvis vedkommende personligt er ejer, eller hvis et af brugerens teams er ejer.

Ejerskab i sig selv giver ingenting. At eje en monitor giver ikke ret til at redigere den, medmindre et af dine teams også har en monitortilladelse. Ejerskab indsnævrer adgang; det udvider den aldrig.

Hvem der ejer en ressource, læses gennem ressourcen. Ejerne af en monitor eller af en anden ressource vises, læses, tilføjes og fjernes kun af en, der må læse ressourcen, og en tilladelse til ejere alene når ikke ejerne af en ressource, du ikke må læse. Tilføjelse og fjernelse af ejere holder sig også til omfanget af den tilladelse, der giver lov til det: med omfanget `Owned` når den kun de ressourcer, som du eller et af dine teams allerede ejer, uanset hvor mange flere du må læse, så at du må læse en monitor, giver dig ikke lov til at gøre dig selv til dens ejer. En ejer tilføjes eller fjernes, men flyttes aldrig til en anden ressource.

### Ejere af teams

Et team har også ejere: de personer og teams, der passer på det. De vises på teamets side og i listen over teams og tilføjes og fjernes med **Edit Team**. Teamene **Owners** og **Admin**, der følger med alle projekter, har ingen. For at tilføje eller fjerne ejere af flere teams på én gang markerer du dem i listen over teams og vælger **Tilføj ejer** eller **Fjern ejer** under **Massehandlinger**; **Owners** og **Admin** springes over.

Seks teamtilladelser kan begrænses til omfanget Ejede: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** og **Edit Team Permissions**. Med omfanget Ejede rækker hver af dem kun til de teams, som du eller det team, den er givet til, ejer, med deres medlemmer, tilladelser, brugerdefinerede roller og compliance-indstillinger. Den, der opretter et team med **Create Team** med omfanget Ejede, bliver dets første ejer. Læsning af teams indskrænkes aldrig: et team vælges overalt som ejer, som vagthavende og som modtager, så alle, der må læse teams, ser alle teams, hvem der er i dem, og hvad de må.

Der er to måder at lade folk passe på deres egne teams. Gør et team til sin egen ejer, og giv det **Invite New Members** og **Remove Team Members** med omfanget Ejede: dets medlemmer inviterer så folk til teamet og fjerner dem. Eller tilføj personer som ejere af deres teams, og giv teamet **Members** de samme to tilladelser med omfanget Ejede: hver person passer så på de teams, vedkommende ejer. Når du inviterer nogen, giver du dem teamets tilladelser, og du kan kun give tilladelser videre, som du selv har: et medlem af et team har dets tilladelser gennem teamet og kan derfor invitere folk til det, medmindre en blokering tager en del af de tilladelser fra medlemmet.

**Edit Team Permissions** med omfanget Ejede giver kun tilladelser og brugerdefinerede roller til de teams, den rækker til, og fjerner dem kun dér; som overalt kan du kun give det, du selv har, og som ingen blokering tager fra dig. Den ændrer aldrig selve en brugerdefineret rolle: en brugerdefineret rolle kan gives til ethvert team, så det kræver **Edit Team Permissions** for hele projektet at ændre den.

## Labels

Labels er projektdækkende mærker, du sætter på ressourcer. De har to formål: filtrering og gruppering i dashboardet og begrænsning af tilladelser som beskrevet ovenfor.

En labelbegrænsning er opfyldt, hvis ressourcen bærer **mindst ét** af tilladelsens labels. En ressource helt uden labels opfylder ingen labelbegrænset tilladelse.

En post uden egne labels, f.eks. en note på en hændelse, en meddelelse på en statusside eller en AI-indsigt om en tjeneste eller en vært, bærer labels fra de poster, den hører til eller handler om. En tilladelse begrænset til labels når den, når en af de poster bærer et af tilladelsens labels, og en blokering med labels fjerner den, når en af dem bærer et blokeret label, ved læsning, ændring og sletning ens. En post, der ikke handler om nogen af dem, f.eks. en AI-indsigt om projektet som helhed, hører til projektet: en labelbegrænsning afgrænser den ikke, og en blokering med labels fjerner den ikke. Labels fra en slettet statusside bliver siddende på dens meddelelser: en blokering med et af disse labels fjerner dem stadig, også efter at de er sat på andre sider. En AI-indsigt, der ikke siger, hvad den handler om, læses kun af dem, der må læse alle indsigter.

Hvor du finder det: **Projektindstillinger > Grundlæggende > Etiketter**. Et nyt labels farve er allerede valgt, når dets formular åbner, en farve, som de labels, siden viser, endnu ikke bruger; vælg en anden, hvis du vil. På OneUptime Cloud kræver det Growth-planen at oprette og ændre labels.

## Telemetri

Logs, traces, metrics, undtagelser, profiler og sessionsafspilninger hører til den ressource, der sendte dem: en tjeneste, en vært, en Kubernetes-klynge, en monitor, en RUM-applikation og lignende. En telemetritilladelse læser så langt, som dens omfang rækker:

- **Alle ressourcer** læser telemetrien fra alle ressourcer i projektet.
- **Ejede** læser telemetrien fra de ressourcer, du eller et af dine teams ejer, og telemetri, der ikke nævner nogen ressource.
- **Labels** læser telemetrien fra de ressourcer, der bærer et af tilladelsens labels.

En blokering med labels på en telemetritilladelse udelader telemetrien fra de ressourcer, der bærer de labels, uanset hvad du ellers har. Det gælder overalt, hvor telemetri læses: stifinderne og deres diagrammer, filtre og attributlister, eksporter, sessionsafspilninger og det, AI-assistenten læser for dig. Det gælder også, når en ressource er slettet, så længe dens telemetri opbevares. Ejede og Labels læser ikke længere telemetrien fra en slettet ressource. Listen over metriknavne viser de metrics, som en tjeneste, du må læse, rapporterer, og de metrics, som ingen tjeneste rapporterer, f.eks. værts- og klyngemetrics. Må du også læse telemetri fra andre slags ressourcer, f.eks. værter eller klynger, viser den alle metriknavne.

Sletning af telemetri holder sig til de samme ressourcer: en sletning når rækkerne fra de ressourcer, som både din tilladelse til at læse signalet og din tilladelse til at slette det når, minus dem, en blokering med labels på en af dem fjerner, og den foretages i ét projekt ad gangen.

Monitorlogs, SLO-historik, netværksflows og omkostningsfordelinger for Kubernetes læses på samme måde, gennem den monitor, det SLO, den netværksenhed eller den klynge, de hører til: Ejede og Labels når rækkerne for de poster, du må læse, og en blokering med labels udelader rækkerne for de poster, der bærer de labels. Revisionsloggen og trusselsefterretningsindikatorerne læses i hele projektet af den, der må læse dem.

## API-nøgler

API-nøgler får tilladelser direkte, på selve nøglen, eller gennem de brugerdefinerede roller, de får — de tilhører ikke teams og påvirkes ikke af teammedlemskab.

- Tildel de samme granulære tilladelser, roller og brugerdefinerede roller, som du ville give et team.
- Nøgler understøtter **blokerede tilladelser** og **labelbegrænsninger** på samme måde som teams.
- Nøgler understøtter **ikke** omfanget Ejede. Ejerskab opløses mod en bruger, og en nøgle er ikke en bruger, så giv nøgler den adgang, de har brug for, eksplicit. En brugerdefineret rolles tilladelse med omfanget Ejede giver en nøgle intet.

**At oprette en nøgle** beder om et navn og nøglens **Adgang**:

| Adgang | Hvad nøglen må |
| --- | --- |
| Projektadministrator | Oprette, ændre og slette alt i projektet, også dets indstillinger. Ikke fakturering, og ikke sletning af projektet. |
| Projektmedlem | Oprette, ændre og slette monitorer, hændelser, statussider og projektets øvrige ressourcer, som et projektmedlem kan. |
| Seer | Læse alt i projektet og ikke ændre noget. |
| En brugerdefineret rolle | Alt, hvad rollen tillader, undtagen det, den begrænser til ressourcer, som nogen ejer. Vises, når dit projekt har en, du kunne give. |
| Vælg tilladelser senere | Intet endnu. Valgt fra start. |

:::steps
1. Åbn **Projektindstillinger > Avanceret > API-nøgler**, og klik på **Opret API-nøgle**. På OneUptime Cloud kræver API-nøgler Growth-planen.
2. Skriv nøglens **Navn**, og vælg dens **Adgang**. Beskrivelsen og udløbsdatoen ligger under **Flere felter**; en nøgle udløber et år efter den dag, den oprettes, medmindre du vælger en anden dato, og den sammenklappede sektion siger det.
3. Opret nøglen. OneUptime viser den én gang, i en dialog: kopiér den dér. Derefter åbner dens side.
:::

Den rolle, du vælger, bliver nøglens første tilladelse, så snart nøglen findes, præcis som hvis du havde tilføjet den på nøglens side. Du får kun tilbudt de roller, du selv har — en nøgle kan aldrig få mere, end den, der giver den, har — og den, der må oprette nøgler, men ikke ændre, hvad de må, bliver ikke spurgt.

På en nøgles side viser **Brugerdefinerede roller**, under **Yderligere indstillinger**, nøglens brugerdefinerede roller, så snart dit projekt har en, og **Tilføj brugerdefineret rolle** giver den en mere. **Tilføj rolle** tilføjer en rolle fra den samme liste, som et teams fane Tilladelser tilbyder, og **Tilføj tilladelse** (i kortets menu **⋯**) tilføjer én granulær tilladelse. **Bloker tilladelser** ligger under **Yderligere indstillinger** nederst på siden, hvis sammenklappede overskrift viser, hvor mange nøglen har.

> [!TIP]
> Giv hver integration sin egen nøgle med det snævreste sæt tilladelser, der virker, så du kan tilbagekalde én uden at forstyrre de andre.

## Sådan afgør OneUptime, om en forespørgsel er tilladt

For en indlogget bruger, i rækkefølge:

```mermaid title="Sådan afgøres en forespørgsel"
flowchart TB
    Request["En forespørgsel"]
    Teams["Dine teams i dette projekt<br/>(kun accepterede invitationer)"]
    Block{"En blokering uden labels<br/>på denne handling?"}
    Allow{"En tilladelse,<br/>der tillader den?"}
    Scope["Indsnævr til dens omfang:<br/>Alle, Ejede eller Labels"]
    LabelBlocks["Udelad de poster, en<br/>blokering med labels fjerner"]
    Read["Hold ændringer og sletninger<br/>til det, du må læse"]
    Refused["Afvist"]
    Allowed["Tilladt, på de<br/>resterende poster"]
    Request --> Teams --> Block
    Block -->|"ja"| Refused
    Block -->|"nej"| Allow
    Allow -->|"nej"| Refused
    Allow -->|"ja"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Find de teams, brugeren tilhører i dette projekt — kun accepterede invitationer tæller. En forespørgsel når kun posterne i dette projekt: en post i et andet projekt, angivet med sit id eller i et filter, behandles, som om den ikke fandtes.
2. Saml alle tilladelsesrækker fra de teams — tilladte og blokerede, hver med labels og omfang.
3. Tjek blokeringslisten først. En blokering uden labels på en hvilken som helst tilladelse, som måltabellen accepterer for denne handling, afviser forespørgslen med det samme, uanset hvilket team den er sat på.
4. Tjek tilladelseslisten. Forespørgslen kræver mindst én tilladelse, som måltabellen accepterer for denne handling. For en driftsressource — en monitor, en hændelse, et dashboard og lignende — tæller den tilsvarende **All Operational Resources**-tilladelse (Create, Read, Edit eller Delete) også, medmindre den selv er blokeret.
5. Anvend omfanget. Tildelinger med omfanget Ejede indsnævrer forespørgslen til ejede ressourcer; labelbaserede indsnævrer til matchende labels. Er en anden tildeling for samme handling bredere, vinder den bredere. En tildeling med omfanget Ejede og en labelbaseret tildeling for samme handling, f.eks. på to teams, når deres ressourcer sammen: de ressourcer, der bærer et af labelsene, og de ressourcer, du eller den ejede tildelings team ejer. En post uden egne labels, f.eks. en note på en hændelse, matcher en labelbaseret tildeling, når en af de poster, den hører til, bærer et af tildelingens labels. Poster, der læses gennem sådan en post, følger den: noterne på en sikkerhedssag nås, når den hændelse, sagen nævner, bærer et af tildelingens labels. En **All Operational Resources**-tilladelse begrænset til labels indsnævrer på samme måde: den når de driftsressourcer, der bærer et af dens labels, som ressourcens egen tilladelse begrænset til de samme labels ville. En oprettelse afgrænses på samme måde: en tilladelse til at oprette statussider begrænset til labels opretter kun statussider, der bærer et af dens labels, og en tilladelse til at oprette noter på hændelser begrænset til labels tilføjer kun noter på hændelser, der bærer et, medmindre en anden tilladelse til oprettelsen når hele projektet; en oprettelse uden for dem afvises med en besked, der nævner de labels, den tillader. En tilladelse til at oprette med omfanget Ejede opretter kun en ressource med egne ejere, f.eks. en monitor eller en statusside, for en person, som bliver dens ejer, og kun en note på en hændelse, som du eller et af dine teams ejer. En ændring af de labels, en post bærer, afgrænses på samme måde: med en tilladelse til at ændre den begrænset til labels beholder posten mindst ét af dem, medmindre en anden tilladelse til at ændre den når hele projektet, og en ændring, der fjerner det sidste af dem, afvises med en meddelelse, der nævner de tilladte labels. Når din tilladelse til at oprette en slags post kun når det, du ejer, bliver du gjort til ejer af det, du opretter, før der sker noget andet med det, og oprettelsen afvises, uden at noget bliver tilbage, hvis det ikke kan lade sig gøre. En privat hændelse, advarsel eller episode indsnævres yderligere: kun tilladelserne fra de teams, der ejer den, når den, ud over alle tilladelser fra en person, der er angivet som dens ejer. Se [Private hændelser, advarsler og episoder](/docs/permissions/index#private-hændelser-advarsler-og-episoder).
6. Anvend labelblokeringer. En blokering med labels afviser forespørgslen, hvis målressourcen bærer et af dem. En blokering med labels på en **All Operational Resources**-tilladelse fjerner de ressourcer, der bærer de labels, fra det, tilladelsen giver. Når en post ikke har egne labels, f.eks. en note på en hændelse eller en meddelelse på en statusside, udelader en blokering med labels posten ved læsning, ændring og sletning, hvis en post, den hører til, bærer et af de labels. En liste med poster fra alle dine projekter på én gang, f.eks. hændelserne på din startside, afgrænser hvert projekts poster med dine blokeringer og tildelinger i det projekt. En blokering med labels på en tilladelse til at oprette afviser en ny post, der bærer et af dens labels eller, for en post uden egne labels, hører til en post, der bærer et. En blokering med labels på en tilladelse til at ændre forhindrer dig i at give en post et af dens labels eller, for en post uden egne labels, i at pege den på en post, der bærer et.
7. Hold ændringer og sletninger til det, du må læse. En ændring eller sletning afgrænses af dine læsetilladelser såvel som af tilladelsen til ændringen: en post, du ikke må læse — uden for dine labels eller ejere, eller med et label, som en blokering af læsning fjerner — er ikke en, du må ændre eller slette, og en blokering uden labels af læsning af en slags post fjerner også ændring og sletning af den. En post, der læses gennem en anden, f.eks. en note på en hændelse eller en meddelelse på en statusside, nås kun gennem en post, du må læse: uden tilladelse til at læse hændelser når en tilladelse til noter ingen note, en blokering med labels af læsning af hændelser udelader noterne på de hændelser, der bærer dem, og er din tilladelse til at læse hændelser begrænset til omfanget Ejede, når en tilladelse til noter kun noterne på de hændelser, som du eller et af dine teams ejer. En sådan post oprettes også kun under en post, du må læse: en note kun på en hændelse, du må læse, og en meddelelse kun på statussider, du må læse, hver eneste af dem; angiver du en post, du ikke må læse, afvises det, som om den ikke fandtes. Med en tilladelse, der er begrænset til omfanget Ejede, kommer en meddelelse kun på statussider, som du eller et af dine teams ejer, hver eneste af dem. Med en sådan tilladelse skal et link mellem to netværksenheder eller to lokationer have mindst én ende, som du eller et af dine teams ejer. En ændring følger samme regel: en post, der flyttes under en anden, f.eks. en meddelelse, der sættes på en anden statusside, kommer kun under en post, du må læse, og det, den allerede hører under, forbliver, som det er. De poster, en oprettelse eller en ændring angiver i en liste, f.eks. monitorerne på en hændelse eller tjenesterne på en advarsel, holdes til din tilladelse til at læse dem, når du har en, og altid til en blokering med labels af læsning af dem: en post uden for dem afvises, som om den ikke fandtes, mens en post, som listen allerede har, bliver stående. Den ene post, som en oprettelse eller en ændring angiver i et felt for sig, f.eks. monitoren på en advarsel eller den monitor, en statusside viser, følger samme regel, og det gør de poster, en skabelon udfylder, også, f.eks. de monitorer og statussider, en hændelsesskabelon tilføjer til en hændelse, der oprettes ud fra den; OneUptimes globale sonder og AI-agenter forbliver åbne for alle projekter. En ændring eller sletning af én post, angivet med dens ID, som ikke når noget, besvares, som om posten ikke fandtes (`404`), når du ikke må læse den, og afvises, når du må læse den, men ikke ændre den. En læsning af én post ud fra dens ID besvares med `404` på samme måde, når posten ikke findes, eller du ikke må læse den.

Hvert felt i en post læses med postens egen læsetilladelse: en tilladelse til en anden slags post åbner det aldrig. Nogle felter er bevidst snævrere. Hemmeligheder læses kun af personer, der må redigere eller administrere den post, de hører til, f.eks. en monitors nøgler til indgående anmodninger og indgående e-mail og dens serveragentnøgle eller en arbejdsgangs webhook- og e-mailnøgler. At se optagelsen af en sessionsafspilning kræver **Watch Session Replays**, ikke kun **List Session Replays**. Telemetri læses signal for signal: **Read Logs** læser logs, **Read Traces** læser traces, og **Read Metrics** læser metrics, metrikdiagrammer inklusive.

Felter følger samme regel. En blokering uden labels på et felts tilladelse fjerner feltet, og for en driftsressource åbner den tilsvarende **All Operational Resources**-tilladelse hvert felt, som alle, der må læse eller ændre posten, må åbne — men ikke et felt, der bevidst er snævrere, som en hemmelig nøgle.

En indstilling, der indeholder legitimationsoplysninger, angives kun af en, der må læse den. En oprettelse eller en ændring angiver en SMTP-server, en opkalds- og SMS-udbyder, SNMP-legitimationsoplysninger, en videoopkaldsforbindelse, en API-nøgle eller en ekstern MCP-server — som den SMTP-server, en statusside sender e-mail med — kun når du må læse den slags indstilling; en, du ikke må læse, afvises, som om den ikke fandtes, mens en post beholder den, den allerede angiver. At søge efter numre at købe hos en opkalds- og SMS-udbyder eller vise de numre, den ejer, kræver samme læseadgang. Et arbejdsgangstrin handler som en Projektadministrator, men får aldrig lånt læseadgangen til en indstilling, der indeholder legitimationsoplysninger: det angiver ingen af dem; det må en person, der må læse dem, gøre.

Samme regel afgør alt andet, der spørger, om du har en tilladelse: handlinger, der ikke er en simpel læsning eller skrivning — at tilføje SMS-, opkalds- eller AI-kredit, betale en faktura eller teste en notifikationsregel — og de knapper, OneUptime viser. En knap, du ikke må bruge, vises låst og siger hvorfor; er en blokering i et af dine teams grunden, nævner den den blokerede tilladelse.

Liveopdateringer følger samme regel. Når en post oprettes, ændres eller slettes, giver OneUptime besked til de åbne sider hos de personer, der må læse posten, og ingen andre. Det, der begrænser, hvad du må læse, begrænser også dine liveopdateringer: labels, ejere, en blokering med labels, en privat hændelse eller en andens AI-samtale. Når en ændring tager en post fra dig, for eksempel når den gøres privat, får dine åbne sider også besked, så de holder op med at vise den. En ændring af dine tilladelser, en blokering eller at du ikke længere er master admin, når dine åbne sider med det samme.

Liveopdateringer slutter også med det login, der startede dem. Når du logger ud, skifter adgangskode eller bliver blokeret, stopper liveopdateringerne på dine åbne sider med det samme. En åben side fornyer sit login hvert 15. minut og fortsætter derefter med liveopdateringerne; kan login ikke fornyes, sender siden dig til login-siden. Et projekt, der kræver SSO, giver kun liveopdateringer til sider, der er logget ind med SSO, ligesom med alt andet.

Enhver logget ind bruger har derudover et lille sæt automatiske tilladelser, der dækker ting som at læse sin egen profil og sine egne notifikationsregler. Det er ikke administratorrettigheder, og de giver ikke adgang til andres data.

Opløste tilladelser caches pr. bruger og projekt og opdateres, når teammedlemskab eller teamtilladelser ændres. Ændrer du tilladelser, og en bruger ikke ser ændringen med det samme, så bed vedkommende genindlæse.

### Private hændelser, advarsler og episoder

En hændelse, en advarsel eller en episode, der er markeret som privat, kan kun ses af dens ejere — de personer, der er angivet som dens ejere, og medlemmerne af dens ejerteams, der har accepteret deres invitation — og af Projektejere og Projektadministratorer.

En sådan post ændres kun med tilladelserne fra de teams, der ejer den, og fra de personer, der er angivet som dens ejere. Den, der er angivet som ejer, handler på den med alle de tilladelser, vedkommende har. Alle andre handler kun på den med tilladelserne fra deres teams, der ejer den, hver med sit eget omfang og sine egne labels: et andet teams tilladelse når ingen privat post, som det team ikke ejer. Det gælder alt, hvad der gøres ved posten og det, der hører til den — at redigere den, ændre dens tilstand, dens noter, ejere, roller, labels, tilknyttede advarsler, episodemedlemmer og opkald, og at slette den — fra dashboardet, API'et, massehandlinger, Slack, Microsoft Teams eller OneUptime AI. Projektejere og Projektadministratorer ændrer enhver privat post, og en API-nøgle gør det kun med `ProjectOwner` eller `ProjectAdmin`.

| En person i team 1 og team 2 | En privat hændelse, som team 2 ejer | En offentlig hændelse, som team 2 ejer |
| --- | --- | --- |
| Team 1 har `ProjectMember`, team 2 har `Viewer` | Ser den og ændrer intet | Ændrer den via team 1 |
| Team 1 har `IncidentMember` med omfanget Ejede, team 2 har `Viewer` | Ser den og ændrer intet | Ser den og ændrer intet |
| Team 2 har også `IncidentMember` | Ændrer den via team 2 | Ændrer den via begge teams |

Et team, der ejer private poster, men ikke har nogen tilladelser, et team, der kun bruges til at samle personer, lader sine medlemmer se dem og ændre ingen af dem. På en privat posts side er en ændring, som personens teams, der ejer den, ikke må foretage, låst og siger hvorfor. For at give lov til den skal du give et team, der ejer den, tilladelsen, gøre et team med tilladelsen til ejer eller gøre personen til ejer.

Det, der gøres i forbindelse med en privat post, følger samme regel: at tilkalde nogen om den (**Udfør vagtpolitik**, **Tilkald nu** og tilkaldelse fra Slack, Microsoft Teams, Mattermost eller OneUptime AI), at starte en runbook for den eller føre den kørsel videre, og at godkende, prøvekøre eller afvise en rettelse, som OneUptime AI har foreslået for den. Hver af dem kræver sin egen tilladelse, f.eks. at tilkalde via vagtpolitikker eller at starte runbook-kørsler, og på en privat post låner kun de teams, der ejer den, den ud, ud over de personer, der er navngivet som dens ejere. Alle andre afvises med begrundelsen, og intet tilkaldes, køres eller ændres.

Det, der gøres og sendes om en privat post, læses kun af dem, der må læse posten: dens kørsler af vagtpolitikker, dens runbook-kørsler, de rettelser, der er foreslået for den, og logfilerne over de e-mails, SMS'er, opkald, push-notifikationer, chatbeskeder, webhooks og AI-forespørgsler, OneUptime har sendt om den. De personer, der tilkaldes om den, ser stadig deres tilkaldelse.

Når en privat post slettes, slettes alt dette med den, uanset hvordan den slettes: én ad gangen eller mange på én gang, fra dashboardet, API'et, Terraform eller MCP, ved opbevaringen af løste poster eller sammen med dens projekt. Runbook-kørsler og rettelser slettes med den hændelse eller advarsel, de er knyttet til, privat eller ej.

De kommandoer, en Runner har kørt for en runbook-kørsel eller en rettelse, med det, de udskrev, læses kun af dem, der må læse kørslen eller rettelsen. De slettes med kørslen. Kommandoerne fra en slettet rettelse bevares som en registrering af, hvad der blev kørt på din infrastruktur, og kun Projektejere og Projektadministratorer læser dem. De kommandoer, OneUptime AI har kørt for sit eget arbejde, følger det arbejde. Dem fra en chat, i Spørg AI eller i en hændelses eller advarsels AI-samtale, læses kun af den person, der spurgte, ikke af Projektejere eller Projektadministratorer, og af ingen, når chatten er slettet. Dem fra en undersøgelse læses af dem, der må læse den hændelse eller advarsel, den undersøgte, og, når den post er slettet, kun af Projektejere og Projektadministratorer. En API-nøgle læser ingen chats kommandoer.

OneUptime AI's arbejde i din kode følger også en privat hændelse eller advarsel. De Code-opgaver, der er startet fra dens undersøgelse eller fra en af dens rettelser, svarene på dem og de pull requests, de har åbnet, læses kun af dem, der må læse posten, i Codes lister, filtre, søgninger og optællinger som på en opgaves egen side, og, når posten er slettet, kun af Projektejere og Projektadministratorer. At åbne en pull request fra en privat post, med **Åbn pull request med rettelse**, med **Åbn en pull request til koden** under en af dens rettelser eller for et af handlingspunkterne i dens postmortem, kræver det samme som at godkende dens rettelser, gennem de teams, der ejer den, ud over de personer, der er navngivet som dens ejere. Alle andre afvises med begrundelsen, og på postens side er de knapper låst og fortæller hvorfor. Alle med adgang til repositoriet læser pull requesten, så en om en privat post siger, hvad ændringen gør, og intet om posten, hverken dens titel eller undersøgelsens analyse. En Runner fra før denne ændring får ikke sådan en rettelse, og opgaven mislykkes med besked om at opdatere Runneren.

Det arbejde, der kun indeholder en privat hændelse eller advarsel, følger den også: en Code-opgave, som nogen har bedt om med posten som kontekst eller tilføjet den til i et svar, opgaven for et handlingspunkt fra en postmortem, og en pull request, som OneUptime AI har åbnet fra postens AI-samtale eller fra Spørg AI, da der blev spurgt om den. Hver læses kun af dem, der må læse alle de poster, den indeholder, og, når en af dem er slettet, kun af Projektejere og Projektadministratorer. Anmodningen for et handlingspunkt i en privat hændelse nævner kun hændelsen ved dens nummer og beder OneUptime AI om at holde den ude af pull requesten.

Arbejde, som OneUptime AI har gemt, eller som et svar senere har tilføjet en privat post til, følger posten, som den er nu:

- En pull requests produktionsgennemgang viser, tæller og nævner kun de hændelser, du må læse nu. OneUptime AI's punkter om de andre udelades. Kommentaren, der allerede står på pull requesten, forbliver, som den var.
- En pull request, som OneUptime AI åbner fra en chat, indeholder også de hændelser og advarsler, som chatten åbnede én for én, og dem fra en liste, hvis titel pull requesten citerer.
- En undtagelses rettelse, en undersøgelses rettelses-pull request, et traces ydeevnerettelse, en rettelses pull request til koden og den rettelse, der er i gang for en AI-indsigt eller for en funktion i Profiler, siger, at en opgave er skjult, når den indeholder en privat hændelse eller advarsel, du ikke kan åbne. De viser hverken dens fremskridt eller dens pull request.

En post, der nævner en privat post uden at være en del af den, såsom et Data Security-problem, en sikkerhedssag, en formularindsendelse, en sessionsoptagelse eller en offentlig advarsel eller hændelse i en privat episode, læses som før. Kun de, der må læse den private post, ser dens titel og øvrige felter der: for alle andre finder et filter på dem den ikke, og en liste, der nævner den, kan ikke sorteres efter dem.

Arbejdsgange handler ikke på private poster. Trinene i en arbejdsgang handler som Projektadministrator, men låner aldrig dens adgang til at se private hændelser, advarsler og episoder: de finder ingen, ændrer ingen og føjer intet til en, og en arbejdsgang starter ikke på en eller på noget, der hører til en. Se [Hvad arbejdsgangstrin må gøre](/docs/workflows/configuration#hvad-arbejdsgangstrin-må-gøre).

### Regler, der tilhører teams

En vagtregel for hændelser eller advarsler, en vagtregel for episoder, en ejerregel for hændelser og en notifikationsregel for Slack eller Microsoft Teams kan tilhøre teams. En regel, som intet team ejer, tilhører projektet: alle, hvis tilladelser lader dem ændre regler af den slags, kan ændre den. En regel, som teams ejer, ændres og slettes kun med tilladelserne fra de teams, der ejer den, og af Projektejere og Projektadministratorer. Alle, der må læse regler, kan stadig læse den og se, hvilke teams der ejer den.

Vælg teamene i reglens formular, i **Ansvarlige teams** under **Flere felter**. Det kræver regeltypens tilladelse til ansvarlige teams, fx `CreateIncidentOnCallRuleOwningTeam`, som Projektejere og Projektadministratorer har. At tilføje eller fjerne en regels teams ændrer reglen, så når teams ejer en regel, er det kun dem og Projektejere og Projektadministratorer, der ændrer, hvem der ejer den. I en liste over regler er en regel, som kun andre teams ejer, skrivebeskyttet for dig: dens handlinger til at redigere og slette er låst og nævner de teams, der ejer den.

Hvert teams tilladelse rækker til de regler, som teamet ejer. En, der er med i to teams, hvor det ene må redigere vagtregler og det andet kun læse dem, redigerer alle regler, som intet team ejer, og det første teams regler, og læser kun de regler, som kun det andet team ejer. En API-nøgle ændrer kun en regel, som teams ejer, med `ProjectOwner` eller `ProjectAdmin`; et arbejdsgangstrin handler som Projektadministrator. Gennem API'et og Terraform er en regels ansvarlige teams selvstændige poster, fx `oneuptime_incident_on_call_rule_owning_team`.

## Opskrifter

**Et team, der kun kigger med.** Opret teamet med **Seer** under **Adgang**. For kun nogle områder vælger du **Vælg tilladelser senere** og tilføjer de områdespecifikke `*Viewer`-roller, teamet skal se.

**Vagtingeniører, der passer deres egne tjenester.** Giv teamet `MonitorAdmin`, `IncidentMember` og `OnCallMember` med omfanget **Ejede**, og tilføj så teamet som ejer af de monitorer, vagtpolitikker og vagtplaner, det driver. Hvad dets folk opretter med disse tilladelser, ejer de allerede.

**Konsulenter holdt væk fra produktion.** Giv teamet de roller, det har brug for, med omfanget **Alle**, og tilføj så en **blokeret tilladelse** (under **Yderligere indstillinger** på teamets side Tilladelser) for de følsomme evner, begrænset til labelet `Production`.

**En CI-pipeline, der kun melder udrulninger.** Opret en API-nøgle med **Vælg tilladelser senere**, og tilføj så kun de granulære tilladelser, den har brug for, på dens side — ingen roller.

**En, der ikke må ændre faktureringen eller se fakturaer.** Giv vedkommende `ProjectMember`, ikke `ProjectAdmin`: en Projektadministrator kan ikke ændre planen, betalingsmetoderne eller saldiene, men læser og henter fakturaer. Skal nogen kunne læse faktureringssiderne uden at ændre noget, så giv dem `BillingViewer`.

Når adgangen ikke er, som du forventer:

:::details Nogen kan ikke se eller ændre noget, de burde kunne
Tjek, at de har accepteret invitationen: et afventende teammedlem har ingen tilladelser. Åbn derefter hvert af deres teams: en blokering uden labels på et hvilket som helst team fjerner evnen, og et omfang **Ejede** eller med labels når kun ejede eller mærkede ressourcer. En låst knap nævner den tilladelse, den kræver, eller den blokering, der afviser den. På en privat hændelse, advarsel eller episode tæller kun tilladelserne fra de teams, der ejer den, og fra de personer, der er angivet som dens ejere: se [Private hændelser, advarsler og episoder](/docs/permissions/index#private-hændelser-advarsler-og-episoder).
:::

:::details Nogen kan mere, end du forventer
Deres adgang er foreningsmængden af alle de teams, de er med i, så kig efter en tilladelse på hvert team, også **Admin** og **Owners**. For at fjerne en evne, uanset hvad deres teams tillader, så tilføj en blokeret tilladelse på et af deres teams.
:::

## Næste trin

:::cards
- [Tilladelsesreference](/docs/permissions/reference): Alle roller og alle granulære tilladelser, genereret fra OneUptimes kildekode.
- [SSO](/docs/identity/sso): Lad folk logge ind med din identitetsudbyder.
- [SCIM](/docs/identity/scim): Opret brugere og teammedlemskaber fra din identitetsudbyder.
- [API-reference](/docs/api-reference/api-reference): Kald API'et med en API-nøgle og dens tilladelser.
:::
