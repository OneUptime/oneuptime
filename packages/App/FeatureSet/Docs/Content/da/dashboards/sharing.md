# Deling & offentlige dashboards

Som standard er et dashboard privat for dit projekt: kun personer, der logger ind i dit projekt, kan se det. Du kan også dele det via et offentligt link, beskytte linket med en adgangskode eller bede dets besøgende om at logge ind, begrænse det til bestemte IP-adresser og hoste det på dit eget domæne. Denne side dækker det hele.

:::cards
- [Hvem der kan se et dashboard](#hvem-der-kan-se-et-dashboard): Ét valg ud af fire, med det abonnement, hvert valg kræver.
- [Deling med en adgangskode](#deling-med-en-adgangskode): Del linket, og derefter adgangskoden, med de personer, der skal se det.
- [Kun personer, der logger ind](#kun-personer-der-logger-ind): Inviter de personer, der må åbne det, eller lad jeres single sign-on logge dem ind.
- [IP-tilladelsesliste](#ip-tilladelsesliste): Åbn det offentlige link kun for dit kontor eller din VPN.
- [Brugerdefinerede domæner](#brugerdefinerede-domæner): Server dashboardet på dit eget domæne, med et gratis certifikat.
:::

## Hvad en besøgende kommer igennem

En besøgende, der åbner et dashboards offentlige link, møder hver af disse kontroller efter tur. Projektmedlemmer, der logger ind i OneUptime, ser dashboardet inde i produktet, uanset hvad du vælger her.

```mermaid title="Hvad en besøgende ser, når de åbner det offentlige link"
flowchart TB
    visit["En besøgende åbner<br/>det offentlige link"] --> shared("Er dashboardet<br/>delt offentligt?")
    shared -->|"Nej"| missing["En side med<br/>'ikke fundet'"]
    shared -->|"Ja"| allowed("Er deres adresse på<br/>IP-tilladelseslisten?")
    allowed -->|"Ja, eller<br/>ingen liste"| signin("Skal besøgende<br/>logge ind?")
    allowed -->|"Nej"| denied["En side med<br/>Access Denied"]
    signin -->|"Ja"| signinpage["Login-<br/>siden"]
    signinpage --> board["Dashboardet"]
    signin -->|"Nej"| locked("Kræves der en<br/>adgangskode?")
    locked -->|"Ja"| prompt["Spørgsmålet om<br/>adgangskoden"]
    prompt --> board
    locked -->|"Nej"| board
```

## Hvem der kan se et dashboard

Åbn dashboardet, og vælg **⋯ → Del**, eller åbn **Deling** i dashboardets sidemenu. Kortet **Hvem der kan se dette dashboard** er ét valg:

- **Kun personer i dette projekt** (standard): medlemmer ser dashboardet, når de logger ind i OneUptime. Det har intet offentligt link: dets offentlige adresse viser den samme side med "ikke fundet" som en adresse uden dashboard, og intet om dashboardet, ikke engang dets navn.
- **Alle med linket**: dashboardet er offentligt. Alle, der har linket, kan se det uden at logge ind.
- **Alle med linket og en adgangskode**: besøgende åbner linket og indtaster derefter én adgangskode, som du deler med dem. Ingen behøver en konto.
- **Kun personer, der logger ind**: dashboardet har et offentligt link, og kun de personer, du vælger, åbner det, når de har logget ind der: de private brugere, du inviterer, og de personer, jeres single sign-on lukker ind. Se [Kun personer, der logger ind](#kun-personer-der-logger-ind).

Når du vælger en mulighed, bliver du bedt om at bekræfte med en forklaring af, hvad der ændrer sig for besøgende, og derefter træder den i kraft med det samme. Vælger du **Alle med linket og en adgangskode**, beder den samme dialog om adgangskoden, når dashboardet ikke har nogen; så længe det er valget, erstatter **Skift adgangskode** den. Så længe dashboardet er offentligt, står de adresser, besøgende åbner det på, under valget: først dets brugerdefinerede domæner, derefter dets offentlige link, hver med **Kopiér link**. Et brugerdefineret domæne, der ikke er live endnu, er markeret med **Ikke live endnu**, med årsagen. Så længe **Kun personer, der logger ind** er valget, er **Private brugere** og **Single sign-on** ét klik væk under det.

Inden for projektet styrer ejere og etiketter, hvem der ser hvad: se [Dashboard-konfiguration & tilladelser](/docs/dashboards/configuration). Den, der kan se dashboardet, men ikke redigere det, ser valget og kan kopiere det offentlige link, men kan ikke ændre det.

På OneUptime Cloud kræver deling af et dashboard abonnementet **Growth**: på et lavere abonnement viser de offentlige valg det abonnement, de kræver, og kan ikke vælges. At gøre et dashboard privat igen (**Kun personer i dette projekt**) virker på alle abonnementer, så et dashboard, der stod offentligt, da en prøveperiode sluttede, eller efter et skift til et lavere abonnement, altid kan holde op med at være delt; dialogen siger, at det kræver **Growth** at dele det igen. Skift mellem **Alle med linket** og **Alle med linket og en adgangskode**, og ændring af adgangskoden, virker på alle abonnementer. **Kun personer, der logger ind** kræver også **Growth**, ligesom dets private brugere, og dets single sign-on kræver **Scale**; at skifte væk fra det virker på alle abonnementer, og dialogen siger, at det kræver **Growth** at vælge det igen. Et dashboard, der oprettes via API'et eller Terraform, er underlagt de samme abonnementer: oprettet offentligt kræver det **Growth**, og oprettet med en IP-tilladelsesliste **Scale**.

Valget gemmes i fire kolonner, som API'et og Terraform læser og skriver: `isPublicDashboard`, `enableMasterPassword`, `masterPassword` og `requireSignIn`. Kun et offentligt dashboard har et offentligt link, og dets besøgende bliver bedt om adgangskoden, når `enableMasterPassword` er slået til. Et offentligt dashboard med `enableMasterPassword` slået til, men uden en angivet adgangskode, lukker ingen ind via sit offentlige link: siden **Deling** viser det som **Alle med linket og en adgangskode**, siger, at ingen kan åbne linket endnu, og tilbyder **Angiv adgangskode**. Når du vælger **Kun personer i dette projekt**, slås `enableMasterPassword` også fra, og adgangskoden bevares, så en ny deling med adgangskode kan genbruge den. Et offentligt dashboard med `requireSignIn` slået til beder sine besøgende om at logge ind og aldrig om adgangskoden: når du vælger **Kun personer, der logger ind**, slås `enableMasterPassword` fra, og adgangskoden bevares også.

## Offentlige dashboards

Et offentligt dashboard:

- Åbner altid til læsning. Besøgende kan ikke redigere det og ser aldrig dets redigeringskontroller.
- Indeholder de variabler, du har tilføjet. Besøgende vælger i de samme vælgere, som dit team bruger, og kan ændre tidsintervallet, zoome, slå automatisk opdatering til og gå i fuld skærm. Det åbner med dashboardets standardtidsrum og automatiske standardopdatering, og hver besøgendes browser husker vedkommendes egne valg.
- Lader besøgende [sortere dets lister og tabeller](/docs/dashboards/widgets#sortering-af-lister-og-tabeller) ved at klikke på en kolonneoverskrift, sådan som dit team gør. Hver besøgendes browser husker deres egen sortering, og OneUptime sorterer selv hele listen, altid kun efter en af widgettens egne kolonner.
- Bruger den branding, du angiver på dashboardets side **Branding**: sidetitel, beskrivelse, logo, tema, favicon.
- Lader hver besøgende skifte mellem det lyse og det mørke dashboard med en sol- eller måneknap i dets værktøjslinje; [Tema](#tema) forklarer hvordan.
- Taler hver besøgendes sprog: browserens, eller det, de vælger med globusknappen i dets værktøjslinje, og som deres browser husker. Fra 19.1.0 taler widgets det også, med datoer og tal. Det, du selv har skrevet, såsom titler, tekster og dine egne enheder, vises, som du skrev det.

Behandl deling af et dashboard som udgivelse af en webside. Alle widgets på det bliver læsbare for alle med linket. Se, hvad der er på lærredet, før du deler det.

Hver widget offentliggør kun det, den tegner, og kun for de ressourcer, den er peget mod. En SLO-widget offentliggør for eksempel det SLO's nøgletal, men aldrig dets definition: se [SLO](/docs/dashboards/widgets#slo). Widgets med en **Datakilde** offentliggør deres data, aldrig deres forespørgsler: en widget på **Dette projekts metrikker (PromQL)** tegner det, de gemte forespørgsler i den returnerer, kørt over alle projektets tjenester, og en widget med en ekstern datakilde fjernes helt fra et offentligt dashboard i stedet for at blive gengivet. Nogle få andre widgets kan ikke vises uden en indlogget session og skriver det på deres plads: [På et offentligt dashboard](/docs/dashboards/widgets#på-et-offentligt-dashboard) viser hvilke. De offentliggør kun deres titel, aldrig de søgninger og filtre, de læser deres data med. Variabler offentliggør også kun det, deres vælgere viser: en ældre forespørgselsvariabels forespørgsel offentliggøres aldrig.

## Deling med en adgangskode

Vælg **Alle med linket og en adgangskode**, og indtast adgangskoden i dialogen. Besøgende ser et spørgsmål om adgangskoden, før dashboardet vises. Spørgsmålet viser dashboardets navn, sidetitel og favicon, i dashboardets tema, og intet andet: dets beskrivelse, logo og widgets vises, når adgangskoden er indtastet. Adgangskoden gemmes som en hash: ingen kan læse den tilbage. En ny adgangskode virker med det samme; de, der har indtastet den gamle, kan blive ved med at se dashboardet i op til 7 dage.

Brug en adgangskode, når:

- Du vil dele med en partner eller kunde, men ikke vil have, at URL'en er brugbar, hvis den slipper ud.
- Dashboardet er "halvoffentligt": åbent nok til, at du ikke vil invitere hver seer som teammedlem, men ikke åbent nok til at lægge det på det åbne internet.

For en stærkere adgangskontrol (separate konti pr. seer, et revisionsspor over, hvem der så hvad) holder du dashboardet på **Kun personer i dette projekt** og inviterer i stedet seerne som skrivebeskyttede teammedlemmer, eller du vælger **Kun personer, der logger ind**.

## Kun personer, der logger ind

Vælg **Kun personer, der logger ind** for at lade kun de personer, du vælger, åbne det offentlige link. Hver besøgende møder først en login-side, på det offentlige link og på hvert brugerdefineret domæne. Den viser dashboardets navn, sidetitel og favicon, i dets tema, og intet andet: hverken dets widgets eller hvem der må logge ind. Efter login viser dashboardet, hvem der er logget ind, med en knap til at logge ud.

Åbn **Offentligt link → Private brugere** i dashboardets sidemenu for at tilføje de personer, der må logge ind, via e-mail. Hver får en invitation på e-mail, hvis link lader dem vælge en adgangskode. Linket virker i 24 timer, og login-sidens link til glemt adgangskode sender et nyt. Tabellen viser, hvem der er **Tilmeldt**, hvis invitation er **Invitation sendt**, og hvornår hver især var **Sidst logget ind**. At fjerne nogen, eller en ny adgangskode, logger dem ud overalt ved deres næste anmodning.

Åbn **Offentligt link → Single sign-on** for at lade jeres identitetsudbyder logge personer ind, med SAML eller OpenID Connect. Hver udbyder viser de værdier, du skal indsætte i jeres identitetsudbyder. Alle, jeres identitetsudbyder lukker ind, bliver en privat bruger første gang, de logger ind. At slå en udbyder fra, eller slette den, logger alle ud, som den har logget ind. **Kræv SSO for at logge ind** slår login med adgangskode fra: alle logger så ind med single sign-on, og alle, der er logget ind med en adgangskode, logges ud ved deres næste anmodning.

Et login varer, indtil det ikke har været brugt i 30 dage. Dets cookies sendes kun til dashboardets egen adresse, så intet andet websted kan læse dashboardet med dem eller logge nogen ud. Loginforsøg er begrænset for hver adresse og hver konto, og login-siden og siden til glemt adgangskode svarer det samme, uanset om en adresse må logge ind eller ej.

Gennem API'et er private brugere og single sign-on-udbydere selvstændige poster: `/dashboard-private-user`, `/dashboard-sso` og `/dashboard-oidc`, hver med tilladelser opkaldt efter sig.

## IP-tilladelsesliste

Under **Yderligere indstillinger** på siden **Deling** begrænser sektionen **IP-tilladelsesliste** (kolonnen `ipWhitelist`) det offentlige link til de IP-adresser eller IPv4-intervaller, du angiver, én pr. linje, for eksempel `203.0.113.7` eller `10.0.0.0/8`. Den gælder med eller uden adgangskoden; projektmedlemmer, der logger ind, påvirkes ikke. Lad den være tom for at tillade alle adresser. Den gemmes for sig, adskilt fra valget, og at ændre den kræver abonnementet **Scale** på OneUptime Cloud; at tømme den virker på alle abonnementer. Så længe en liste gælder, viser den sammenfoldede overskrift for **Yderligere indstillinger** **IP-tilladelsesliste** med antallet af poster, den indeholder. Ved selvhosting er det en del af Enterprise Edition at ændre den: på Community Edition gælder en liste, der allerede er angivet, fortsat og kan kun fjernes.

Brug den, når:

- Dashboardet kun skal kunne nås fra dit kontor eller din VPN.
- En leverandørportal kun skal kunne nås fra deres kendte IP'er.
- Du vil have ekstra beskyttelse oven på en adgangskode.

Anmodninger fra enhver anden IP afvises med en side med **Access Denied**, der intet viser om dashboardet: hverken dets navn, dets branding eller dets spørgsmål om adgangskoden. En linje, der hverken er en IP-adresse eller et IPv4-interval, afvises, når du gemmer, fordi serveren ville springe den over.

## Brugerdefinerede domæner

Fra start serveres et offentligt dashboard på sit offentlige link, på OneUptimes egen adresse. For at hoste det på dit eget underdomæne som `dashboard.acme.com` åbner du **Offentligt link → Brugerdefinerede domæner** i dashboardets sidemenu. Det virker præcis som en statussides side **Brugerdefinerede domæner**.

Kortet hedder **Brugerdefinerede domæner** og fortæller, hvad du skal gøre: peg hvert domænes CNAME-post på din installations CNAME-post til dashboards, så udsteder OneUptime domænets SSL-certifikat og fornyer det for dig. Tabellen har to kolonner, **Domæne** og **Status**.

At lægge dashboardet på dit eget domæne tager tre trin, og kun de to første er dine:

1. **Tilføj domænet**: skriv den adresse, folk skal åbne, såsom `dashboard.acme.com`.
2. **Tilføj dets DNS-poster** hos din DNS-udbyder. Dialogen **DNS-opsætning** viser dem: en CNAME-post for adressen og, første gang projektet bruger et domæne, en TXT-post, der viser, at projektet ejer det.
3. **Det gratis SSL-certifikat udstedes automatisk**, så snart posten er fundet. Der er ingen knap at trykke på.

Når det er bekræftet, kan dashboardet nås på både dit brugerdefinerede domæne og den oprindelige URL.

### Tilføj domænet

Klik på **Tilføj brugerdefineret domæne**. Dialogen beder om én ting:

- **Domæne**: hele den adresse, folk skal åbne, med pladsholderen `dashboard.example.com`. Et indsat link virker også: kun dets værtsnavn beholdes. For at bruge roden af et domæne skriver du selve domænet.
- **Flere felter**: foldet sammen. Så længe det er foldet sammen, siger overskriften, hvilket certifikat domænet vil bruge: "Vi udsteder et gratis SSL-certifikat til dette domæne og fornyer det automatisk." Åbn det kun for at bruge dit eget certifikat (se nedenfor).

Klik på **Fortsæt**. Hvis projektet har bekræftet det domæne, adressen ligger på, under **Projektindstillinger → Avanceret → Domæner**, tilføjes domænet, og dets **DNS-opsætning** åbner. Hvis ikke, tilføjer OneUptime det domæne til projektet, og **DNS-opsætning** åbner også med dets TXT-post, så du bekræfter det lige dér. Et domænes fulde navn ligger fast, når du tilføjer det, så **Rediger** ændrer kun dets certifikat. For at bruge en anden adresse tilføjer du den og sletter den gamle.

### DNS-opsætning og Tjek nu

Dialogen **DNS-opsætning** viser hver post, du skal tilføje hos din DNS-udbyder, ét felt pr. række, hvert med en kopiknap: **Type** `CNAME`, **Navn** det fulde domæne, du tilføjede, og **Værdi** din installations CNAME-post til dashboards, efter domænets TXT-post, så længe projektet ikke har bekræftet det. For et roddomæne, uden underdomæne, tilføjer dialogen en bemærkning: mange DNS-udbydere tillader ikke en CNAME-post dér, så brug i stedet din udbyders ALIAS-, ANAME- eller CNAME-flattening-post med den samme værdi.

OneUptime tjekker hvert ubekræftet domæne, og når tjekket finder posten, bestiller det domænets gratis Let's Encrypt-certifikat i samme tjek, uanset om du kommer tilbage. Det tjekker hvert 15. minut den første time efter, at domænet er tilføjet, hver time det første døgn, dagligt de første 30 dage og ugentligt derefter. Hvis du redigerer domænet, eller et **Tjek nu** ikke finder nogen post, begynder det forfra. For at tjekke med det samme klikker du på **Tjek nu**:

- **Posten er ikke fundet endnu.** Dialogen forbliver åben og siger under hver post, hvad OneUptime slog op, og hvad der kom tilbage: intet, en anden værdi eller en adresse, hvor der var forventet en CNAME-post. En ny DNS-post kan tage et stykke tid om at dukke op. Klik på **Tjek nu** igen senere, eller overlad det til de planlagte tjek.
- **Posten er fundet.** Dialogen siger "Din CNAME-post er bekræftet." og hvad der derefter sker med certifikatet. Det gratis certifikat bestilles i det øjeblik og er som regel aktivt inden for 15 minutter.

Indtil et domæne er bekræftet og dets certifikat er på plads, har dets række en handling **DNS-opsætning**, der åbner den samme dialog. På et bekræftet domæne, hvis certifikatbestilling bliver ved med at fejle, eller hvis certifikat er udløbet, bestiller **Tjek nu** dér igen og viser, hvorfor den seneste bestilling fejlede. Den bestiller højst én gang pr. domæne hvert 15. minut; ind imellem bliver OneUptime selv ved med at prøve igen og venter lidt længere efter hver fejl i træk. Fornyelse sker automatisk, i god tid før certifikatet udløber, og et mislykket DNS-tjek fjerner aldrig et certifikat, der stadig er gyldigt.

### Sådan læser du kolonnen Status

Kolonnen **Status** fortæller, hvor hvert domæne er på vejen mod HTTPS, i én af ti tilstande, de samme som for statussider. Når en bestilling er fejlet, står årsagen på linjen nedenunder. Før et domæne holder op med at åbne over HTTPS af en årsag, som kun dit projekt kan rette, får Projektejerne en e-mail om det, som de gør for en statussides domæner.

| Hvad kolonnen Status siger | Hvad det betyder |
| --- | --- |
| Venter på DNS: tilføj CNAME-posten. | CNAME-posten er ikke fundet endnu. Åbn **DNS-opsætning** for at se posten, tilføj den hos din DNS-udbyder, og klik derefter på **Tjek nu**, eller vent på det næste planlagte tjek. |
| Udsteder et gratis certifikat, normalt inden for 15 minutter. | Posten er bekræftet, og certifikatet er ved at blive bestilt eller skrevet. Der er intet at gøre. |
| Kunne endnu ikke udstede et gratis certifikat. Vi bliver ved med at prøve. | Posten er bekræftet, men bestillingen af dens certifikat fejlede, af årsagen på linjen nedenunder. Ret årsagen, åbn derefter **DNS-opsætning**, og klik på **Tjek nu** for at bestille igen med det samme. |
| Certifikatet er udløbet. Vi bliver ved med at prøve at forny det. | Domænets certifikat er udløbet, fordi fornyelserne fejlede. Åbn **DNS-opsætning**, og klik på **Tjek nu** for at forny det med det samme og se hvorfor. |
| Certifikat udstedt, fornyes automatisk. | Færdig. Domænet serverer sit certifikat over HTTPS, og OneUptime fornyer det. |
| Certifikat udstedt, men fornyelsen mislykkedes. Vi bliver ved med at prøve. | Domænet serverer stadig et gyldigt certifikat, men den seneste fornyelse fejlede, af årsagen på linjen nedenunder. OneUptime prøver igen i god tid, før certifikatet udløber. |
| Bruger dit uploadede certifikat. | Posten er bekræftet, og domænet serveres med det certifikat, du har uploadet. |
| Det uploadede certifikat udløber snart. Upload et fornyet. | Det certifikat, du uploadede, udløber inden for 30 dage, på datoen på linjen nedenunder. Rediger domænet, og indsæt dets fornyede certifikat inden da. Projektets Opsætningens tilstand siger det også. |
| Det uploadede certifikat er udløbet. Upload et fornyet. | Det certifikat, du uploadede, udløb på datoen på linjen nedenunder, så browsere afviser domænet. Rediger domænet, og indsæt dets fornyede certifikat. |
| Bekræftet. Bruger din egen proxys HTTPS. | På en selvhostet installation uden en Let's Encrypt-kontonøgle er posten bekræftet, og domænet er live. Dets HTTPS klarer din egen proxy, medmindre du uploader et certifikat. |

Hvis en bestilling fejler, er de almindelige årsager en CAA-post på dit domæne, der ikke tillader `letsencrypt.org`, og, på en selvhostet installation, en server, som Let's Encrypt ikke kan nå på port 80.

### Dit eget certifikat, og genudstedelse

For i stedet at bruge dit eget certifikat åbner du **Flere felter**, når du tilføjer domænet, slår **Upload brugerdefineret certifikat** til og indsætter **Certifikat** og dets **Privat certifikatnøgle**. OneUptime serverer det inden for 15 minutter i stedet for at bestille et Let's Encrypt-certifikat, og det træder i stedet for ethvert Let's Encrypt-certifikat, domænet havde før. Fornyelse af et uploadet certifikat er op til dig: rediger domænet, og indsæt det nye. Nøglen gemmes krypteret og vises aldrig igen. På et domæne, der serverer dit eget certifikat, er **Privat certifikatnøgle** tom i dialogen **Rediger**: lad den stå tom for at beholde den gemte nøgle, hvilket er alt, hvad et certifikat fornyet med samme nøgle har brug for, eller indsæt en ny nøgle. På et domæne med det gratis certifikat beder **Upload brugerdefineret certifikat** om nøglen, når du slår det til. Et certifikat og en nøgle, der ikke hører sammen, afvises, med årsagen under det felt, der er forkert. Det samme gør et certifikat, der er udløbet eller endnu ikke er gyldigt, og et, hvis navne ikke dækker domænet: et wildcard-certifikat dækker navnene ét niveau under dets eget. Hvis domænet havde et gratis certifikat før, bliver OneUptime ved med at forny det, mens dit er i brug, så det går med det samme at skifte tilbage.

Når der er bestilt et gratis certifikat til et domæne, viser rækken **Reissue SSL**, som beder Let's Encrypt om et helt nyt certifikat, når du vil have et før den automatiske fornyelse. Hvert domæne kan genudstedes én gang hver 24. time.

På en selvhostet installation slås brugerdefinerede domæner til dashboards til med miljøvariablen `DASHBOARD_CNAME_RECORD` (`dashboard.cnameRecord` i Helm-chartet), som er det mål, dine CNAME-poster peger på. Uden den siger kortet og dialogen **DNS-opsætning** "Custom Domains not enabled for this OneUptime installation" i stedet for at vise en post, og OneUptime bekræfter ikke domæner og bestiller ikke certifikater til dashboards. Gratis certifikater er slået til med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) eller bag din egen proxy med `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime laver sin Let's Encrypt-kontonøgle og beholder den, medmindre du angiver din egen i `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey`). En installation uden nogen af disse bestiller ingen certifikater: et dashboard-domæne er live, så snart dets post er bekræftet, og serveres med din egen proxys HTTPS eller et certifikat, du uploader.

### Hvem der kan tjekke og genudstede

**Tjek nu**, bestilling af et domænes certifikat og **Reissue SSL** ændrer domænet, så de kræver tilladelse til at redigere det: **Edit Dashboard Domain**, eller en rolle, der omfatter den (Projektejer, Projektadministrator, Projektmedlem, Indstillingsadministrator eller Indstillingsmedlem).

Den, der kun kan læse domænet, for eksempel en Seer eller en Indstillingsseer, ser stadig kolonnen **Status** og den post, der skal tilføjes, i **DNS-opsætning**. For dem er **Tjek nu** og **Reissue SSL** låst og fortæller, hvilken tilladelse der kræves. OneUptime bliver under alle omstændigheder selv ved med at tjekke hvert domæne og bestille dets certifikat.

Det samme gælder API-nøgler. En nøgle, der kun kan læse dashboard-domæner, kan ikke kalde `verify-cname`, `order-ssl` eller `reissue-ssl` på `/dashboard-domain`. Giv den **Read Dashboard Domain** og **Edit Dashboard Domain**, hvis den har brug for det.

Et domæne tilhører ét dashboard i projektet ad gangen. Du kan knytte mere end ét brugerdefineret domæne til et enkelt dashboard, hvis du serverer det samme indhold for flere målgrupper: et kundevendt dashboard med dit eget brand, et partnerdashboard med begges brand eller en offentlig sundhedsside med sin egen URL. Et navn, som en statusside eller en formular allerede bruger, i et hvilket som helst projekt, afvises: ét domæne viser én statusside, ét dashboard eller én formular.

## Branding

På dashboardets side **Branding** kan du konfigurere:

- **Sidetitel**: det, der vises i browserfanen og øverst på siden.
- **Sidebeskrivelse**: den beskrivelse, som søgemaskiner og forhåndsvisninger på sociale medier bruger.
- **Logo**: et billede, der vises i det offentlige dashboards header.
- **Logo til mørkt tema**: et logo lavet til en mørk baggrund, som vises i stedet for logoet overalt, hvor det offentlige dashboard er mørkt.
- **Tema**: lyst, mørkt eller som hver besøgendes enhed er indstillet; se [Tema](#tema).
- **Favicon**: det lille ikon i browserfanen.

Logoet, logoet til mørkt tema og faviconet er filer, der er uploadet i dashboardets eget projekt, og det kontrolleres, hver gang et af dem gemmes: fra dashboardet, API'et, Terraform eller en arbejdsgang. En fil, der er uploadet i et andet projekt, afvises med de ord, som en fil, der ikke længere findes, får: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again." eller "The favicon's file could not be found. Upload the favicon again." Det offentlige dashboard viser kun billeder fra sit eget projekt.

Sidetitlen og beskrivelsen står også øverst i dashboardets værktøjslinje for dit team, i stedet for dets navn og beskrivelse. Logoerne, temaet og faviconet gælder kun for det offentlige dashboard.

Besøgende ser først brandingen, når de må se dashboardet. Før adgangskoden er indtastet, viser et dashboard, der er delt med en adgangskode, kun sin sidetitel, sit favicon og sit tema, og søgemaskiner og link-forhåndsvisninger ser sidetitlen, men ikke sidebeskrivelsen. Et dashboard med en IP-tilladelsesliste viser kun sin branding for adresserne på listen, og søgemaskiner og link-forhåndsvisninger ser intet af den.

### Tema

Kortet **Tema**, lige under logoet, bestemmer, hvordan det offentlige dashboard ser ud for dets besøgende. Vælg et af dets tre valg, så gemmes det med det samme; der er ingen knap **Rediger**.

| Valg | Hvad de besøgende ser |
| ------ | ----------------- |
| **Lyst** | Det lyse dashboard, uanset hvordan deres enhed er indstillet. Dashboards, der blev oprettet, før indstillingen fandtes, er **Lyst**, så de ser ud, som de altid har gjort. |
| **Mørkt** | Det mørke dashboard, uanset hvordan deres enhed er indstillet. |
| **Som hver besøgendes enhed** | Lyst eller mørkt, som deres enhed er indstillet, og dashboardet skifter med enheden, mens det er åbent. |

Uanset hvad du vælger, lader en sol- eller måneknap i dashboardets værktøjslinje hver besøgende skifte til det lyse eller det mørke dashboard eller tilbage til det tema, du har angivet, og deres browser husker valget for hvert offentligt dashboard på den adresse. På det mørke dashboard vises logoet til mørkt tema i stedet for logoet; uden et står logoet på en lys baggrund, så et logo, der er lavet til en hvid side, stadig kan ses.

Et dashboard, der oprettes fra nu af, starter med **Som hver besøgendes enhed**. Gennem API'et og Terraform hedder feltet `theme`, en af `Light`, `Dark` eller `System` (**Som hver besøgendes enhed**), skrevet præcis sådan; enhver anden værdi afvises. En Terraform-konfiguration, der ikke angiver noget `theme`, får `Light`, så en konfiguration, der er skrevet før indstillingen, aldrig planlægger en ændring på et dashboard, den styrer.

Temaet står i dashboardets HTML, så dashboardet tegnes i det fra starten: et mørkt dashboard blinker ikke hvidt, mens det indlæses, og dets spørgsmål om adgangskoden tegnes også i det. Alle widgets følger det; et HTML-widgets egen kode kan style det mørke tema, som [HTML](/docs/dashboards/widgets#html) beskriver. Siderne **Access Denied** og "ikke fundet" viser intet af et dashboard, så de følger den besøgende: deres eget valg, ellers deres enhed.

## Indlejring

Du kan indlejre et offentligt dashboard på dit eget site med en iframe, på dets offentlige link eller på et af dets brugerdefinerede domæner:

```html title="embed.html"
<iframe
  src="https://dashboard.acme.com"
  width="100%"
  height="800"
  frameborder="0"
></iframe>
```

Hvis dashboardet er delt med en adgangskode, ser besøgende spørgsmålet om adgangskoden inde i iframen.

For at give et indlejret dashboard dit websteds udseende tilføjer du `?theme=light` eller `?theme=dark` til dets adresse, som i `https://dashboard.acme.com/?theme=dark`: dashboardet tegnes så i det tema for alle, der åbner den adresse, uanset dets eget tema og den besøgendes valg, og dets værktøjslinje har ingen temaknap. `?theme=system` følger hver besøgendes enhed. Temaet bevares gennem spørgsmålet om adgangskoden.

## Send et link

Det offentlige link åbner dashboardet med dets gemte standardværdier. For at sende et link, der åbner på en bestemt værdi, føjer du variablen til det som `?var-<name>=<value>`, som adresselinjen gør, når en besøgende vælger en værdi; flere værdier adskilles af kommaer. For at åbne det med et eget tidsinterval eller en egen automatisk opdatering tilføjer du `range` og `refresh` på samme måde: `?range=1d&refresh=1m` åbner på det seneste døgn og opdaterer hvert minut, som en vægskærm måske skal. `range` tager `5m`, `15m`, `30m`, `1h`, `2h`, `3h`, `1d`, `2d`, `7d`, `14d`, `1mo` eller `3mo`, og `refresh` tager `off`, `5s`, `10s`, `30s`, `1m`, `5m` eller `15m`. De går forud for dashboardets standarder og den besøgendes egne valg, og besøgende kan stadig ændre dem. For at åbne dashboardet i et tema tilføjer du `theme=light`, `theme=dark` eller `theme=system`, som [Indlejring](#indlejring) beskriver. For at åbne det ved én widget tilføjer du `widget=` med widgettens id, dens `componentId` i dashboardets JSON: dashboardet ruller til den widget og omkranser den et øjeblik, via det offentlige link såvel som i OneUptime. En widget, som dashboardet ikke længere har, åbner det øverst og siger det. De links, OneUptime laver til en widget, som i en advarsel, der nævner, hvad der læser en metrik, har det allerede.

## Næste trin

:::cards
- [Dashboard-konfiguration & tilladelser](/docs/dashboards/configuration): Ejere, etiketter og hvem der må ændre delingen.
- [Dashboard-variabler & filtre](/docs/dashboards/variables): De vælgere, besøgende bruger, og links, der bevarer et valg.
- [Dashboard-widgets](/docs/dashboards/widgets): Hvad hver widget offentliggør på et offentligt dashboard.
- [Statussider – Oversigt](/docs/status-pages/index): Fortæl kunderne, om din tjeneste kører.
:::
