# Undtagelser

Undtagelsessporing samler de fejl, din kode kaster, og grupperer hver forekomst af den samme fejl i én undtagelse med dens stack trace, dens udvikling og de forespørgsler, den opstod i. Gennemgå dem som en opgaveliste: ret, løs eller arkiver støjen, og lad AI åbne en pull request for dem, den kan rette.

:::cards
- [Hvor undtagelser kommer fra](#hvor-undtagelser-kommer-fra): Spans og protokoller, som dine tjenester allerede sender.
- [Gennemgå listen](#gennemgå-listen): Det uløste først, støjen skjult.
- [En undtagelses side](#en-undtagelses-side): Stack trace, forekomster og kontekst.
- [Ret den med AI](#ret-den-med-ai): En pull request med rettelsen eller en regressionstest.
- [Find og ret nye og stigende undtagelser med AI](#find-og-ret-nye-og-stigende-undtagelser-med-ai): Pull requests for de undtagelser, OneUptime finder.
:::

## Hvor undtagelser kommer fra

Du sender ikke undtagelser særskilt. OneUptime finder dem i den telemetri, dine tjenester allerede sender:

- en undtagelseshændelse på et span, som er det, OpenTelemetrys `recordException()` skriver;
- en protokol med attributterne `exception.type`, `exception.message` eller `exception.stacktrace`;
- en protokol med alvorligheden Error eller Fatal, hvis besked indeholder en stack trace, når protokollen ikke er skrevet inde i et span (spannet melder den allerede).

Hver forekomst grupperes med de tidligere forekomster af samme fejl i én undtagelse:

```mermaid title="Sådan kommer en forekomst ind i sin undtagelse"
flowchart TB
    span["Undtagelses-<br/>hændelse på et span"] --> fp["Fingeraftryk: tjeneste,<br/>type, besked, stak"]
    log["Fejlprotokol med<br/>en stack trace"] --> fp
    fp --> seen{"Set før?"}
    seen -->|"Nej"| new["Ny undtagelse,<br/>uløst"]
    seen -->|"Ja"| count["Talt igen; genåbnet,<br/>hvis den var løst"]
```

- **Én undtagelse pr. tjeneste og fejl.** Fingeraftrykket laves ud fra tjenesten, undtagelsestypen, beskeden og stack trace. Værdier, der ændrer sig fra kald til kald, tages ud først: UUID'er og andre ID'er, tidsstempler, IP- og e-mailadresser samt tal med syv cifre eller flere. Derfor er `Order id=1042 not found` og `Order id=2077 not found` én undtagelse. En ny undtagelse grupperes i stedet efter sin type og funktionerne og filerne i din egen kode i sin stack trace: linjenumre, biblioteksframes og beskeden udelades, så varianter kastet fra den samme kode er én undtagelse. Uden stack trace grupperer beskeden den, som ovenfor, og kortnumre skrevet i grupper, amerikanske socialsikringsnumre og telefonnumre, også internationale, tages også ud, så `Invalid SSN 123-45-6789 on file` og `Invalid SSN 987-65-4321 on file` er én undtagelse, og det samme er `call +44 20 7946 0958 failed` og `call +49 30 123456 failed`. Undtagelser registreret før denne gruppering beholder deres.
- **En ny forekomst genåbner en løst undtagelse.** Sker den igen, efter at du har løst den, holdt rettelsen ikke, og undtagelsen markeres som **Regression**. En forekomst fra før du løste den, som først når OneUptime senere, genåbner den ikke.
- **En arkiveret undtagelse forbliver arkiveret.** Dens nye forekomster tælles stadig, men de sender ikke længere notifikationer.

> [!TIP]
> For at holde en forventet fejl ude af undtagelsessporingen, såsom ugyldigt input, din tjeneste afviste, skal du sætte attributten `error.class` til `user-error` eller `expected-denial` på spannets undtagelseshændelse. Så registrerer OneUptime ingen undtagelse for den.

## Før du begynder

- **Spans eller protokoller, der ankommer.** Instrumentér dine tjenester med [OpenTelemetry](/docs/telemetry/open-telemetry). Fanen **Opsætningsvejledning** viser koden til dit sprog.
- **En rolle, der må læse telemetri.** Projektejer, Projektadministrator, Projektmedlem, Seer, Telemetriadministrator, Telemetrimedlem eller Telemetriseer, eller en brugerdefineret rolle med tilladelsen Read Exceptions. At løse og arkivere kræver Projektejer eller Projektadministrator eller tilladelsen Edit Exceptions.

## Gennemgå listen

:::steps
### Åbn undtagelser

Gå til **Produkter → Observabilitet → Undtagelser**. Mærket på fanen **Undtagelser** tæller de uløste problemer, og listen åbner på undtagelserne under **Uløst**.

### Vælg en status

Skift mellem **Uløst**, **Løst**, **Arkiveret** og **Alle**. Diagrammet over listen viser, hvor mange forekomster der var **Ikke håndteret**, og hvor mange der var **Håndteret** over tid. En række markeret **Regression** kom igen, efter at den var løst, og en markeret **Ny** blev set første gang inden for de seneste 24 timer.

Hver række viser også, hvor mange brugere undtagelsen ramte i det valgte tidsrum, og et lille diagram over dens forekomster i tidsrummet. En forekomst angiver sin bruger med attributten `user.id`, `enduser.id` eller `enduser.pseudo.id` på undtagelseshændelsen, dens span eller logpost eller dens ressource; forekomster, der ikke angiver en bruger, tælles ikke med. Et bruger-ID, som en rensningsregel har skjult, tælles aldrig som en bruger. Et hashet ID tælles stadig én gang, som en skjult bruger; forekomster, hvis ID er skjult eller maskeret, tælles som hændelser med en skjult bruger, da de ikke kan skelnes fra hinanden.

### Vælg, hvad der tæller som et problem

**Problemer**, som er standard, skjuler brugerfejl og forventede afvisninger, så listen viser det, der kræver en rettelse. **Brugerfejl** viser kun dem, og **Alle** viser hver undtagelse.

### Søg og filtrér

Skriv en forespørgsel som `type:TypeError env:production`, se [Søgesyntaks](/docs/telemetry/search-syntax#undtagelser), eller klik på en værdi i sidepanelet **Filtre**: en tjeneste, en vært eller en anden ressource, en **Undtagelsestype**, et **Miljø** eller en **Error Class**. Klik på minustegnet ved siden af en værdi for i stedet at udelade de undtagelser. **Tildelt til mig** viser kun de undtagelser, der er tildelt dig, og sorteringsmenuen ordner listen efter **Sidst set**, **Først set** eller **Flest hændelser**.

**Gemte visninger** gemmer listen under et navn til alle i projektet: søgningen, filtrene, tidsintervallet, status, hvad der tæller som et problem, **Tildelt til mig**, sorteringen og sidestørrelsen. En visning med **Tildelt til mig** viser hver person de undtagelser, der er tildelt dem, og **Ryd visning** sætter listen tilbage, som den åbner første gang. Sidens adresse angiver den visning, du valgte, så et link, du deler, åbner den. Ellers fungerer gemte visninger som i [Protokoludforsker](/docs/telemetry/logs-explorer#gem-en-visning).

### Åbn en undtagelse

Klik på en række for at åbne undtagelsens side.
:::

## En undtagelses side

Alle sider for en undtagelse åbner under den samme overskrift: dens type og besked, dens status, om den blev håndteret, dens fejlklasse, dens miljø og dens oplysninger: hvor mange gange den skete, hvornår den først og sidst blev set, dens tjeneste og hvem den er tildelt. På alle sider undtagen **Indstillinger**, som har sine egne knapper, står **Løs** og **Arkiver** ved siden af oplysningerne, og ⋯ ved siden af knapperne rummer **Løs i næste udgivelse** og **Opret monitor**.

Sidens sidemenu samler det, du gør med en undtagelse:

| Side | Hvad den viser |
| --- | --- |
| **Oversigt** | **Hvor det skete**: den linje i din kode, den blev rejst fra. Dens udvikling over tid og dens seneste forekomst: release, miljø, fingeraftryk, span, spor og brugersession. Øverst OneUptime AI's forklaring af, hvad der skete, når AI er slået til. |
| **Stack trace** | Stakkens frames. For browserkode de oprindelige filer og linjer, når du har uploadet [Source maps](/docs/telemetry/source-maps) til releasen. |
| **Forekomster** | Hver forekomst med dens tidspunkt, dens besked og det spor, den opstod i. |
| **Kontekst** | Den seneste forekomsts attributter, dens sessionsoptagelse, når der er en, og de trin, der førte til den. |
| **Protokoller** | De protokoller, der blev skrevet omkring den seneste forekomst. |
| **Ret med AI** | Én AI-opgave, der retter undtagelsen med en pull request, og de andre foldet sammen under den. |
| **Indstillinger** | Løs eller arkiver undtagelsen. Den ligger under **Administrer**, som er foldet sammen fra start. |
| **Auditlogs** | Hvem der løste, arkiverede, tildelte eller flettede undtagelsen, og hvornår. Den ligger også under **Administrer**. |

**Hvor det skete** viser den første frame fra din egen kode, det sted, hvor fejlen mest sandsynligt blev rejst: dens oprindelige fil og linje, når en source map har opløst den, koden omkring den, når map'en indeholder koden, og op til tre frames fra din kode, der kaldte den. Uden en frame i din egen kode viser kortet den inderste frame i stack trace. **Vis hele stack tracen** åbner alle frames på **Stack trace**. Når den seneste forekomst ikke registrerede strukturerede frames, viser kortet de første linjer af stack trace, som de er (de sidste linjer af en Python-traceback, hvor fejlen står), og en undtagelse uden stack trace har intet kort.

## Løs, genåbn og arkiver

Knapperne øverst på undtagelsens side og ⋯ ved siden af dem, dens side **Indstillinger** og menuen ⋯ på dens række i listen ændrer dens status:

| Handling | Hvornår du bruger den | Hvad der sker bagefter |
| --- | --- | --- |
| **Løs** | Du har udrullet rettelsen. | Den forlader listen **Uløst**. En ny forekomst genåbner den. |
| **Løs i næste udgivelse** | Rettelsen kommer med din næste udgivelse. | Den forlader listen **Uløst**. Forekomster fra den udgivelse, den sidst blev set i, genåbner den ikke, men en fra enhver anden udgivelse gør. |
| **Genåbn** | Rettelsen virkede ikke. | Den er uløst igen. |
| **Arkiver** | Det er støj, du ikke vil rette. | Den forlader listen. Nye forekomster tælles, men sender ikke længere notifikationer. |
| **Fjern fra arkivet** | Du vil høre om den igen. | Den er tilbage i den liste, den hører til i. |

**Løs i næste udgivelse** findes i ⋯ øverst på undtagelsens side, i rækkens menu ⋯, under **Massehandlinger** og på **Indstillinger**, så længe undtagelsens forekomster angiver deres udgivelse: ressourceattributten `service.version`.

**Indstillinger** viser, hvem der sidst løste eller arkiverede undtagelsen, og hvornår. Dens knapper hedder **Marker som løst** eller **Marker som uafklaret** og **Arkiver** eller **Fjern fra arkivet**.

For at ændre flere på én gang markerer du deres rækker i listen, eller feltet over rækkerne for alle undtagelser på siden, og bruger de samme handlinger under **Massehandlinger**. Når alle undtagelser på siden er markeret, tilbyder linjen over rækkerne at vælge alle undtagelser, der matcher listens søgning og filtre, på alle sider, op til 10.000 ad gangen; en handling spørger så, før den ændrer dem. Resultatet viser, hvilke undtagelser der blev ændret, hvilke der blev ladt være, og hvorfor.

**Tildel** under **Ansvarlig** i undtagelsens overskrift giver den til én person eller ét team; klik på navnet for at give den til en anden, og på × ved siden af det for at ophæve tildelingen. Hver række viser, hvem den tilhører, dens menu ⋯ tilbyder **Tildel til mig**, og **Tildel til…** under **Massehandlinger** tildeler flere på én gang. Den person, den tildeles, eller hvert medlem af teamet får en notifikation, som rækken **Undtagelse tildelt mig** i deres [Notifikationsindstillinger](/docs/notifications/notification-settings) siger; den, der tildelte den, får ingen.

**Opret monitor** i ⋯ øverst på undtagelsens side åbner en ny [undtagelse-monitor](/docs/monitor/exceptions-monitor) for denne undtagelses type i dens tjeneste, så du får besked, når den sker igen. Den vises kun for dem, der må oprette monitorer.

**Aktivitet** nederst i undtagelsens **Oversigt** viser, hvem der ændrede den og hvornår, nyeste først: hvem der løste, genåbnede, arkiverede eller tildelte den, flettede en anden undtagelse ind i den eller fjernede fletningen af en, og hvornår den kom igen, efter at den var løst. Hver ændring står der, foretaget på undtagelsens side, i listen, under **Massehandlinger**, via API'et eller af OneUptime selv, og en ændring foretaget med en API-nøgle bærer nøglens navn.

## Fejlklasser

Hver undtagelse har en fejlklasse, der siger, hvis problem det er. OneUptime AI sætter den, når den gennemgår en indsigt om undtagelsen, såsom en ny eller hastigt stigende undtagelse: se [AI SRE](/docs/ai/ai-sre#indsigter-proaktiv-detektion). En undtagelse, den ikke har gennemgået, forbliver `unknown`.

| Klasse | Hvad den betyder | I **Problemer** |
| --- | --- | --- |
| `code-fault` | En fejl i koden. Den eneste klasse, AI retter på egen hånd. | Ja |
| `infrastructure` | En timeout, en afbrudt forbindelse eller opbrugte ressourcer. | Ja |
| `unknown` | Endnu ikke klassificeret. | Ja |
| `user-error` | Resultatet af ugyldigt input fra en bruger. | Nej |
| `expected-denial` | En kontrol, der gør sit arbejde, såsom et afvist login. | Nej |

Med **Arkiver forventede undtagelser** slået til i indstillingerne for AI-indsigter arkiveres de undtagelser, som gennemgangen finder at være forventede afvisninger, for dig.

## Forklar den med AI

Øverst på en undtagelses **Oversigt** spørger **Forklar med OneUptime AI** OneUptime AI om, hvad der gik galt. Den læser stack trace, sporet og protokollerne for den seneste forekomst samt tjenestens udrulninger omkring det tidspunkt, hvor undtagelsen begyndte, og svarer på kortet **Hvad der skete**:

| Del | Hvad den siger |
| --- | --- |
| **Hvad der skete** | En sætning eller to, hvor sikker OneUptime AI er, og hvor fejlen ligger: koden, en afhængighed, infrastrukturen, ugyldigt input eller konfigurationen. |
| **Sandsynlig grundårsag** | Årsagen og den frame, det span, den logline eller den udrulning, der viser den. |
| **Foreslået rettelse** | Hvad der skal ændres. |
| **Hvor du skal kigge** | De frames i stack trace, du skal åbne først. |
| **Næste trin** | Højst tre trin til at bekræfte eller rette den. |

Forklaringen gemmes på undtagelsen, så den næste, der åbner den, læser den med det samme, og **Forklar igen** beder om en ny. **Ret med AI** åbner undtagelsens side **Ret med AI**, og **Stil et opfølgende spørgsmål** åbner Ask AI om undtagelsen.

ID'er, e-mail- og IP-adresser samt tokens fjernes fra alt, hvad der sendes, og af et spans attributter sendes kun nogle få, såsom dets rute og statuskode. Forklaringen bruger projektets LLM-udbyder og AI-kreditter og tilbydes ikke, mens **Aktivér AI** er slået fra. Alle, der kan læse undtagelsen, kan bede om en.

Under kortene viser **Lignende undtagelser** op til fem andre undtagelser, der ligner denne: den **Samme meddelelse**, når værdierne er taget ud, det **Samme sted i koden** i din kode, eller en **Lignende meddelelse** med de fleste af de samme ord. Én årsag kan havne i flere undtagelser, så **Tjek med OneUptime AI** siger om hver, om det er **Sandsynligvis den samme fejl**, **En relateret fejl** eller **En anden fejl**, og hvorfor. Tjekket bruger projektets AI-kreditter og tilbydes ikke, mens **Aktivér AI** er slået fra. Svaret gemmes til næste forekomst.

Flet en, som OneUptime AI kalder **Sandsynligvis den samme fejl**, og som hører til samme tjeneste, ind i denne undtagelse med **Flet** ved siden af: dens forekomster, de hidtidige og hver ny, tælles fra da af på denne undtagelse og vises på dens side, og den forsvinder fra listen. **Flettet ind i denne undtagelse** nedenfor viser, hvad der er flettet ind, og **Fjern fletning** ved siden af hver, eller på en flettet undtagelses egen side, giver den sin egen plads i listen tilbage, med dens forekomster siden. At flette og fjerne fletning kræver tilladelse til at redigere undtagelser. Hvem der flettede en undtagelse, og hvem der fjernede fletningen igen, står på dens side **Auditlogs**; undtagelsen, den blev flettet ind i, får ingen post, for intet, nogen har indstillet på den, er ændret.

## Ret den med AI

Siden **Ret med AI** indledes med én opgave, der startes med **Ret med AI**. Den kører som en AI-opgave, der åbner en pull request i dit kodelager, og hvad pull requesten gør, afhænger af undtagelsens [fejlklasse](#fejlklasser):

| Fejlklasse | Hvad pull requesten gør |
| --- | --- |
| `user-error` eller `expected-denial` | Håndterer fejlen bedre uden at ændre, hvad koden gør: kontrollerer inputtet tidligere med en tydelig besked, holder brugerdata ude af beskeden og markerer fejlen som håndteret. |
| Enhver anden, eller endnu ikke klassificeret | Finder grundårsagen i din kode og retter den. |

Tre trin under den forklarer, hvordan den virker: den læser stack trace og finder den kode, der kastede undtagelsen, ændrer koden i dit lager på sin egen branch og åbner en pull request, som du kan gennemgå. Intet ændres, før du fletter den. Når den har kørt, hedder dens knap **Ret igen**, eller **Prøv igen**, når forsøget mislykkedes eller ikke fandt nogen rettelse.

Sektionen **Andre AI-opgaver**, der er foldet sammen under den, åbner de andre pull requests med **Start**:

| Opgave | Hvad pull requesten gør |
| --- | --- |
| **Ret koden** | Retter grundårsagen. Den står på listen, når **Ret med AI** håndterer en forventet fejl. |
| **Håndtér fejlen bedre** | Håndterer en forventet fejl bedre, som ovenfor. Den står på listen, når **Ret med AI** retter koden. |
| **Skriv en regressionstest** | Tilføjer en test, der genskaber undtagelsen og fejler, indtil fejlen er rettet. Den retter ikke selve fejlen. |

AI har først brug for tre ting: en LLM-udbyder, et forbundet lager (på GitHub, GitLab, Forgejo eller Gitea eller enhver Git-server) og en AI-agent online til at køre opgaven. Siden kontrollerer hver af dem og linker til det, der mangler. Opgaverne holder pause, mens undtagelsen er løst eller arkiveret. Se [Kode](/docs/ai/ai-agent). At starte en opgave kræver tilladelse til at redigere det lager, den arbejder i: Den, der kun må læse undtagelsen, ser dens opgaver, men kan ikke starte nogen.

## Find og ret nye og stigende undtagelser med AI

Hvert 15. minut gennemgår OneUptime dine undtagelser for nye, for dem, der pludselig sker langt oftere, og for tjenester, hvis undtagelser ikke har noget stack trace, og gemmer det, den finder, som AI-indsigter med beviserne. Derefter undersøger OneUptime AI hver enkelt, der varer ved, og åbner en pull request for dem, den kan rette, når rettelse er slået til. Intet bliver nogensinde flettet: dit team gennemgår hver pull request.

| Fund | Hvornår OneUptime opretter det | Pull requesten |
| --- | --- | --- |
| **Ny undtagelse** | En undtagelse, der første gang blev set inden for de seneste 48 timer, som er sket 3 eller flere gange og stadig sker. I en tjenestes første 24 timer, hvor ingen endnu kan sige, hvilke af dens fejl der er nye, kræver det 50 eller flere. En undtagelse, der kommer tilbage, efter at OneUptime har lukket dens fund, får et nyt. | Retter undtagelsen eller håndterer den bedre. |
| **Stigning i undtagelser** | En undtagelse, der første gang blev set for mere end 48 timer siden, og som er sket 10 eller flere gange i den seneste time, med 5 eller flere gange sin timerate i de 24 timer før. | Retter undtagelsen eller håndterer den bedre. |
| **Manglende stack trace** | De undtagelser, en tjeneste registrerede det seneste døgn, har intet stack trace og er tilsammen sket 20 eller flere gange. | Får tjenesten til at registrere et stack trace med hver undtagelse. |

En ny eller stigende undtagelses pull request er undtagelsens egen AI-opgave, den som dens side **Ret med AI** starter, og den venter på, at OneUptime AI undersøger fundet. Finder den koden skyldig (`code-fault`), retter pull requesten den, som **Ret koden** gør. Finder den en forventet fejl (`user-error` eller `expected-denial`), håndterer pull requesten fejlen bedre, som **Håndtér fejlen bedre** gør. Enhver anden konklusion åbner ingen pull request af sig selv. Med **Arkiver forventede undtagelser** slået til arkiveres en forventet afvisning i stedet og får ingen pull request.

OneUptime AI åbner kun selv en for en undtagelse, der er rejst i din egen kode: en, hvis stack trace har en ramme fra din kode og ikke kun rammer fra biblioteker eller kørselsmiljøet. En pull request, som nogen lukkede uden at flette den, sætter de automatiske på pause for den undtagelse. Alle kan stadig bede om enhver af dem med **Ret med AI** på fundet.

### Slå det til

**Undtagelser → AI → Indstillinger** rummer to kontakter: **Find nye og stigende undtagelser**, der er slået til som standard for alle projekter (skrivebeskyttet; ændrer ingen kode), og **Ret nye og stigende undtagelser med pull requests**, der er slået fra, indtil du slår den til. Mens **Find nye og stigende undtagelser** er slået fra, hører nye og stigende undtagelser som før til AI-indsigter: se [AI SRE](/docs/ai/ai-sre#indsigter-proaktiv-detektion). Er **Aktivér AI** slået fra, findes de stadig, men OneUptime AI gør intet med dem. For at åbne pull requests skal OneUptime AI have et lager forbundet i [Kode](/docs/ai/ai-agent): siden siger først, hvad der mangler. Koden i hvert lager ændres på den Runner, som lageret vælger i Kode.

OneUptime AI åbner selv højst 5 pull requests om dagen (UTC), for al den telemetri, den retter, tilsammen, én for hvert fund, og aldrig flere end et lagers grænse for åbne AI-pull requests.

### AI-regler

Uden regler undersøger OneUptime AI hver undtagelse, den finder, og åbner en pull request for hver, den kan rette, mens rettelse er slået til. **AI-regler** under **Yderligere indstillinger** indsnævrer det, i tre trin:

| Trin | Hvad det afgør |
| --- | --- |
| **Match** | Hvilke tjenester: de valgte, dem med bestemte etiketter eller dem, hvis navn passer til et mønster. |
| **Undersøge** | **Med det samme** eller **Kun hvis stadig fundet efter en ventetid**: en undtagelse, der forsvinder i ventetiden, undersøges ikke. |
| **Rettelse** | **Ret ikke**, **Spørg, før der rettes** eller **Ret uden at spørge**. At spørge først overlader pull requesten til en person: fundet tilbyder **Ret med AI**. |

Under **Flere felter** vælger en regel de kodelagre, MCP-servere og den LLM-udbyder, som OneUptime AI må bruge for den. Er intet valgt, må den bruge dem alle og projektets standard-LLM-udbyder. Dens **AI-kontekst** er [noter om det, den matcher](/docs/ai/ai-context#en-ai-regels-egne-noter), som OneUptime AI læser efter projektets.

### Se, hvad den gjorde

- **Undtagelser → AI → Indsigter** viser, hvad OneUptime fandt, hvert fund med sine beviser, rammerne fra din kode i dets stack trace medregnet. **View Exception Group** åbner undtagelsen, og for en tjenestes manglende stack traces åbner **Åbn i Undtagelser** dens uløste undtagelser fra det seneste døgn.
- **Undtagelser → AI → Aktivitet** viser hver undersøgelse og hver pull request, nyeste først, med status for hver og det, hver undersøgelse fandt. En pull request siger, hvordan dens opgave i Code står nu: en rettelse, der blev bedt om igen med Prøv igen, efter at den mislykkedes, står ikke længere som mislykket og nævner den pull request, den åbnede.
- Pull requesten siger, hvorfor den blev åbnet, med et link til dens fund. En ny eller stigende undtagelses pull request linker også til undtagelsen og vises på undtagelsens side **Ret med AI**. I Kode nævner dens opgave den undtagelse, den retter, eller det fund, den kom fra.

## Indsigter i undtagelser

Fanen **Indsigter** tæller dine undtagelser under **Uløst**, **Løst** og **Arkiveret** og din løsningsrate og viser de hyppigste undtagelser, de tjenester, de rammer, og dem, der senest er set.

**Hvad er nyt** øverst på fanen beder OneUptime AI med **Opsummér med OneUptime AI** om at opsummere de undtagelser, der først blev set inden for de seneste 24 timer, og dem, der kom tilbage, efter de var løst: et par sætninger om dem alle og derefter hver på én linje, den mest presserende først, med et link til undtagelsen. Opsummeringen skrives, når du beder om den, og gemmes til næste forekomst, så det koster intet at spørge igen; den bruger projektets AI-kreditter og tilbydes ikke, mens **Aktivér AI** er slået fra.

## Fejlfinding

:::details En undtagelse, jeg lige har kastet, er ikke i listen
Tjek først visningen: **Problemer** skjuler brugerfejl og forventede afvisninger, så vælg **Alle**. Udvid derefter tidsintervallet, og kontrollér, at undtagelsen blev registreret på et span eller i en protokol med en stack trace.
:::

:::details Én fejl vises som flere undtagelser
Fingeraftrykket omfatter beskeden og stack trace. Når de er forskellige, for eksempel når en besked indeholder et kort tal eller et navn, der ændrer sig ved hvert kald, er hver variant sin egen undtagelse. Nye undtagelser grupperes i stedet efter funktionerne i din egen kode eller efter en besked uden dens kort-, socialsikrings- og telefonnumre, så det gælder mest undtagelser registreret før; flet to, der er den samme fejl, fra **Lignende undtagelser**. En scrub-regel deler ikke en undtagelse: den grupperes efter det, den sagde, før reglerne kørte. En undtagelse fundet i logposter, som en regel delte i to i en tidligere version af OneUptime, forbliver to. Så snart en ny forekomst kommer, er begge markeret **Delt** på listen over undtagelser, og hver af dem nævner den anden på sin side: dér gør **Flet undtagelser** dem til én igen, uden OneUptime AI. Den ældste af de to beholdes, og **Fjern fletning** gør det om.

Slå **Delt af en scrub-regel** ved siden af **Tildelt til mig** til for kun at vise disse par: hvert par står så én gang på listen, ved den undtagelse, reglen delte fra, og diagrammet og tallene i sidepanelet tæller kun de undtagelser. Knappen vises, så længe projektet har et par at flette, med antallet af dem, listen rummer i sin status, sit tidsinterval og sine filtre, og gemte visninger og links husker den.

Når OneUptime ikke kan læse, hvilken undtagelse en forekomst hører til, prøver den igen og tæller forekomsten, så snart den kan: den laver aldrig en undtagelse nummer to for en fejl, den allerede har. En undtagelse, som en tidligere version af OneUptime lavede to gange på den måde, hvor den anden gav en advarsel som en ny undtagelse, flettes tilbage i den første ved sin næste forekomst, eller efter en opgradering, når dens fejl aldrig sker igen: den ældste beholdes, intet giver en advarsel, og **Fjern fletning** gør det om. Et par, som OneUptime ikke kan bevise er én fejl, for eksempel et, hvis tekst en scrub-regel har ændret, forbliver to: flet dem fra **Lignende undtagelser**.
:::

:::details En undtagelses fingeraftryk ændrede sig
Når en scrub-regel skjuler en del af det, en undtagelses fingeraftryk blev lavet af, for eksempel et kortnummer i dens besked, kunne enhver, der læser undtagelsen, hashe gæt på den skjulte værdi og sammenligne dem med fingeraftrykket. Derfor flytter OneUptime undtagelsen ved dens næste forekomst, som reglen ændrer, til et fingeraftryk med en nøgle, der tilhører dit projekt. Den forbliver den samme undtagelse, med sin status, tildeling, historik og sine tællinger. De forekomster, der blev registreret før, beholder det gamle fingeraftryk, indtil deres opbevaring udløber, og undtagelsens side viser dem stadig; derefter slettes det gamle fingeraftryk. En værdi, som OneUptime tager ud, før fingeraftrykket laves, for eksempel en e-mailadresse, ændrer intet. En undtagelse fra et Java-program, som en tidligere version af OneUptime grupperede efter en klasse, JVM'en laver, mens programmet kører, for eksempel `$Proxy45`, flyttes på samme måde ved sin næste forekomst: sådanne navne er nye efter hver genstart, så de tæller ikke længere med.
:::

:::details En løst undtagelse bliver ved med at komme tilbage
En ny forekomst genåbner med vilje en løst undtagelse: fejlen sker stadig. Kontrollér, at rettelsen nåede den release, der rapporterer den, eller arkiver undtagelsen, hvis du ikke længere vil høre om den. Hvis gamle pods fra udgivelsen bliver ved med at rapportere den under en udrulning, så brug **Løs i næste udgivelse** i stedet.
:::

## Næste skridt

:::cards
- [Undtagelse-monitor](/docs/monitor/exceptions-monitor): Få besked, når undtagelser stiger brat.
- [Source maps](/docs/telemetry/source-maps): Læsbare stack traces til browserkode.
- [Kode](/docs/ai/ai-agent): Sådan retter AI kode og åbner pull requests.
- [Sporudforsker](/docs/telemetry/traces-explorer): Se den forespørgsel, en undtagelse opstod i.
:::
