# SSL-certifikat-monitor

En SSL-certifikat-monitor kontrollerer de TLS-certifikater, som dine websteder og tjenester præsenterer, på samme måde som en browser, og advarer dig, før de udløber. Den tager også monitoren offline, når et certifikat ikke længere er gyldigt: udløbet, tilbagekaldt af sin udsteder, selvsigneret, udstedt til et andet værtsnavn eller fra en udsteder, som browsere ikke stoler på.

:::cards
- [Opret monitoren](#opret-en-ssl-certifikat-monitor): Seks trin i dashboardet.
- [Standardkriterier](#standardkriterier): En udløbsadvarsel 14 dage i forvejen, uden opsætning.
- [Overvågningskriterier](#overvågningskriterier): Gyldighed, udløb, tilbagekaldelse og selvsignerede certifikater.
- [Fejlfinding](#fejlfinding): Selvsignerede og interne certifikater samt kontrol af tilbagekaldelse.
:::

## Sådan virker det

Ved hver kontrol åbner en sonde en TLS-forbindelse til værten og porten i URL'en, port `443`, medmindre URL'en angiver en anden, og verificerer certifikatet, som en browser ville: en udsteder, der er tillid til, et værtsnavn, der passer, og en gyldighedsperiode, der omfatter i dag. Hvis certifikatet ikke består verifikationen, læser sonden det alligevel, så dets udløbsdato, udsteder og fingeraftryk registreres under alle omstændigheder. En forbindelse, der fejler, får timeout eller præsenterer et ugyldigt certifikat, forsøges igen, op til det antal genforsøg, du tillader. Derefter kører OneUptime resultatet gennem monitorens kriterier.

Et certifikat, der består disse kontroller, kontrolleres også for tilbagekaldelse, som en browser gør. Sonden læser det OCSP-svar, serveren sender med sit certifikat, hvis der er et, spørger derefter udstederens OCSP-responder, som certifikatet nævner, og læser, kun hvis den ikke giver et svar, udstederens liste over tilbagekaldte certifikater (CRL). Den stoler kun på et aktuelt svar, der er signeret af udstederen eller af en responder, som udstederen har autoriseret, og den kontrollerer serverens eget certifikat, ikke mellemcertifikaterne. Et tilbagekaldt certifikat er ikke gyldigt. Når der ikke kan fås et signeret svar, er tilbagekaldelsesstatus ukendt, og som i en browser behandles certifikatet ikke som tilbagekaldt.

Et svar gemmes indtil udstederens næste opdatering, højst en time, og et opslag, der mislykkedes, prøves igen efter 5 minutter. Et nyt certifikat kontrolleres altså med det samme, og et certifikat, der tilbagekaldes, mens det er i brug, opdages inden for en time.

```mermaid title="Sådan bedømmer standardkriterierne et certifikat"
flowchart TB
    connect["TLS-handshake,<br/>verificeret som i en browser"] --> valid{"Gyldigt certifikat?"}
    valid -->|"Nej, eller intet svar"| offline["Offline, hændelse erklæret"]
    valid -->|"Ja"| soon{"Udløber om<br/>14 dage eller mindre?"}
    soon -->|"Ja"| alert["Advarsel, status uændret"]
    soon -->|"Nej"| ok["I drift"]
```

En sonde, der har mistet sin egen netværksforbindelse, rapporterer intet resultat og kan derfor ikke markere dit certifikat som ugyldigt.

## Før du starter

- **En rolle, der kan oprette monitorer**: Projektejer, Projektadministrator, Projektmedlem, Monitoradministrator eller Monitormedlem eller en brugerdefineret rolle med tilladelsen Create Monitor.
- **En sonde, der kan nå værten og porten.** Dit projekts standardsonder vælges for hver ny monitor. En tjeneste på et privat netværk kræver en [brugerdefineret sonde](/docs/probe/custom-probe) i det netværk.

## Opret en SSL-certifikat-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Vælg **SSL-certifikat** under **Monitortype**.

### Angiv URL'en

Indtast det websted, hvis certifikat skal kontrolleres, i **Websteds-URL**, for eksempel `https://example.com`. For en tjeneste på en anden port skal du tage porten med: `https://example.com:8443`.

### Navngiv den

**Navn** udfyldes ud fra det, du angav, som `example.com`. Behold det, eller angiv dit eget, som `example.com certificate`, og klik så på **Næste**.

### Test den

Klik på **Test monitor**: testen starter på en sonde, der tjekker monitoren. Vælg en anden under **Vælg sonde**, hvis du vil, og klik så på **Kør test**. **Monitortestresultat** viser det certifikat, sonden fik, med dets udsteder og udløbsdato. Det fortæller også, hvilket kriterium svaret opfylder, og hvad der ville følge: status, hændelsen eller advarslen, og hvem der får besked.

### Gennemgå kriterierne

**Kriterier** starter med [standardkriterierne](#standardkriterier): offline, når certifikatet ikke er gyldigt, en advarsel, når det udløber om 14 dage eller mindre. Ret dem efter behov, og klik derefter på **Næste**.

### Vælg sonder, og opret

Behold eller skift **Sonder** og **Overvågningsinterval** (det starter på **Hvert 5. minut**; SSL-certifikat-monitorer tilbydes 5 minutter eller længere), og klik derefter på **Opret monitor**. Monitorens side åbnes.
:::

## Konfigurationsmuligheder

| Felt | Standard | Hvad du skal angive |
| --- | --- | --- |
| **Websteds-URL** | Ingen | Det websted, hvis certifikat kontrolleres, for eksempel `https://example.com` eller `https://example.com:8443`. Kun værten og porten bruges; stien ignoreres. |
| **Anmodningstimeout (sekunder)** (under **Flere felter**) | `60` | Hvor længe der ventes på TLS-handshaket ved hvert forsøg. Maksimum er 60 sekunder. |
| **Genforsøg ved fejl** (under **Flere felter**) | Sondens standard, normalt `3` | Hvor mange gange et mislykket forsøg gentages. Maksimum er 3. |

**Genforsøg ved fejl** tæller genforsøg _efter_ det første forsøg, så `0` kører kontrollen én gang, og `2` kører den op til tre gange. Står feltet tomt, bruges sondens standard: 3, medmindre sondens `PROBE_MONITOR_RETRY_LIMIT` siger noget andet. Forbindelsesfejl, mislykkede certifikatverifikationer og timeouts gentages alle, med en pause på et sekund mellem forsøgene.

## Overvågningskriterier

Kriterier afgør, hvornår certifikatet tæller som i orden, forringet eller fejlbehæftet, og om det erklærer en hændelse eller opretter en advarsel. Hvert kriterium kontrollerer et eller flere filtre:

| Filter | Betingelser | Hvad det kontrollerer |
| --- | --- | --- |
| **Certifikatet er gyldigt** | **Sand**, **Falsk** | Certifikatet består en browsers kontroller: en udsteder, der er tillid til, et værtsnavn, der passer, en gyldighedsperiode, der omfatter i dag, og ingen tilbagekaldelse fra udstederen. **Falsk**, når endpointet ikke svarede. |
| **Certifikatet er ugyldigt** | **Sand**, **Falsk** | Det modsatte af **Certifikatet er gyldigt**: **Sand**, når certifikatet ikke består de kontroller eller ikke kunne kontrolleres. |
| **Certifikatet er udløbet** | **Sand**, **Falsk** | Certifikatets udløbsdato er passeret. |
| **Certifikatet er tilbagekaldt** | **Sand**, **Falsk** | Certifikatets udsteder har tilbagekaldt det. **Falsk**, når udstederen siger, at det ikke er tilbagekaldt, og når det ikke kunne kontrolleres. |
| **Certifikatet er selvsigneret** | **Sand**, **Falsk** | Certifikatet, eller et i dets kæde, er selvsigneret. |
| **Understøtter post-kvante nøgleudveksling** | **Sand**, **Falsk** | Endpointet forhandler en post-kvante hybrid TLS 1.3-nøgleudvekslingsgruppe (`X25519MLKEM768`, `SecP256r1MLKEM768` eller `SecP384r1MLKEM1024`). Uden match, når kontrollen ikke kunne køres. |
| **Dage til udløb** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Dage, indtil certifikatet udløber. |
| **Timer til udløb** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Timer, indtil certifikatet udløber. |

**Dage til udløb** tæller hele dage: et certifikat, der udløber om 14 dage og 20 timer, har 14 dage tilbage. **Timer til udløb** tæller hele timer på samme måde.

**Dage til udløb** tilbyder også **Evaluér disse kriterier over en periode**, og med **Forrige kontrol** sammenligner det hver kontrol med den samme sondes forrige. **Mindre end** med en **Værdi i kontrollens egen enhed** på `1` matcher, når de resterende dage er faldet med mere end én siden den forrige kontrol, som når certifikatet er blevet erstattet af et, der udløber før. **Større end** matcher, når de er steget, som når certifikatet er blevet fornyet. Se [Sammenlign en kontrol med den forrige](/docs/monitor/criteria-and-statuses#sammenlign-en-kontrol-med-den-forrige).

Med to eller flere filtre afgør **Matchbetingelse**, om **Alle** skal matche, eller om **Enhver** af dem er nok. Et kriteriums **Handlinger** afgør, hvad det gør: ændrer monitorens status, opretter en advarsel, erklærer en hændelse eller flere af disse.

### Standardkriterier

En ny SSL-certifikat-monitor starter med tre kriterier, så den advarer dig, før et certifikat udløber, uden nogen opsætning:

1. **Certifikatet er ikke gyldigt** — certifikatet er udløbet, tilbagekaldt af sin udsteder, selvsigneret, udstedt til et andet værtsnavn eller af en udsteder, der ikke er tillid til, eller kunne ikke kontrolleres, fordi endpointet ikke svarede. Monitoren markeres som **Offline**, og der oprettes en hændelse med navnet "Certifikatet for _monitornavn_ er ugyldigt". Dens grundårsag fortæller, hvilket af disse tilfælde det var, og for et tilbagekaldt certifikat, hvornår og hvorfor udstederen tilbagekaldte det. Hændelsen løser sig selv, så snart certifikatet er gyldigt igen.
2. **Certifikatet udløber snart** — certifikatet er gyldigt, men udløber om 14 dage eller mindre. Der oprettes en **advarsel** med navnet "Certifikatet for _monitornavn_ udløber snart".
3. **Certifikatet er gyldigt** — monitoren markeres som **I drift**.

Advarslen "udløber snart" er en advarsel, ikke en hændelse: den vises ikke på dine statussider, den tilkalder ingen, medmindre du føjer en vagtpolitik til den, og den ændrer ikke monitorens status. Den bruger dit projekts anden advarselsalvorlighed, **Lav** i et nyt projekt. Når det fornyede certifikat bliver opfanget, er monitoren tilbage på "Certifikatet er gyldigt", og advarslen løser sig selv.

Kriterier kontrolleres fra top til bund, og det første, der matcher, afgør, hvad der sker. Derfor står "udløber snart" over "er gyldigt": et certifikat, der er ved at udløbe, er stadig gyldigt, så det ville matche begge.

For at blive advaret tidligere skal du ændre værdien af filteret **Dage til udløb** i kriteriet "udløber snart", for eksempel til `30`. For at få nogen tilkaldt i stedet skal du åbne kriteriets **Handlinger**: slå **Når filtre matcher, erklæres en hændelse.** til, eller behold advarslen, og føj en vagtpolitik til den under **Vagtpolitikker**.

:::details Føj advarslen til en monitor, der blev oprettet, før den fandtes
Monitorer, der blev oprettet, før OneUptime indførte denne advarsel, har intet kriterium "udløber snart". Sådan tilføjer du det:

1. Åbn **Konfiguration → Kriterier** på monitoren, og klik på **Rediger kriterier**.
2. Klik på **Tilføj kriterier**. Sæt dets filter til **Certifikatet er gyldigt** / **Sand**, klik på **Tilføj filter**, og sæt det andet til **Dage til udløb** / **Mindre end eller lig med** / `14`. Lad **Matchbetingelse** stå på **Alle** (den vises under filtrene, så snart der er to).
3. Slå **Når filtre matcher, oprettes en advarsel.** til under **Handlinger**, og lad **Når filtre matcher, ændres monitorstatus.** være slået fra, så det opretter en advarsel og ikke ændrer monitorens status.
4. Træk det nye kriterium op over det kriterium, der markerer monitoren som online, og gem derefter.
:::

### Eksempelkriterier

| Mål | Filter | Betingelse | Værdi |
| --- | --- | --- | --- |
| Advar en måned i forvejen | **Dage til udløb** | **Mindre end eller lig med** | `30` |
| Tilkald nogen på den sidste dag | **Timer til udløb** | **Mindre end** | `24` |
| Først offline, når certifikatet er udløbet | **Certifikatet er udløbet** | **Sand** | — |
| Markér et selvsigneret certifikat | **Certifikatet er selvsigneret** | **Sand** | — |
| Tilkald sikkerhedsteamet, når udstederen tilbagekalder certifikatet | **Certifikatet er tilbagekaldt** | **Sand** | — |

Et kriterium om udløb skal stå over det kriterium, der markerer certifikatet som gyldigt: et certifikat, der snart udløber, er stadig gyldigt, og det første kriterium, der matcher, vinder. På samme måde er et tilbagekaldt certifikat heller ikke gyldigt, så et kriterium med **Certifikatet er tilbagekaldt** skal stå over kriteriet "ikke gyldigt".

## Bedste praksis

1. **Giv dig selv tid til at forny** — Standardadvarslen kommer 14 dage før udløb, hvilket passer til certifikater, der fornyer sig selv. Hvis fornyelsen tager længere tid hos dig (et certifikat, du køber, eller en ændringsproces), så hæv den til 30 dage.
2. **Overvåg hvert endpoint** — Hvis du har flere domæner eller underdomæner, så opret en monitor for hvert af dem. Hvert af dem kan have sit eget certifikat.
3. **Tag andre porte med** — Tjenester, der leverer TLS på en anden port end `443`, for eksempel `8443`, har også certifikater. Angiv porten i URL'en.
4. **Kontrollér efter fornyelse** — Når du har fornyet et certifikat, så kontrollér monitorens næste resultat: den udløbsdato, den viser, skal være den nye.

## Fejlfinding

:::details Certifikatet er i orden i min browser, men monitoren siger, at det ikke er gyldigt
Hændelsens grundårsag fortæller hvorfor. En almindelig årsag er en server, der sender sit certifikat uden mellemcertifikaterne: browsere udfylder ofte hullet selv, det gør sonden ikke. Konfigurer serveren til at sende hele kæden. En anden er en URL, hvis værtsnavn ikke står på certifikatet.
:::

:::details Jeg overvåger en intern tjeneste med et selvsigneret certifikat
Et selvsigneret certifikat er aldrig gyldigt, så standardkriterierne holder monitoren offline. **Certifikatet er selvsigneret**, **Certifikatet er udløbet** og **Dage til udløb** virker stadig for det, så byg kriterierne på dem. På **Konfiguration → Kriterier**:

1. Klik på **Tilføj filter** i kriteriet "ikke gyldigt", sæt det nye filter til **Certifikatet er selvsigneret** / **Falsk**, og sæt **Matchbetingelse** til **Alle**. Kriteriet tager stadig monitoren offline, når endpointet ikke svarer, eller certifikatet er forkert på en anden måde.
2. Tilføj et kriterium med **Certifikatet er udløbet** / **Sand**, der markerer monitoren som **Offline** og erklærer en hændelse, og træk det helt op øverst.
3. Erstat **Certifikatet er gyldigt** / **Sand** med **Certifikatet er udløbet** / **Falsk** i kriteriet "udløber snart", så advarslen også dækker det selvsignerede certifikat.

Så længe certifikatet er gældende, matcher intet kriterium, og monitoren viser sin standardstatus, **I drift**.
:::

:::details Monitoren er offline med "could not be checked because the endpoint is not reachable"
Sonden kunne ikke åbne en TLS-forbindelse til værten og porten. Kontrollér porten i URL'en, og at en firewall lukker sonderne igennem. En vært på et privat netværk kræver en [brugerdefineret sonde](/docs/probe/custom-probe).
:::

:::details Certifikatets tilbagekaldelsesstatus kunne ikke kontrolleres
Når sonden ikke kan få et signeret svar fra certifikatets udsteder, viser monitorens oversigt **Tilbagekaldelsesstatus** som **Kunne ikke kontrolleres**, og **Problem med kontrol af tilbagekaldelse** under **Vis flere detaljer** fortæller hvorfor: certifikatet nævner ingen OCSP-responder eller CRL, udstederen svarede ikke i tide, eller dens svar kunne ikke verificeres. Som i en browser behandles et sådant certifikat ikke som tilbagekaldt, og sonden spørger igen efter 5 minutter.

En [brugerdefineret sonde](/docs/probe/custom-probe) uden internetadgang kan ikke nå nogen udsteder. Den kontrollerer stadig certifikater: den venter nogle sekunder på hver responder, den ikke kan nå, cirka én gang hvert 5. minut. Sæt `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` til `false` på sonden, og genstart den, for at få den til at holde op med at spørge. For de sonder, som en selvhostet OneUptime kører, sætter du `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` i `config.env` med Docker Compose og kører `npm start`, eller du sætter `probes.<name>.certificateRevocationCheckEnabled: false` i Helm-chartets værdier og kører `helm upgrade`.
:::

## Næste skridt

:::cards
- [Websted-monitor](/docs/monitor/website-monitor): Kontrollér, at selve webstedet svarer.
- [Domæne-monitor](/docs/monitor/domain-monitor): Bliv advaret, før domænets registrering udløber.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem, hvem der tilkaldes af advarslerne og hændelserne.
- [Hændelser – Oversigt](/docs/incidents/index): Hvad der sker, efter at monitoren har erklæret en.
:::
