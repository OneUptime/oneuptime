# Hændelsestilstande og alvorsgrader

Hver hændelse har to klassificeringer: en **tilstand**, der siger, hvor den er i din indsats, og en **alvorsgrad**, der siger, hvor ondt den gør. Denne side forklarer, hvad hver tilstand gør, hvordan du tilføjer dine egne, og hvordan alvorsgrader rangeres — for alle, der sætter hændelser op, eller som vil vide, hvorfor en hændelse tilkaldte eller ikke tilkaldte, blev løst eller ej, eller blev vist på en statusside eller ej.

:::cards
- [Tilføj dine egne tilstande](#tilføj-dine-egne-tilstande): Form din indsats, og se, hvad hver tilstand tæller som.
- [Hvad bekræftelse gør](#hvad-bekræftelse-gør): Tilkaldelsen stopper, og SLA'en markeres som besvaret.
- [Hvad løsning gør](#hvad-løsning-gør): Monitorerne gives fri, og SLA'en lukkes.
- [Giv abonnenterne besked](#giv-statussideabonnenter-besked-om-en-tilstandsændring): De porte, en tilstandsændring passerer, før en statusside hører om den.
:::

## Sådan fungerer det

I dashboardet ligner tilstande og alvorsgrader hinanden — begge vises som farvede mærker i listen over hændelser og som en farvet prik foran navnet, overalt hvor du vælger en, og begge er lister i projektet, som du kan omdøbe og give nye farver. De udfører vidt forskellige opgaver.

Tilstande styrer adfærd. Tre booleske flag på tilstandenes rækker afgør sammen med tilstandenes rækkefølge, hvilke hændelser der tæller som aktive, hvilke knapper der vises i hændelsens hoved, hvornår SLA-uret stopper, og hvornår hændelsen forsvinder fra din statusside. Alvorsgrader styrer intet i sig selv — de er etiketter, der beskriver påvirkningen, og som andre regler kan matche på.

```mermaid title="Hændelser går kun nedad i listen; hvor en tilstand står, afgør hvad den tæller som"
flowchart TB
    subgraph open["Tæller som ikke bekræftet"]
        identified["Identified"]
    end
    subgraph working["Tæller som bekræftet"]
        acknowledged["Bekræftet"]
        mitigated["Mitigated (egen)"]
    end
    subgraph done["Tæller som løst"]
        resolved["Løst"]
        closed["Closed (egen)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "spring over" .-> resolved
```

Modellen `IncidentState` har `name`, `description`, `color` og `order`, plus tre booleans: `isCreatedState`, `isAcknowledgedState` og `isResolvedState`. Alt, hvad produktet gør med tilstande, tager udgangspunkt i de booleans og i `order` — aldrig i tilstandens navn. Derfor kan du omdøbe **Løst** til "Closed", uden at noget går i stykker: flaget følger med rækken.

Modellen `IncidentSeverity` har `name`, `description`, `color` og `order` og intet andet. Der er ingen flag. Intet i OneUptime behandler af sig selv **Kritisk hændelse** anderledes end **Mindre hændelse** — alvorsgraden betyder kun noget, hvor du peger noget på den, som matchkriteriet **Alvorlighedsgrader for hændelser** i en vagtregel.

Et par hurtige regler:

- **Vælg alvorsgraden for at kommunikere påvirkningen** — den vises i listen over hændelser og på hændelsens **Oversigt**, og den er et påkrævet felt, når du erklærer en hændelse.
- **Vælg tilstande for at forme din proces** — de trin i indsatsen, du faktisk går igennem, i den rækkefølge du går igennem dem.
- **Læg ikke hastegrad ind i tilstande** — en tilstand med navnet "Critical" tilkalder ingen. Det gør alvorsgraden sammen med en vagtregel.

> [!TIP]
> Begge lister oprettes, når dit projekt oprettes, og begge redigeres under **Hændelser → Indstillinger**. Det afsnit af Hændelsers sidemenu er foldet sammen som standard, så fold **Indstillinger** ud, før du leder efter dem.

## De forudoprettede tilstande

Tre tilstande oprettes med projektet, i denne rækkefølge. Oprettelsen er idempotent — en tilstand tilføjes kun, når der ikke allerede findes en med det navn.

| Tilstand         | `order` | Flag                  | Farve     | Hvad den betyder                                   |
| ---------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identificeret**   | `1`     | `isCreatedState`      | `#fd625e` | Den tilstand, nye hændelser havner i.              |
| **Bekræftet**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Nogen har taget hændelsen.                         |
| **Løst**         | `3`     | `isResolvedState`     | `#2ab57d` | Hændelsen er overstået og holder op med at tælle som aktiv. |

> [!NOTE]
> Den første tilstand hedder **Identificeret**, selv om flere beskrivelser i produktet stadig kalder den "created"-tilstanden. Når et dokument eller et værktøjstip siger "oprettelsestilstand", mener det den tilstand, der har `isCreatedState` — i et nyt projekt er det **Identificeret**.

## Hvad hvert tilstandsflag faktisk gør

| Flag                  | Formål                                                                                                                                                                                               |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Den tilstand, en hændelse får, når ingen har valgt en — medmindre projektet lader hændelser erklæret i hånden starte som bekræftede, og en sådan hændelse ikke tilkalder nogen vagtpolitik: se [Hændelser erklæret i hånden](#hændelser-erklæret-i-hånden). Har ingen tilstand i projektet dette flag, fejler oprettelsen af en hændelse med en fejl, der beder dig tilføje en oprettelsestilstand for hændelser fra indstillingerne. |
| `isAcknowledgedState` | Markerer projektets bekræftede tilstand: den, **Bekræft** flytter en hændelse til, og som nøgletalsfeltet for bekræftelse er opkaldt efter. En hændelse i den, i en senere tilstand, eller løst, er bekræftet — **Bekræft** tilbydes ikke længere for den, vagten holder op med at tilkalde for den, og dens SLA markeres som besvaret. |
| `isResolvedState`     | Markerer projektets løste tilstand: den, **Løs** flytter en hændelse til, og som nøgletalsfeltet for løsning viser. En hændelse i den, eller i en senere tilstand, er løst — den forsvinder fra **Aktive hændelser** og fra en statussides aktive del, og dens SLA markeres som løst. |

Et projekt har én tilstand med hvert flag. De tre tilstande med flag har mærket **Indbygget** på indstillingssiden; hold musen over det (eller gå til det med Tab) for at læse, hvad OneUptime gør med tilstanden. De kan omdøbes, få nye farver og trækkes, men:

- **De beholder deres rækkefølge.** Oprettelsestilstanden kommer før den bekræftede, og den bekræftede før den løste. Et træk, der ville bryde det — **Løst** over **Bekræftet** for eksempel — afvises, rækkerne går tilbage, og siden siger hvorfor.
- **De kan ikke slettes.** Deres **Slet** bliver i rækkens menu, låst, med årsagen. En massesletning springer dem over og nævner dem som ikke slettet. API'et nægter også at slette et projekts sidste oprettelses-, bekræftede eller løste tilstand.
- **De beholder deres flag, og ingen anden tilstand får det.** En ændring sendt gennem API'et, Terraform eller en arbejdsgang, der ville fjerne flaget eller også give det til en anden tilstand, afvises med en begrundelse: omdøb i stedet tilstanden med flaget. I et projekt, der fra tidligere har to tilstande med samme flag, gælder den første i rækkefølgen. Begge kan stadig omdøbes, få nye farver og flyttes, og flaget kan fjernes fra den ene af dem.

Fordi brugerfladen læser tilstandsnavne dynamisk, ændrer en omdøbning det, du ser overalt — nøgletalsfelterne (**Bekræftet efter** og **Løst efter** med de forudoprettede navne), bekræftelsen **Markér hændelse som …** for en egen tilstand og mærket i listen over hændelser følger alle det navn, du gav rækken.

## Hændelser erklæret i hånden

Hver ny hændelse starter i din oprettelsestilstand og venter der på at blive bekræftet. Når du selv erklærer en, er det som regel dig, der reagerer: du bliver dens Hændelsesleder, når du erklærer den, og at bekræfte den er bare ét klik mere. Et projekt kan i stedet lade sådanne hændelser starte som bekræftede.

:::steps
1. Åbn **Hændelser → Indstillinger → Tilstande og alvorlighed → Hændelsesstatus** (`/dashboard/{projectId}/incidents/settings/state`).
2. Slå **Start manuelt erklærede hændelser som bekræftet** til under listen over tilstande. Den gemmes, så snart du slår den om.
:::

Den er slået fra i alle projekter, indtil du slår den til, så en opgradering ændrer aldrig, hvem der bliver tilkaldt. Kun Projektejere og Projektadministratorer kan ændre den; for alle andre er kontakten låst og siger, hvilken tilladelse den kræver.

Mens den er slået til, starter en hændelse, der erklæres i hånden — med **Erklær hændelse**, uanset hvor du åbner den, eller med hændelsesformularen i Slack eller Microsoft Teams — i din bekræftede tilstand, når begge disse betingelser er opfyldt:

- **Der er ikke valgt nogen tilstand til den**, hverken af dig eller af den skabelon, den erklæres fra. En valgt tilstand vinder, som altid.
- **Den tilkalder ingen vagtpolitik**, hverken én, du har valgt, eller én fra dens skabelon. Vælger du en politik, starter hændelsen i din oprettelsestilstand som før, så politikken tilkalder sine personer.

Når den starter som bekræftet, tilkalder den ingen: som for enhver hændelse, der [erklæres allerede bekræftet](/docs/incidents/declaring-incidents#erklæret-allerede-bekræftet-eller-løst), kører ingen vagtpolitik, heller ikke en, som en vagtregel tilføjer. Dens SLA starter allerede som besvaret, og dens tid til bekræftelse er nul, hvilket tæller med i din MTTA.

**Erklær hændelse** siger det, før du erklærer: under **Indledende tilstand**, under **Vagtpolitik**, så længe ingen er valgt, og i opsummeringen, som så altid nævner **Indledende tilstand**. Den udfylder aldrig **Indledende tilstand** for dig: en tilstand, der er valgt dér, vinder, så de vagtpolitikker, du vælger i det sidste trin, ville ikke tilkalde nogen. Slack og Microsoft Teams siger det under deres vagtpolitikker og i den besked, der bekræfter hændelsen.

Hændelser, som ingen erklærer i hånden — åbnet af monitorer eller af advarslers hændelsesregler, via API'et, Terraform, arbejdsgange eller formularer, fra en sikkerhedssag eller af OneUptime AI — starter i din oprettelsestilstand som før. Via API'et er kontakten projektets `startIncidentsDeclaredByHandAcknowledged`.

## Tilføj dine egne tilstande

En tilstand, du tilføjer, er et trin i din indsats, som de tre forudoprettede ikke nævner: "Investigating", "Mitigated", "Monitoring", "Closed".

:::steps
### Åbn listen over tilstande

Gå til **Hændelser → Indstillinger → Tilstande og alvorlighed → Hændelsesstatus**. Kortet **Hændelsesstatusser** viser dine tilstande i deres rækkefølge, én række hver: et greb at trække den i, dens farve og navn, hvad en hændelse i den **Tæller som**, og dens beskrivelse. Sætningen under titlen siger det ligeud: hændelser bevæger sig kun nedad i denne liste.

### Opret tilstanden

Klik på **Opret Hændelsesstatus** i kortets hoved, og udfyld formularen (felter nedenfor). Den nye tilstand tilføjes **lige over den løste tilstand** — hvor de fleste tilstande hører hjemme, og aldrig under den, hvor den i stilhed ville tælle som løst.

### Træk den på plads

Træk en række i dens greb for at flytte den. Den nye rækkefølge gemmes, når du slipper; der er intet rækkefølgenummer at skrive. Med tastaturet sætter du fokus på grebet, trykker på mellemrum, flytter med piletasterne og trykker på mellemrum igen. Kolonnen **Tæller som** opdateres, når du slipper rækken.
:::

**Rediger** åbner den samme formular som oprettelsen. Tilstandens ID står under **Vis ID** i rækkens menu.

| Felt            | Påkrævet | Hvad det gør                                                                                                                                                                                                                                                       |
| --------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Navn**        | Ja       | Mindst to tegn. Pladsholderen foreslår noget i stil med "Investigating".                                                                                                                                                                                           |
| **Beskrivelse** | Nej      | Fri tekst, der forklarer, hvornår en hændelse står i denne tilstand.                                                                                                                                                                                               |
| **Farve**       | Ja       | Allerede valgt, når formularen åbner: en farve, som ingen af tilstandene i listen bruger endnu, så en ny tilstand aldrig får samme røde farve som den ovenover. Vælg en anden fra rækken af navngivne farver (Rød, Orange, Limegrøn, Grøn, Blågrøn, Blå, Indigo, Lilla, Magenta, Lyserød), eller brug **Brugerdefineret farve** til en præcis brandfarve som `#fd625e`. |
| **Kun til hændelser med disse etiketter** | Nej | Under **Flere felter**, for en tilstand, du har tilføjet. Med etiketter tilbydes tilstanden kun på hændelser, der har en af dem; tomt tilbydes den på alle hændelser. Se [Begræns en tilstand til nogle hændelser](#begræns-en-tilstand-til-nogle-hændelser). |

Farven farver tilstandens mærke og prikken foran dens navn i hver tilstandsvælger: erklærings- og skabelonformularerne, massehandlingen **Skift tilstand**, hovedets tilstandsmenu og betingelserne i regler og filtre. Hver af de vælgere viser tilstandene i den rækkefølge, denne side sætter dem i.

Du kan ikke sætte de tre flag fra denne formular — de hører til de forudoprettede rækker. En tilstand, du tilføjer, er derfor en tilstand uden flag, hvilket har tre konsekvenser, der er værd at planlægge efter:

- **Hvor den står, afgør hvad den tæller som.** Kolonnen **Tæller som** viser det og ændrer sig, mens du trækker: over den bekræftede tilstand er en hændelse i den **Ikke bekræftet**; fra den bekræftede tilstand og ned tæller den som **Bekræftet**, så vagtpolitikkerne holder op med at eskalere den; fra den løste tilstand og ned tæller den som **Løst**, så statussider holder op med at vise den som aktiv.
- **Over den løste tilstand holder den hændelsen aktiv.** **Aktive hændelser** rummer de hændelser, hvis aktuelle tilstand står over den løste tilstand, så en tilstand, du tilføjer dér, holder hændelsen i den aktive liste og i tælleren i sidebjælken. En tilstand, der er trukket under den løste tilstand, tæller som løst overalt — i de aktive lister, på statussider, i påmindelser og for SLA'en — og at flytte en hændelse ind i den fra **Løst** er ikke en anden løsning.
- **Du flytter en hændelse ind i den fra hovedet.** Når en hændelse er bekræftet, er hovedets primære knap den næste tilstand i din rækkefølge, så en af dine egne tilstande over den løste vises som **Markér som `<state name>`**, med **Løs** ved siden af. Pilen på den primære knap viser hver anden tilstand efter den aktuelle, under **Skift tilstand til**. Bekræftelsen hedder **Markér hændelse som `<state name>`**, med en indsendelsesknap **Markér som `<state name>`**.

> [!TIP]
> En almindelig form er et afbødningstrin mellem den bekræftede og den løste tilstand — opret "Mitigated", og den lander lige over **Løst**, efter **Bekræftet**, og tæller som bekræftet. Til et triagetrin, før nogen har bekræftet hændelsen, trækker du den op over **Bekræftet**.

> [!NOTE]
> På OneUptime Cloud kræver det planen **Growth** eller højere at tilføje eller ændre hændelsestilstande og alvorsgrader. Alle planer kan læse dem, bruge dem og slette dem, du har tilføjet.

## Begræns en tilstand til nogle hændelser

Nogle trin hører til én slags hændelse: "Myndighed underrettet" betyder noget ved et databrud og intet ved en langsom side. Giv sådan en tilstand en etiket, så tilbydes den kun på hændelser, der har den etiket.

:::steps
### Sæt etiket på hændelserne

Den, der erklærer hændelsen, kan vælge etiketten, eller en regel tilføjer den: Under **Hændelser → Regler → Etiketregler** kan en regel matche en hændelse på dens titel, dens alvorsgrad, dens monitorer, deres etiketter eller deres **Monitortype**. Se [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules).

### Giv tilstanden etiketten

Gå til **Hændelser → Indstillinger → Tilstande og alvorlighed → Hændelsesstatus**, og rediger tilstanden. Vælg under **Flere felter** etiketten i **Kun til hændelser med disse etiketter**; er der flere etiketter, behøver en hændelse kun én af dem. Listen viser nu kolonnen **Tilbydes på** med hver tilstands etiketter, eller **Alle hændelser** for en tilstand uden nogen.
:::

En hændelse uden etiketten får ikke længere tilstanden tilbudt: ikke af knapperne og statuslinjen på dens side, ikke af **Skift tilstand** i listen, ikke på dens tidslinje og ikke i Slack, Microsoft Teams, Mattermost eller mobilappen. Et masseskift lader sådan en hændelse være, som den er, og siger hvorfor. Når du erklærer en hændelse, tilbyder **Indledende tilstand** tilstanden, så snart du har valgt etiketten.

- **De indbyggede tilstande gælder alle hændelser.** At bekræfte og løse, i hånden eller automatisk, virker fra enhver tilstand.
- **En hændelse bliver i den tilstand, den er i**, også når den mister etiketten, og går videre derfra.
- **Filtre viser stadig alle tilstande**, så du kan finde hændelserne i hver af dem.
- **En episode går efter sine egne etiketter**, som en regel på fanen **Episoderegler** kan tilføje. Dens hændelser flytter med den, uanset hvilke etiketter de har.
- **Sletter du etiketten**, forsvinder den også fra tilstanden. En tilstand, der er tilbage uden etiketter, tilbydes igen på alle hændelser.
- **Etiketter bestemmer, hvad der tilbydes, ikke hvad der er tilladt.** API'et, Terraform og arbejdsgange kan flytte en hændelse til enhver senere tilstand. I API'et er etiketterne tilstandens `onlyForLabels`.

## Rækkefølgen er en reel begrænsning, ikke en visningspræference

Rækkefølgen håndhæves, når en tilstandsændring skrives, ikke kun når listen tegnes. Én regel gælder for hver tilstandsændring af en hændelse, en advarsel, en hændelses- eller advarselsepisode og en vedligeholdelseshændelse, uanset hvem der foretager den — dashboardet, Slack, Microsoft Teams, API'et, Terraform, en arbejdsgang eller OneUptime selv — og uanset om den sendes som en række på postens tilstandstidslinje eller som en opdatering af dens aktuelle tilstand:

- **Overgange baglæns afvises.** At flytte en hændelse til en tilstand, der står tidligere i rækkefølgen end dens nuværende, fejler med en fejl, der nævner begge tilstande: "Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states." En episode er underlagt den samme regel som de hændelser, den samler, med sin egen fejlmeddelelse ("Episode cannot transition to …"), så en løst episode flyttes ikke tilbage til en tidligere tilstand — og dens hændelser flyttes heller ikke tilbage gennem den. En opdatering, der ville flytte en post tilbage, afvises, før noget gemmes.
- **At vælge den aktuelle tilstand igen afvises.** At sætte en hændelse i den tilstand, den allerede er i, fejler med "Incident state cannot be same as previous state."
- **En tilbagedateret række skal passe mellem sine naboer.** At indsætte en tidslinjerække afvises også, når rækken efter den har den samme tilstand eller en, der ligger tidligere i rækkefølgen. En tilstand, der allerede var forbi, da den blev tilføjet, hører kun til historikken: ejere og statussideabonnenter får ikke besked om den, og feedet og kanalerne siger, at den blev føjet til historikken, og fra hvornår til hvornår den gjaldt.
- **Hovedets knapper følger de flagede tilstandes placering i rækkefølgen.** **Bekræft** og **Løs** tilbydes ud fra, hvor den aktuelle tilstand står i den sorterede liste. En egen tilstand, der er placeret *efter* den løste tilstand, viser aldrig en knap **Løs**, fordi en hændelse i den allerede tæller som løst. Hovedets tilstandsmenu og formularen til tilstandsskift i Slack og Microsoft Teams tilbyder kun tilstandene efter den aktuelle; for en post i listens sidste tilstand siger Slack og Teams "There is no later state to move this incident to." i stedet for at åbne en tom formular.

Så når du tilføjer en tilstand, så placér den, hvor en hændelse faktisk ville passere den. At ordne den forkert ser ikke bare mærkeligt ud — det gør overgange umulige. At flytte en tilstand længere ned ændrer, hvad hændelserne i den allerede tæller som, i det øjeblik du slipper den.

En episode flytter kun sine hændelser derhen, hvor de kan komme. Når en episode skifter tilstand, flyttes hver af dens hændelser kun med, hvis hændelsens egen rækkefølge tillader skiftet: En hændelse, der allerede er i den tilstand eller forbi den — løst for sig selv eller i en af dine egne tilstande efter den løste tilstand — bliver, hvor den er. Hver hændelses flytning står i dens egen tidslinje og feed. I Slack og Microsoft Teams siger episodens egen tilstandsændring, hvor mange af dens hændelser der flyttede med: én besked, ikke én pr. hændelse. En hændelse med sin egen kanal får også besked om flytningen dér, som når den flytter alene. En kanal, dine hændelsesregler slår op i, og som ikke hører om episoden, får én gang besked om de hændelser, den flyttede, i én besked, der nævner dem.

Ét skift går op ad listen igen: en grupperingsregels genåbning. En regel, der er sat til at genåbne nyligt løste episoder, genåbner en løst episode, når en matchende hændelse kommer inden for dens tidsvindue, og flytter episoden tilbage til din oprettelsestilstand. Det er OneUptimes eget skift — intet, du sender, kan bede om det — og det genåbner ikke episodens hændelser.

For at rette en tilstand, der er sat ved en fejl, sletter du dens række på siden med postens tilstandstidslinje (se [Tilstandstidslinjen](#tilstandstidslinjen)). Posten går tilbage til tilstanden i dens seneste tilbageværende række; en episode, hvor du sletter den række, der løste den, er åben igen, og dens løsningstidspunkt ryddes. Er posten så ikke længere bekræftet, fortsætter tilkaldelsen, hvor den stoppede: hver vagtpolitik tilkalder sit næste niveau, og personer, hvis regler stadig har noget at sende, får det.

Via API'et og Terraform er rækkefølgen kolonnen `order`: lavere tal kommer først. En tilstand, der oprettes uden, kommer lige over den løste tilstand. Et tal, du skriver, beholdes, som det er skrevet, og flytter ingen anden tilstand, så en tilstand, der styres af Terraform, læser det tal tilbage, den fik; af to tilstande med samme tal vises den ældste først. De indbyggede tilstande beholder stadig deres rækkefølge: en skrivning, der ville give to af dem samme tal eller bringe dem ud af rækkefølge, afvises.

## De forudoprettede alvorsgrader

Tre alvorsgrader oprettes med projektet, i denne rækkefølge, den mest alvorlige først:

| Alvorsgrad            | `order` | Farve     | Forudoprettet beskrivelse                                                                                                                                                                 |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Kritisk hændelse** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Større hændelse**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Mindre hændelse**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

Alvorsgraden er påkrævet, når du erklærer en hændelse, og den er påkrævet i hver hændelsesspecifikation i en monitors kriterier, så hver hændelse — manuel eller automatisk — kommer med en. Se [Opret en hændelse](/docs/incidents/declaring-incidents) for erklæringsforløbet og [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating) for vejen via monitorer.

## Rediger alvorsgrader

Gå til **Hændelser → Indstillinger → Tilstande og alvorlighed → Hændelsesalvor**. Samme form som tilstandssiden — én række pr. alvorsgrad, den mest alvorlige først, træk en række for at ændre dens rang, **Opret Hændelsesalvor** tilføjer en til sidst (den mindst alvorlige), med **Navn**, **Beskrivelse** og **Farve** på formularen, farven allerede valgt som på tilstandsformularen.

Rangen betyder noget overalt, hvor OneUptime sammenligner alvorsgrader: en episode tager alvorsgraden fra sin mest alvorlige hændelse, og Critical og Warning i en anbefaling til en monitor svarer til din første og anden alvorsgrad.

To forskelle fra tilstande:

- **Ingen er indbygget.** Enhver alvorsgrad kan slettes, også de tre forudoprettede, når ingen hændelse og ingen episode har den længere: se [Arkiver en status eller alvorsgrad](#arkiver-en-status-eller-alvorsgrad).
- **Der er ingen flag at arve og intet "Tæller som".** En ny alvorsgrad opfører sig præcis som de forudoprettede — den er en etiket med en farve og en rang.

Hvor alvorsgraden gør mere end at beskrive: under **Hændelser → Regler → Vagtregler** er en regels felt **Alvorlighedsgrader for hændelser** et matchkriterium. At angive **Kritisk hændelse** dér er, hvordan "tilkald databaseteamet ved alt kritisk" udtrykkes — vagtpolitikken sidder på reglen, ikke på alvorsgraden.

**At ændre en hændelses alvorsgrad** — under **Rediger** på hændelsens kort **Hændelsesdetaljer**, via API'et eller Terraform (`incidentSeverityId`), med en arbejdsgang eller med AI-værktøjerne — gør de samme fire ting, uanset hvordan det sendes: hændelsens feed får en post **Incident updated**, der nævner den nye alvorsgrad, hændelsens SLA-frister og SLA-status beregnes igen, dens påmindelsesregel matches igen, og hændelsesmetrikkerne tæller én ændring af alvorsgrad. At gemme den alvorsgrad, hændelsen allerede har, gør ingen af dem, så redigerer du kun titlen på en hændelse, forbliver dens SLA-frister, påmindelser og antal ændringer af alvorsgrad, som de var. En advarsels alvorsgrad virker på samme måde for dens feedpost og dens påmindelser.

## Arkiver en status eller alvorsgrad

Arkiver en status eller alvorsgrad, som dit team ikke længere skal bruge, i stedet for at slette den. Arkivering ændrer ingen hændelse. Sletning af en status fjerner dens rækker fra hver hændelses historik, og en alvorsgrad kan ikke slettes, så længe hændelser har den.

- **Arkiver** findes i rækkens menu **⋯**. Den spørger først og viser de regler, skabeloner, målinger, monitorkriterier og arbejdsgange, der er sat op til at bruge værdien: De bliver ved med at bruge den, indtil du ændrer dem.
- **Personernes egne vagtregler bliver.** For en alvorlighed siger dialogen også, hvor mange personer der har vagtregler for den. De regler forbliver, som de er, så hændelser med den tilkalder stadig de personer. På hver persons side **Sådan når man mig** kommer den arkiverede alvorlighed sidst, markeret med **Arkiveret**: Dens regler kan ændres eller fjernes, men der kan ikke tilføjes nye.
- **Ingen kan vælge den igen.** Meldeformularen, **Skift tilstand**, hændelsens overskrift, Slack, Microsoft Teams, regler, skabeloner og monitorkriterier udelader den. API'et, Terraform og MCP afviser den og nævner værdien og hvor den kan fjernes fra arkivet.
- **Hændelser beholder den.** En hændelse, der har den, beholder den ved enhver senere redigering, dens tidslinje over statusser viser den stadig, og du kan stadig filtrere efter den.
- **Arkiverede værdier vises for sig**, i den sammenfoldede sektion **Arkiverede hændelsesstatusser** eller **Arkiverede hændelsesalvorsgrader** under tabellen, med hvem der arkiverede hver enkelt og hvornår. **Fjern fra arkivet** sætter en tilbage, som den var.
- **Nogle kan ikke arkiveres.** Den oprettede, den kvitterede og den løste status samt projektets sidste alvorsgrad, der ikke er arkiveret. Deres **Arkiver** er låst, med begrundelsen.

**Slet** fortæller først, hvad den ville gøre. Så længe hændelser eller episoder har værdien, afvises sletningen, og dialogen viser dem. Ellers viser den, hvad sletningen ville ændre, og tilbyder **Arkiver i stedet**. For at slette flere på én gang skal du vælge dem og vælge **Slet** under **Massehandlinger**: Dialogen siger først det samme for dem alle, dem, der ikke kan slettes, forbliver, som de er, og resten slettes.

## Flyt en hændelse gennem dens tilstande

Der er fem måder, en hændelse skifter tilstand på:

| Måde                | Hvor                                                                                        | Hvad den spørger om                                                                                                                                                                                          |
| ------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Knapper i hovedet** | Hændelsens hoved: **Bekræft**, **Markér som `<state name>`** og **Løs**, og **Skift tilstand til** under pilen på den primære knap | En kort bekræftelse — **Bekræft hændelse** eller **Løs hændelse** — med **Underret statussideabonnenter** og, foldet sammen under **Tilføj en offentlig note**, den valgfri **Offentlig note** med vælgeren **Vælg noteskabelon** (når projektet har noteskabeloner). En løsning folder også en valgfri grundårsag sammen under **Tilføj grundårsagen**. |
| **Tilstandstidslinje** | **Tilstandstidslinje** i hændelsens sidemenu                                             | En række, der tilføjes i hånden, med **Hændelsesstatus**, **Begynder den** og **Underret statussideabonnenter**.                                                                                            |
| **Listens række** | Menuen **⋯** på en hændelses række i listen over hændelser: **Bekræft**, **Løs** og **Skift tilstand** | Hovedets bekræftelse, der nævner hændelsen. En hændelse, som en anden ændring har flyttet imens, lades urørt, og dialogen siger hvorfor. Den beder ikke om grundårsagen. |
| **Masseændring**    | **Bekræft**, **Løs** eller **Skift tilstand** på et udvalg i listen over hændelser                                     | Én side med tilstanden, **Underret statussideabonnenter** og den samme sammenfoldede **Tilføj en offentlig note**.                                                                                           |
| **Automatisk**      | Et monitorkriterium eller din egen kode                                                     | Et kriterium med **Løs hændelse automatisk** slået til løser sin hændelse, når kriteriet ikke længere er opfyldt. API'et ændrer tilstanden ved at oprette en række på `/api/incident-state-timeline`.         |

Står den aktuelle tilstand før den bekræftede tilstand, tilbyder hovedet **Bekræft** og **Løs**. Efter den er den primære knap den næste tilstand i din rækkefølge, med **Løs** ved siden af, eller **Løs** alene, når ingen anden tilstand kommer før. Bekræftelse stopper også enhver eskalering fra vagten for hændelsen. Den, hvis rolle ikke må ændre hændelsens tilstand, ser knapperne låst og ingen menu med andre tilstande: peger man på en, nævner den de tilladelser, der ville give lov.

Hver af dem skriver en tidslinjerække. En tilstandsændring gør også nogle ting, du ikke behøver bede om: den skriver en post i hændelsens feed, tildeler en Hændelsesleder, hvis hændelsen ikke har en endnu, og opdaterer SLA-uret. At genåbne en løst hændelse starter en ny SLA-post fra tidspunktet for genåbningen.

## Hvad bekræftelse gør

En hændelse er bekræftet fra det øjeblik, den går ind i din bekræftede tilstand, i en senere tilstand — en tilstand **Mitigated** eller **Investigating**, du har placeret under **Bekræftet** — eller i en løst tilstand, uanset hvilken af de fem måder ovenfor der flytter den. Kolonnen **Tæller som** på indstillingssiden for tilstande viser, hvilke tilstande det er. Når den er bekræftet:

- **Bekræft tilbydes ikke længere.** Ikke i hændelsens hoved, ikke i mobilappen (dens knap og dens swipe), ikke i Slack eller Microsoft Teams og ikke via OneUptime MCP-serverens `acknowledge_incident`. At bekræfte den alligevel — fra en tilkaldelsesside, Slack eller Teams — flytter den ikke op i listen igen: svaret siger, hvem der kom først og hvornår, for eksempel "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Vagten holder op med at tilkalde for den.** En vagthavende, der bekræfter sin tilkaldelse, efter at en kollega har bekræftet hændelsen eller flyttet den videre, får sin tilkaldelse bekræftet, og hændelsen bliver, hvor den er.
- **SLA'en markeres som besvaret** ved den første sådanne flytning; at gå videre gennem senere tilstande beholder det tidspunkt.
- **Tiden til bekræftelse løber til den første flytning** — nøgletalsfeltet på hændelsens **Oversigt**, metrikken **Time to Acknowledge**, en måling, der slutter, når **Hændelsen bliver bekræftet**, og MTTA i opsummeringerne i Slack og Microsoft Teams. En hændelse, der gik direkte fra **Identificeret** til **Investigating**, blev bekræftet da; en, der blev løst med det samme, blev bekræftet, da den blev løst.
- **Et filter Bekræftet** — på et dashboards widget med en hændelsesliste for eksempel — viser hændelserne i din bekræftede tilstand og i enhver senere tilstand, op til løst.
- **Listen over hændelser siger, hvem der bekræftede den**, i kolonnen **Bekræftet af** eller, hvor listen ikke har plads til den, under hændelsens tilstand: den, der foretog den første flytning, fra dashboardet, mobilappen, en tilkaldelse, Slack eller Microsoft Teams. En API-nøgle, en arbejdsgang eller OneUptime selv nævnes som netop det. En hændelse, der blev løst, før nogen bekræftede den, nævner den person, der løste den, eller ingen, når det ikke var en person, og en, der er åben igen, nævner ingen. Filteret **Bekræftet af** over listen finder de hændelser, én person har bekræftet.

Advarsler og episoder følger samme regel med dine advarselstilstande.

## Hvad løsning gør

En hændelse er løst, når den går fra en tilstand over din løste tilstand ind i den løste tilstand, eller ind i en senere tilstand — uanset hvilken af de fem måder ovenfor der flytter den. Hver løsning:

- **Giver de monitorer fri, hændelsen holder.** En hændelse, der erklæres åben, holder sine monitorer: den satte dem i sin status fra **Skift monitorstatus til**, når den nævner en, og satte, når den blev erklæret i hånden med kryds i **Sæt overvågning på pause**, deres overvågning på pause, undtagen på monitorer, der er sat til at fortsætte overvågning under hændelser. En redigering, mens den er åben — at tilføje monitorer eller ændre den status — får den også til at holde dem. Løsningen genoptager deres overvågning og sætter dem tilbage til driftsklar, medmindre en anden åben hændelse stadig ligger på dem, og fra da af holder hændelsen intet. En monitor, som en anden åben hændelse, der er erklæret i hånden, stadig holder på pause, forbliver på pause; en hændelse, der er genåbnet siden sin løsning, holder intet, så den holder intet på pause. Så en hændelse, der erklæres allerede løst, giver intet fri, og det gør en anden løsning efter en genåbning heller ikke: en status, dens monitorer fik i mellemtiden — fra deres sonder, fra vedligeholdelse eller sat i hånden — bliver stående. Se [Overvågning, mens en hændelse er åben](/docs/incidents/declaring-incidents#overvågning-mens-en-hændelse-er-åben).
- **Markerer SLA'en som løst** og skriver, når OneUptime AI's postmortem-udkast er slået til, et udkast til en postmortem.

At gå videre fra **Løst** til en senere tilstand — **Closed** for eksempel — er ikke en anden løsning: intet af dette kører igen, og ingen ny SLA starter. En hændelse, der blev erklæret, før OneUptime begyndte at registrere dette, giver sine monitorer fri ved sin næste løsning, som før.

## Skriv grundårsagen, når du løser

Når hændelsens hoved løser den, med **Løs** eller med **Skift tilstand til** en løst tilstand, folder bekræftelsen en valgfri **Grundårsag** sammen under **Tilføj grundårsagen**: hvorfor den skete. Det, du skriver der, bliver hændelsens grundårsag, som om du havde skrevet det på dens side **Grundårsag**, og OneUptime AI's undersøgelse af hændelsen holdes op mod det (se [Hvor godt OneUptime AI klarer sig](/docs/ai/ai-sre#hvor-godt-oneuptime-ai-klarer-sig)). Lader du det stå tomt, løses hændelsen som før og beholder den grundårsag, den har.

At skrive den kræver tilladelse til at redigere hændelsen, ud over tilladelsen til at skifte dens tilstand: den, der ikke har den, får ikke tilbudt **Tilføj grundårsagen**, og et tilstandsskift, vedkommende sender med en grundårsag, afvises helt, så hændelsen beholder sin tilstand. Via API'et sender du den med rækken, du opretter på `/api/incident-state-timeline`, som `writtenRootCause` i `miscDataProps`.

## Tilstandstidslinjen

Hændelsens side **Tilstandstidslinje** i hændelsens sidemenu er revisionssporet for hver tilstand, hændelsen har været i. Kortet på den side tegner hele hændelsens forløb som en tidslinje:

- **Båndet** viser hver tilstand som et stykke i sin farve, så langt som hændelsen var i den, så hændelsens forløb kan aflæses med det samme. Så længe hændelsen er åben, går båndet frem til **Nu**; når den er løst, slutter båndet kort efter dens sidste ændring. Peg på et stykke for at se, hvornår det begyndte, og hvor længe det varede, og klik på det for at finde ændringen i listen. Ændringer, der ligger for tæt til at skelne, tegnes som ét stribet stykke: klik på det, eller træk hen over båndet, for at zoome ind, og **Nulstil zoom** går tilbage.
- **Over båndet** står hver tilstand med den tid, hændelsen tilbragte i den.
- **Under båndet** står hver ændring, nyeste først, grupperet efter dag og i din tidszone: hvornår den begyndte og sluttede, hvor længe den varede, hvem der foretog den og under den **Statusside-abonnenter:** om statussidens notifikation for ændringen blev sendt, sprunget over eller stadig venter, med et link **flere detaljer** og — når afsendelsen mislykkedes — en handling **Prøv igen**. **Prøv igen** sender kun tilstandsændringen til de abonnenter, der ikke har fået den endnu, medmindre du beder om alle abonnenter igen.

Hver ændring har to handlinger:

- **Vis årsag** — åbner en dialog **Grundårsag**, der viser den Markdown, der blev registreret med tilstandsændringen.
- **Vis logge** — åbner en dialog, der forklarer, hvorfor statussen ændrede sig, med en visning **Hændelsestilstandslog**. Når ændringen er mere end 90 dage gammel, viser visningen kun resuméet af den kontrol, der ligger bag den, medmindre en selvhostet server beholder kontroller i deres helhed længere: se [Dataopbevaring](/docs/telemetry/data-retention).

**Tidslinje** og **Tabel** i kortets overskrift skifter mellem tidslinjen og den tabel, siden var før: en række pr. ændring med **Begynder den**, **Slutter den** og **Varighed**, filtre, gemte visninger og massehandlinger. Dit valg gemmes i din browser, for alle statustidslinjer. Advarsler, episoder og vedligeholdelseshændelser tegner deres tilstandstidslinjer på samme måde. En monitors og en netværkslokations **Statustidslinje** åbner i stedet på den seneste måned, valgt som ethvert andet tidsinterval, med perioden før og efter et klik væk.

I dashboardet kan tidslinjerækker tilføjes og slettes, men ikke redigeres; en hændelse beholder altid mindst én række. Via API'et kan en rækkes `startsAt` rettes, og hver måling, der beregnes ud fra tidslinjen, følger med. Rækken før slutter så på det nye tidspunkt, som skal ligge mellem begyndelsen af rækken før og rækken efter. En rækkes tilstand kan også rettes til en, der passer mellem tilstandene i rækken før og rækken efter. Den seneste række beholder sin tilstand, fordi hændelsen er i den: slet i stedet den række.

> [!WARNING]
> At slette den forkerte række omskriver hændelsens historik, så brug det som et værktøj til rettelser og ikke som en vane til oprydning.

## Listen Aktive hændelser

**Hændelser → Aktive hændelser** er den liste, du holder øje med under en vagt. Dens definition er præcis én betingelse: hændelsens aktuelle tilstand står over din løste tilstand — den første tilstand i rækkefølgen med flaget `isResolvedState`. Intet andet tages i betragtning — ikke alvorsgraden, ikke alderen, ikke om nogen har bekræftet den.

Punktet i sidemenuen har et rødt mærke med en tæller, der bruger den samme forespørgsel, så mærket og listen er altid enige. Er der intet at se, siger siden det.

Den praktiske konsekvens: en egen tilstand, du tilføjer over den løste tilstand, holder hændelser i denne liste — "Mitigated" er ikke "færdig" — og en, du placerer efter den, tager dem ud, ligesom den løste tilstand gør. Advarsler og episoder følger samme regel med deres egne tilstande, og tællerne i sidemenuen, påmindelserne, statussiderne og mobilappen læser den alle.

**Alle projekter**, øverst på denne liste, når du hører til mere end ét projekt, åbner den for alle de projekter, du hører til, på én gang, med hver hændelses projekt ved siden af. Notifikationsklokken og **Aktive hændelser** i kommandopaletten åbner den også. Hvert projekts hændelser følger projektets egne tilstande, hver hændelse åbner i sit eget projekt, og du ser det, du kunne se i det projekt: intet fra et projekt, hvor din rolle ikke må læse hændelser, eller som kræver single sign-on, indtil du logger ind med det, og en privat hændelse kun, hvis den ejes af dig eller et af dine teams. **Ikke bekræftet** begrænser listen til de hændelser, der stadig er i deres projekts oprettelsestilstand. **Venter på dig** og **Venter på andre** deler dem efter, hvem der skal tage sig af dem, som klokken gør: se [Hvad klokken tæller](/docs/introduction/home#hvad-klokken-tæller).

## Giv statussideabonnenter besked om en tilstandsændring

En tilstandsændring kan give dine statussideabonnenter besked, men den går gennem flere porte. At forstå dem sparer en masse fejlfinding af typen "hvorfor fik ingen besked".

```mermaid title="Når en tilstandsændring abonnenterne?"
flowchart TB
    change["Tilstandsændring gemt"] --> box{"Notifikationsfelt<br/>slået til?"}
    box -->|Nej| skipped["Sprunget over"]
    box -->|Ja| note{"Offentlig<br/>note med?"}
    note -->|Ja| carried["Noten er<br/>beskeden"]
    note -->|Nej| queued["Række sat i kø"]
    queued --> gates{"Kommer gennem<br/>alle porte?"}
    gates -->|Nej| reason["Sprunget<br/>over, årsag<br/>registreret"]
    gates -->|Ja| sent["Abonnenterne<br/>har fået besked"]
```

Notifikation bestilles pr. tidslinjerække med **Underret statussideabonnenter** (`shouldStatusPageSubscribersBeNotified`), afkrydsningsfeltet i dialogen til tilstandsændringer og på den manuelle tidslinjeformular. I dialogen til tilstandsændringer starter det slået fra, når hændelsen blev erklæret uden at give abonnenterne besked. Det samme afkrydsningsfelt afgør også, om dialogens offentlige note giver nogen besked. Når det er slået fra, gemmes rækken med status sprunget over og en forklaring. Når det er slået til, sættes rækken i kø, og et baggrundsjob tager den op — jobbet kører hvert minut, så leveringen er hurtig, men ikke øjeblikkelig.

**Rækken i køen springes derefter over, når en af disse gælder:**

- **Den nye tilstand er oprettelsestilstanden.** Abonnenterne fik allerede besked, da hændelsen blev erklæret, så den første tidslinjerække sender bevidst ikke en besked mere.
- **Tilstanden var allerede forbi, da den blev tilføjet.** En tilbagedateret række med en senere efter sig retter kun historikken: hændelsen er i en anden tilstand.
- **Hændelsen har ingen monitorer knyttet til sig.** Uden ressourcer er der ingen statusside at knytte hændelsen til.
- **Hændelsen er ikke synlig på statussiden** (`isVisibleOnStatusPage` er slået fra).
- **Statussiden har slået hændelser fra** (`showIncidentsOnStatusPage` er slået fra). Det gælder pr. statusside — andre sider, der viser den samme monitor, får stadig besked.
- **Statussiden ligger uden for hændelsens omfang.** En hændelse, der med **Begræns til disse statussider** er begrænset til nogle statussider, giver kun de sider besked blandt dem, der viser dens monitorer, og en side med **Vis kun hændelser, der er begrænset til denne side** slået til får aldrig besked om en hændelse, der ikke er begrænset til den. Det gælder også pr. statusside. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).

**Én ting mere, der ændrer udfaldet.** Skriver du en **Offentlig note** i dialogen til tilstandsændringer (under **Tilføj en offentlig note**) eller i massehandlingen **Skift tilstand**, mens **Underret statussideabonnenter** er slået til, markeres tidslinjerækken som allerede underrettet i stedet for at blive sat i kø, og dens statusbesked siger, at noten bar den. Det er selve noten, der når abonnenterne, så de får én besked i stedet for to. En note med ikke andet end mellemrum slås ikke op, og rækken sættes i kø som sædvanlig. Tilstandsændringer for planlagt vedligeholdelse virker på samme måde. Hændelsestypen bag den almindelige besked om en tilstandsændring er `Subscriber Incident State Changed`.

**Noten siger, hvad hændelsen er nu.** Fordi noten er den ene besked, nævner den den nye tilstand på hver kanal, som beskeden om tilstandsændringen ville have gjort: e-mailens emne lyder `[Resolved Incident] <title>`, og dens detaljer viser en række **Status** i tilstandens farve, SMS'en siger `Incident <title> on <status page> is Resolved.`, beskeder i Slack og Microsoft Teams har en linje `**Status:** Resolved`, og webhookens payload `IncidentNoteCreated` har `incidentState` i `data`. En note, der slås op for sig selv, beholder sin sædvanlige besked, og det gør en redigerings opdateringsnotifikation også.

**At slå noten op kræver sin egen tilladelse.** At ændre tilstanden og at slå en offentlig note op er separate tilladelser (**Create Incident State Timeline** og **Create Incident Status Page Note** i en brugerdefineret rolle; de indbyggede hændelses- og projektroller har begge). At ændre tilstanden kræver ingen tilladelse til at redigere hændelsen: se [Ændring af en tilstand](/docs/permissions/index#ændring-af-en-tilstand). En, der må ændre en hændelses tilstand, men ikke slå offentlige noter op, får ikke tilbudt **Tilføj en offentlig note** i dialogen eller i massehandlingen **Skift tilstand**. En tilstandsændring, vedkommende sender med en note via API'et, afvises i sin helhed med en besked, der siger, at tilstanden ikke blev ændret, og hvorfor, så en ændring aldrig registreres som meddelt af en note, der aldrig blev slået op. Udelad noten, og ændringen går igennem. Advarsler, advarselsepisoder og hændelsesepisoder tilbyder i stedet en privat note med en tilstandsændring (**Tilføj en privat note**), og den virker på samme måde: at slå den op kræver notens egen tilladelse (**Create Alert Internal Note**, **Create Alert Episode Internal Note** eller **Create Incident Episode Internal Note** i en brugerdefineret rolle; de indbyggede advarsels-, hændelses- og projektroller har dem), og en tilstandsændring, der sendes med en privat note af en uden den tilladelse, afvises i sin helhed, så tilstanden ikke ændres.

**En privat hændelses tilstandsændring bærer en privat note.** En privat hændelse tager ingen offentlige noter, så dens dialog til tilstandsændring folder **Tilføj en privat note** ind i stedet for **Tilføj en offentlig note**, spørger ikke om abonnenter og tilbyder noten til den, der må slå en privat note op på den. Massehandlingen **Skift tilstand** tilføjer sin note som en privat note på hver privat hændelse, den flytter, og giver ingen besked om dem. En tilstandsændring sendt gennem API'et med en offentlig note på en privat hændelse afvises i sin helhed: "The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out."

**Sendt betyder, at hver abonnent fik den sendt.** Jobbet venter på hver besked og tæller den som sendt eller fejlet, pr. statusside og kanal, og rækkens statusbesked nævner de tal. Én fejlet besked, eller en afsendelse, der løb tør for tid eller blev afbrudt, gør rækken til **Mislykkedes**. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers#tjek-hvad-der-blev-sendt).

For hvem der modtager dem, og hvordan skabelonerne vælges, se [Abonnenter og meddelelser](/docs/status-pages/subscribers).

## Hold en hændelse væk fra statussiden

Fire separate ting afgør, om en hændelse overhovedet står på en offentlig side, og alle fire skal være sande:

- **Vis hændelser** (`showIncidentsOnStatusPage`) på selve statussiden.
- **Synlig på statussiden** (`isVisibleOnStatusPage`) på hændelsen — en kontakt på hændelsens side **Indstillinger**. Den er sand som standard og er ikke med i guiden til at erklære; et monitorkriterium kan sætte den med **Vis hændelse på statusside**. En hændelse, der erklæres skjult, giver ingen abonnent besked, når den oprettes; slår du kontakten til senere, tilbyder redigeringsformularen **Underret abonnenter om, at denne hændelse er oprettet**. Se [Opret en hændelse](/docs/incidents/declaring-incidents).
- **Siden er inden for hændelsens rækkevidde.** Siden viser en af hændelsens monitorer og er, hvis hændelsen er begrænset til nogle statussider, en af dem. En side med **Vis kun hændelser, der er begrænset til denne side** slået til viser kun de hændelser, der er begrænset til den. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).
- **Den aktuelle tilstand står over den løste tilstand.** Det er det, der fjerner en hændelse fra den aktive del: statussidens forespørgsel henter hændelser, hvis aktuelle tilstand står over din løste tilstand, så den løste tilstand og enhver senere tilstand tager hændelsen af. Du arkiverer eller lukker ikke noget — du løser den, og den går over i historikken.

**Private hændelser vises aldrig.** At slå **Privat hændelse** til skjuler hændelsen for alle statussider, uanset kontakterne ovenfor, og begrænser den til dens ejere plus Projektadministratorer og Projektejere. Intet om den når heller en statussideabonnent: ikke dens oprettelse, ikke dens tilstandsændringer, ikke dens offentlige noter og ikke dens postmortem. Billederne i dens beskrivelse, postmortem, brugerdefinerede felter og offentlige noter kan ikke ses af alle, mens den er privat. Den tager heller ingen offentlige noter: se [Private hændelser tager kun private noter](/docs/incidents/notes-owners-and-feed#private-hændelser-tager-kun-private-noter).

De to kontakter holdes i takt, så hændelsens side **Indstillinger** altid viser, hvad statussiderne gør:

- At gøre en hændelse privat slår **Synlig på statussiden** fra samtidig.
- At slå **Synlig på statussiden** til, mens hændelsen forbliver privat, lader den stå slået fra. For at offentliggøre en privat hændelse slår du **Privat hændelse** fra og **Synlig på statussiden** til — i én gemning eller den ene efter den anden.

Det gælder, uanset hvordan hændelsen skrives: dashboardet, API'et, Terraform, en arbejdsgang, en monitor, en hændelsesskabelon eller en privatlivsregel. En værdi, der sendes som tekst, som `"true"`, tæller som `true`. Én skrivning til mange hændelser, der slår **Synlig på statussiden** til — en arbejdsgangs **Update Many** for eksempel — viser dem, der ikke er private, og lader hver privat forblive skjult. Hver hændelse afgøres, som den er, når skrivningen når den, så en ændring af dens privatliv, der lander i samme øjeblik, aldrig overhales: en hændelse gemmes aldrig som både privat og synlig. En hændelse, der oprettes privat, oprettes skjult og giver ingen abonnent besked om, at den er oprettet.

**Episoder følger samme regel.** En privat hændelsesepisode er skjult for alle statussider, uanset hvad dens kontakt **Synlig på statussiden** siger, og dens abonnenter hører intet om den. På episodens side **Indstillinger** siger kontakten det og forbliver slået fra, mens episoden er privat. En privat hændelse bringer aldrig sin episode på en statusside: en episode når kun en side gennem hændelser, der ikke er private.

:::details Opgradering fra en version uden disse regler
Hændelser og episoder, der er gemt som private med **Synlig på statussiden** stadig slået til fra før disse regler, får den slået fra, når du opgraderer. Intet sendes til nogen. De billeder, sådan en hændelse eller episode havde gjort synlige for alle, gøres private igen, medmindre noget, dine statussider viser, stadig har dem i sig. Det samme gælder billederne i offentlige noter på hændelser, episoder og vedligeholdelseshændelser, som dine statussider ikke viser, og som før forblev synlige for alle.
:::

Hvor meget løst historik siden beholder, er en indstilling på statussiden, ikke på hændelsen. Se [Statusside – ressourcer og grupper](/docs/status-pages/resources-and-groups) for, hvordan monitorer på siden afgør, hvilke hændelser der overhovedet vises.

## Næste skridt

:::cards
- [Opret en hændelse](/docs/incidents/declaring-incidents): Vælg en starttilstand og en alvorsgrad, når du erklærer.
- [Hændelsesnoter, ejere og feed](/docs/incidents/notes-owners-and-feed): Slå den offentlige note op, der følger med en tilstandsændring.
- [Hændelsesindstillinger og automatisering](/docs/incidents/settings): Mål tiden mellem tilstande, og match alvorsgrader i regler.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): Hvem der får de beskeder, en tilstandsændring sender.
:::
