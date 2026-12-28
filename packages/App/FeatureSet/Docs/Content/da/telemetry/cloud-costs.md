# Cloudomkostninger og besparelser

En forbundet cloudkonto siger også, hvad den koster, og hvordan den kunne koste mindre. OneUptime læser hver dags omkostninger fra din clouds egen fakturering og anbefalingerne fra din clouds egen anbefalingstjeneste, viser dem under **Cloud → Forbrug → Omkostninger** og **Cloud → Forbrug → Besparelser**, viser dine Savings Plans, reservationer og rabatter for forpligtet brug under **Cloud → Forbrug → Forpligtelser**, giver dig besked under **Cloud → Forbrug → Budgetter**, før en måned, et kvartal eller et år koster mere end sit budget, og forudsiger de kommende måneder under **Cloud → Forbrug → Prognose**. Når du tillader det, gennemfører den også de besparelser, en ejer godkender, stopper ressourcer, der ikke er produktion, uden for arbejdstid og kontrollerer hver ændring mod regningen.

:::cards
- [Amazon Web Services](#amazon-web-services): Cost Explorer og Cost Optimization Hub, hver slået til én gang.
- [Microsoft Azure](#microsoft-azure): Cost Management og Azure Advisor, med én rolle mere.
- [Google Cloud](#google-cloud): Din faktureringseksport til BigQuery og Recommender.
- [Faktureret, amortiseret og netto](#faktureret-amortiseret-og-netto): Hver omkostning på tre måder, så forpligtelser og kreditter lander, hvor pengene gik hen.
- [Forpligtelser og fornyelser](#forpligtelser-og-fornyelser): Hver forpligtelse, advarsler før en udløber, eller mens den er underudnyttet, og hvad der skal fornyes eller købes.
- [Gennemfør besparelser](#gennemfør-besparelser): Anvend en besparelse med ejerens godkendelse, og fortryd den.
- [Tidsplaner uden for arbejdstid](#tidsplaner-uden-for-arbejdstid): Stop ressourcer, der ikke er produktion, om natten og i weekenden.
- [AI-regler for besparelser](#ai-regler-for-besparelser): Forslag til ejere, eller ændringer inden for en grænse.
- [Budgetter](#budgetter): En måneds, et kvartals eller et års budget for enhver konto, omkostningsgruppe eller tjeneste.
- [Prognoser](#prognoser): Hvad de næste 12 måneder er på vej til at koste, og hvor sikkert det er.
- [Påkrævede tags](#påkrævede-tags): Hvor meget af dit forbrug der har de tags, du kræver, og nye ressourcer uden dem.
:::

## Sådan virker det

```mermaid title="Fra din clouds fakturering til Clouds sider"
flowchart TB
    bill["Din clouds fakturering,<br/>læst to gange om dagen"] --> costs["Omkostninger"]
    rec["Din clouds anbefalinger,<br/>læst én gang om dagen"] --> savings["Besparelser"]
    costs --> budgets["Budgetter, der advarer"]
    costs --> forecast["Prognoser"]
    forecast --> budgets
    costs --> overview["Clouds oversigt"]
    savings --> overview
```

- **Omkostningerne kommer fra din clouds egen fakturering.** AWS Cost Explorer, Azure Cost Management og Google Clouds faktureringseksport til BigQuery, i den valuta, kontoen faktureres i, hver gemt faktureret, amortiseret og netto: se [Faktureret, amortiseret og netto](#faktureret-amortiseret-og-netto). Hvor din cloud også oplyser, hvad en omkostning løb op i i amerikanske dollars, gemmes det også: se [Konti i flere valutaer](#konti-i-flere-valutaer). Hvert beløb er en dags, i UTC-dage, som din cloud fakturerer dem.
- **En cloud rapporterer den sidste dag eller to for sent.** Hver læsning tager den sidste uge igen og hele sidste måned i en måneds første dage, så en dags omkostning falder på plads, efterhånden som din cloud afslutter den. En forbindelses første læsning går tilbage til starten af måneden før sidste måned.
- **Månedens fremskrivning følger tempoet i den sidste uge.** Den er, hvad måneden har kostet indtil nu, med hver dag, der er tilbage, til gennemsnittet af de sidste syv hele dage.
- **Besparelserne kommer fra din clouds egen anbefalingstjeneste.** AWS Cost Optimization Hub, Azure Advisor og Google Clouds Recommender: en mindre størrelse, en ressource, der står ubrugt, en forpligtelse, der kan betale sig, hver med det, den ville spare om måneden. En anbefaling, du udfører eller afviser i din clouds konsol, forsvinder ved den næste læsning.

## Før du begynder

- **En forbundet konto.** [Forbind en cloudkonto](/docs/telemetry/cloud-accounts) med den nuværende opsætningskommando: Den lader forbindelsen læse omkostninger og anbefalinger. En forbindelse oprettet før læser ingen af delene, før du kører dens kommando igen.

## Amazon Web Services

Forbindelsen læser omkostninger med `ce:GetCostAndUsage`, sine forpligtelser med `ce:GetSavingsPlansCoverage`, `ce:GetSavingsPlansUtilization`, `ce:GetSavingsPlansUtilizationDetails`, `ce:GetReservationCoverage` og `ce:GetReservationUtilization`, de købte Savings Plans med `savingsplans:DescribeSavingsPlans` og anbefalinger med `cost-optimization-hub:ListRecommendations` og `cost-optimization-hub:GetRecommendation`. Opsætningskommandoen tildeler Cost Explorers læsninger som tre familier, `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*` og `ce:GetReservation*`, alle sammen læsninger, så en adgangsnøgles bruger stadig holder sig inden for de 2.048 tegn, IAM tillader dens politik. Cost Explorer og Cost Optimization Hub skal først slås til i kontoen:

:::steps
### Slå Cost Explorer til

Åbn Cost Explorer én gang i AWS-konsollen Billing and Cost Management: AWS forbereder kontoens omkostninger inden for en dag. Forbind organisationens administrationskonto for at læse omkostningerne for hver medlemskonto.

### Tilmeld Cost Optimization Hub

Åbn Cost Optimization Hub i den samme konsol og tilmeld dig, for organisationen fra dens administrationskonto eller kun for kontoen. Dens anbefalinger kommer inden for en dag.
:::

Cost Explorer tager $0.01 for hver forespørgsel: en læsning af omkostningerne laver to eller nogle få flere, en for faktureret og amortiseret og en for netto, og forpligtelserne læses med fire om dagen for deres dækning og brug og seks til tolv flere om dagen for hver enkelts egen. Savings Plans API og Cost Optimization Hub er gratis.

### Omkostninger pr. ressource

Cost Explorer oplyser også, hvad hver ressource koster, for de sidste 14 dage, når data på ressourceniveau er slået til. Åbn Cost Management-præferencerne i AWS-konsollen Billing and Cost Management, og slå data på ressourceniveau til med daglig granularitet, for organisationen fra dens administrationskonto. AWS forbereder dem inden for 48 timer.

Rediger derefter forbindelsen under **Cloud → Forbind**, og slå **Omkostninger pr. ressource** til under **Flere felter**. Forbindelsen læser dem med `ce:GetCostAndUsageWithResources` én gang om dagen: de 14 dage første gang, derefter de sidste tre igen, med nogle få forespørgsler hver gang. Det, den læser, bliver ved kontoens omkostninger, efter at Cost Explorer har glemt det. En forbindelse, der er oprettet før, skal have sin opsætningskommando kørt igen, som tilføjer handlingen.

## Microsoft Azure

Appen læser omkostninger med rollen **Cost Management Reader** på samme område som **Monitoring Reader**: Opsætningskommandoen tildeler begge. Azure Advisors anbefalinger læses med **Monitoring Reader**, så der er intet at slå til. For at give en app oprettet før rollen skal du køre:

```bash
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

Cost Management svarer for hvert abonnement, med den ressource, hver omkostning gælder, og det koster intet at læse. Når den ikke kan svare for et abonnement, siger kontoens **Omkostninger** hvorfor.

Cost Management begrænser, hvor hurtigt en tenants omkostninger læses, ens for alle, der læser dem: hver forespørgsel koster en forespørgselsbehandlingsenhed (QPU) for hver måned data, den læser, og en tenant har 12 QPU hvert 10. sekund, 60 i minuttet og 600 i timen. OneUptime læser en tenants abonnementer et ad gangen inden for to tredjedele af hver kvote, venter så længe, Cost Management beder om, når den afviser en forespørgsel, og fortsætter ved næste læsning, hvor den slap. Et abonnement, der ikke er læst endnu, siger **I kø** og hvornår det læses; et, der har beløb, beholder dem imens. Et abonnement, der er for stort til én læsning, læses nogle få dage ad gangen, de nyeste først, og hver læsning fortsætter, hvor den forrige slap, indtil alle dage er læst. Dets amortiserede omkostninger læses ved hver læsning og dets faktiske omkostninger én gang om dagen, så et abonnements første læsning spørger Cost Management to gange og bruger dobbelt så mange forespørgselsenheder: en stor tenants første beløb tager nogle få læsninger mere.

Tenantens reservationer og besparelsesplaner læses med **Reservations Reader** og **Savings plan Reader**, som Azure giver på tenantens eget niveau, hvor kun en global administrator med forhøjet adgang må tildele dem. Opsætningskommandoen forsøger og siger det, når den ikke må. For at tildele dem senere, som global administrator med forhøjet adgang:

```bash
az role assignment create --assignee <APP_ID> --role "Reservations Reader" --scope /providers/Microsoft.Capacity
az role assignment create --assignee <APP_ID> --role "Savings plan Reader" --scope /providers/Microsoft.BillingBenefits
```

Uden dem læses omkostninger og anbefalinger som før, og **Cloud → Forbrug → Forpligtelser** siger, hvilken rolle der skal tildeles.

## Google Cloud

Google Cloud har intet API til et projekts omkostninger: OneUptime læser dem fra din faktureringskontos eksport til BigQuery.

:::steps
### Eksportér din fakturering til BigQuery

Åbn Billing og derefter Billing export i Google Cloud-konsollen, og slå eksporten af detaljerede forbrugsomkostninger til et BigQuery-datasæt til. Google skriver den nogle timer bagud, fra den dag, du slår den til.

### Lad tjenestekontoen læse den

Giv forbindelsens tjenestekonto **BigQuery Data Viewer** på eksportens datasæt. Opsætningskommandoen har allerede givet den **BigQuery Job User**, så den kan køre forespørgslen i sit eget projekt.

### Angiv eksportens tabel

Redigér forbindelsen under **Cloud → Forbind**, og sæt under **Flere felter** **Tabel for faktureringseksport** til tabellens fulde navn: `<PROJECT_ID>.<DATASET>.gcp_billing_export_resource_v1_<BILLING_ACCOUNT_ID>`.
:::

Den detaljerede eksport nævner den ressource, hver omkostning gælder; standardeksporten siger kun tjenesten og regionen. BigQuery fakturerer forespørgslen: den første 1 TiB om måneden er gratis, derefter $6.25 pr. TiB, og en måned af en eksport fylder fra nogle få megabyte til nogle få gigabyte. Recommenders anbefalinger om maskintyper og ubrugte ressourcer læses med **Compute Recommender Viewer**, som opsætningskommandoen tildeler, og koster intet. Compute Engines forpligtelser vises fra Cloud Asset Inventory med **Cloud Asset Viewer**, som opsætningskommandoen allerede tildeler: der skal ikke gives mere.

## Faktureret, amortiseret og netto

Hver omkostning gemmes på tre måder, og **Cloud → Forbrug → Omkostninger**, en kontos **Omkostninger**, Clouds oversigt og budgetter viser den, du vælger:

- **Faktureret** er hver opkrævning den dag, din cloud fakturerede den, før kreditter og refusioner. En forudbetalt Savings Plan eller reservation er én stor opkrævning den dag, den blev købt, og det brug, den dækker, ser gratis ud resten af løbetiden.
- **Amortiseret** fordeler hver forpligtelses gebyrer over de dage og ressourcer, den dækker, så pengene lander, hvor de blev brugt. Stadig før kreditter og refusioner. Det er det, siderne viser, medmindre du vælger andet.
- **Netto** er amortiseret, minus kreditter, refusioner og rabatter: det, fakturaen lyder på.

| | Faktureret | Amortiseret | Netto |
|---|---|---|---|
| AWS | Cost Explorers ublandede omkostninger (unblended) | Cost Explorers amortiserede omkostninger | Cost Explorers netto amortiserede omkostninger, med kreditter og refusioner |
| Azure | Cost Managements faktiske omkostninger | Cost Managements amortiserede omkostninger | De amortiserede omkostninger: Azure trækker kreditter fra på faktureringskontoen, som et abonnements forbindelse ikke læser |
| Google Cloud | Eksportens omkostninger | Omkostningerne minus kreditterne fra rabatterne for forpligtet brug og fra abonnementer | Omkostningerne minus alle kreditter |

Kontakten over beløbene skifter grundlaget på siden, og OneUptime husker dit valg for dette projekt i din browser. Projektets eget grundlag, det siderne åbner med, og som budgetter overvåger, findes under **Cloud → Indstillinger → Omkostningsindstillinger**. Et budget kan overvåge sit eget grundlag: rediger det, og angiv **Omkostningsgrundlag**.

Omkostninger, der blev læst, før de tre blev gemt, viser deres fakturerede beløb på hvert grundlag. Hver forbindelse læser sine omkostninger igen én gang, så langt tilbage som en første læsning, så hvert grundlag bliver udfyldt.

## Konti i flere valutaer

OneUptime omregner aldrig selv en omkostning. Hver omkostning gemmes i den valuta, din cloud fakturerer den i, og, hvor din cloud oplyser, hvad den løb op i i amerikanske dollars, også i dem:

- AWS Cost Explorer giver omkostninger i amerikanske dollars, uanset hvilken valuta fakturaen betales i. En konto i AWS-regionerne i Kina faktureres i kinesiske yuan, uden amerikanske dollars.
- Azure Cost Management giver amerikanske dollars ved siden af faktureringsvalutaen under en Microsoft Customer Agreement. Et abonnement under en Enterprise Agreement eller med betaling efter forbrug giver måske kun sin faktureringsvaluta.
- Google Clouds faktureringseksport giver hver omkostnings vekselkurs, som regner den tilbage til amerikanske dollars.

Beløb over flere konti er i den valuta, der tæller flest af dem. Hver konto tæller i den valuta, den faktureres i, og også i amerikanske dollars, når dens cloud giver dem: konti, der alle faktureres i euro, lægges sammen i euro, som deres fakturaer, og konti i flere valutaer lægges sammen i amerikanske dollars, når deres clouds giver nok af dem. En note siger så, at omkostninger faktureret i en anden valuta vises i amerikanske dollars, som deres cloud omregnede dem: til din clouds kurser, som kan afvige lidt fra din fakturas. En kontos egen side viser dens omkostninger som faktureret.

En konto, der ikke kan tælles med i beløbenes valuta, vises nedenunder med sin valuta. Besparelser og forpligtelser lægges sammen i den valuta, de fleste konti faktureres i, da ingen cloud omregner dem. Et budget tæller de konti, der faktureres i dets valuta, og et budget i amerikanske dollars også dem, hvis cloud omregnede deres omkostninger. En rapport svarer i samme valuta som siderne og nævner de konti, den tæller i amerikanske dollars.

Omkostninger, der blev læst, før deres amerikanske dollars blev gemt, læses igen én gang, så langt tilbage som en første læsning, så de amerikanske dollars udfyldes.

## Måder at bruge mindre på

**Cloud → Forbrug → Besparelser** viser hver anbefaling, den største besparelse først: hvad der skal gøres, ved hvilken ressource, hvad der ville ændre sig, og hvad den sparer om måneden. Båndet over den lægger dem sammen, i alt og efter type: en mindre størrelse, en ressource, der står ubrugt, en forpligtelse. En anbefaling linker til siden for dens ressource, når OneUptime har ressourcen, og en, som OneUptime kan gennemføre, har **Anvend**: se [Gennemfør besparelser](#gennemfør-besparelser).

### Størrelsestilpasning ud fra OneUptimes egne målinger

En ressource, som ingen anbefalingstjeneste udtaler sig om, fordi den ikke er slået til, ikke dækker dens type eller finder den for ny, får sin størrelse vurderet af OneUptime ud fra de CPU- og hukommelsesmålinger, som dens forbindelse har taget de sidste 14 dage. OneUptime vurderer EC2-instanser, RDS-databaser og ElastiCache-klynger på AWS, virtuelle maskiner, fleksible PostgreSQL- og MySQL-servere og App Service-planer på Azure samt Compute Engine-VM'er og Cloud SQL-instanser på Google Cloud:

- **Overprovisioneret**, når den halvt så store størrelse, eller en fjerdedel, stadig ville have plads: på den mindre størrelse ville CPU'ens 95. percentil højst være 60 %, dens højeste CPU-måling højst 100 % og hukommelsens top højst 70 %, når hukommelsen læses.
- **Underprovisioneret**, når CPU'ens 95. percentil er 85 % eller mere, eller hukommelsens top 90 % eller mere: den dobbelt så store størrelse.

En ressource vurderes, så snart den har 6 dages målinger. Dens side viser dens **Størrelsestilpasning** ved siden af, hvad den koster, og en overprovisioneret står under **Cloud → Forbrug → Besparelser** med OneUptime som kilde. Det, en ændring sparer, er dens andel af det, ressourcen kostede de sidste 30 dage, så det kendes, så snart din cloud fakturerer ressourcen ved navn: Azures og Google Clouds detaljerede eksport gør det, og AWS gør det, når Omkostninger pr. ressource er slået til. Burstable størrelser som t3, B-serien og e2-micro vurderes aldrig.

Din cloud læser kun en VM's hukommelse med en agent af sin egen inde i VM'en: CloudWatch-agenten på en EC2-instans, Ops Agent på en Compute Engine-VM og ingen for en Azure-VM, som rapporterer den ledige hukommelse i stedet for den brugte. En VM, som [OneUptimes værtscollector](/docs/telemetry/hosts) kører på, vurderes i stedet ud fra den hukommelse, værtscollectoren læser:

- **VM'en og værten er én maskine**, når udbyder, konto, region og instans-ID alle passer: EC2-instans-ID'et, en Compute Engine-VM's numeriske ID eller en Azure-VM's `vmId`. Et værtsnavn alene giver aldrig et match, og en VM, som to værter gør krav på, f.eks. en klonet maskine, knyttes til ingen af dem. VM'ens side nævner dens vært, og værtens side nævner dens VM, hver med et link til den anden.
- **Hukommelse er værtens brugte hukommelse uden cache og buffere**, det tal værtens side viser i diagrammet, over de samme 14 dage. En travl filcache læses aldrig som en fuld maskine. Værten skal også have 6 dages målinger.
- **Hvor begge læser hukommelsen**, som på en Compute Engine-VM med Ops Agent og værtscollectoren, bruges den med flest målinger. CPU er altid din clouds måling.

VM'ens **Størrelsestilpasning** fortæller, hvor dens hukommelse kom fra, og det gør dens linje under **Cloud → Forbrug → Besparelser** også. En VM, der kun vurderes ud fra sin CPU, siger det med et link til at installere værtscollectoren. Værtscollectoren stempler sin clouds identitet med trinnet `resourcedetection/cloud`, som [værtsvejledningens konfiguration](/docs/telemetry/host-otel-collector) indeholder. En vært med OneUptimes standardkonfiguration får trinnet med OneUptimes næste udgivelse, og en vært med din egen konfiguration skal have det tilføjet. Kubernetes-noder overlades til [Kubernetes-omkostningsobservability](/docs/telemetry/kubernetes-cost), som vurderer requests for det, der kører på dem.

### Forpligtelser

**Cloud → Forbrug → Besparelser** og en kontos **Omkostninger** viser, hvor meget af de seneste 30 dages forbrug hver kontos forpligtelser betalte, og hvor meget af dem der blev brugt, en linje for hver slags:

- AWS: Savings Plans og Reserved Instances, fra Cost Explorer. En organisations administrationskonto læser dem for hver konto i organisationen.
- Azure: besparelsesplaner og reservationer, fra Cost Management, i amortiseret omkostning.
- Google Cloud: rabatter for forpligtet brug, fra din faktureringseksport. Eksporten oplyser ikke, hvor meget af en forpligtelse der forblev ubrugt, så hvor meget der bruges, vises ikke.

En konto uden forpligtelser viser, hvad der kørte til on demand-priser, som en forpligtelse ville betale billigere. Hver slags tal er dens clouds egne, og slags lægges aldrig sammen: en reservation og en Savings Plan kan begge tælle den samme maskines forbrug som deres at dække. Hver enkelt forpligtelse vises under **Cloud → Forbrug → Forpligtelser**: se [Forpligtelser og fornyelser](#forpligtelser-og-fornyelser).

## Forpligtelser og fornyelser

**Cloud → Forbrug → Forpligtelser** viser hver Savings Plan, reservation og rabat for forpligtet brug, som dine forbindelser kan læse, så ingen udløber ubemærket:

- **Aktive forpligtelser** øverst tæller de aktive og dem, der udløber inden for 90 dage, **Udnyttelse** hvor meget af dem der blev brugt de seneste 30 dage, og hvad der blev efterladt ubrugt, og **Dækning** hvor meget af forbruget de dækker.
- **Udløber snart** viser dem, der udløber inden for 90 dage og ikke fornyer sig selv, hver med sin fornyelsesplan: hvad der skal købes for at beholde rabatten (dens forpligtelse pr. time eller dens instanser, i den andel, der blev brugt), hvad det koster og sparer om måneden, hvornår det er tjent hjem, og hvor meget af forbruget der er dækket nu, og når den udløber. **Forny i konsollen** åbner siden, hvor din cloud fornyer den.
- **Alle forpligtelser** er hele listen: hvad hver er og dækker, dens konto, hvornår den udløber, dens løbetid og betalingsmulighed, hvor meget af den der blev brugt de seneste 30 dage, og det brug, den betalte, og hvad det sparede.
- **Købsplaner** er det, din clouds anbefalingstjeneste foreslår at købe, hver med hvad den ville koste og spare om måneden, hvornår den ville være tjent hjem, og hvordan dækningen ville ændre sig. **Køb i konsollen** åbner siden, hvor den købes.
- Under dem hver kontos forpligtelser efter slags, som dens **Omkostninger** viser dem, og hvornår forpligtelserne advarer, med **Rediger advarsler**.

OneUptime planlægger kun: den køber, fornyer eller returnerer aldrig en forpligtelse. Du køber i din clouds konsol.

| | Hvor forpligtelserne kommer fra | Hvad der vides om hver |
|---|---|---|
| AWS | Cost Explorers Savings Plans og Reserved Instances, hver med sit eget brug, og Savings Plans API for de købte planer, også dem i kø til at starte | Dens udløb, løbetid, betalingsmulighed, forpligtelse pr. time eller instanser, gebyrer og brug de seneste 30 og 7 dage |
| Azure | Tenantens reservationer og besparelsesplaner | Dens udløb, løbetid, faktureringsplan, om den fornyer sig selv, og brug de seneste 30 og 7 dage |
| Google Cloud | Compute Engines forpligtelser, fra Cloud Asset Inventory | Dens udløb, plan, ressourcer og om den fornyer sig selv. Google Cloud siger ikke, hvor meget af en forpligtelse der bruges |

En organisations administrationskonto viser hver kontos på AWS. Forbrugsbaserede rabatter for forpligtet brug, som Google Cloud holder på faktureringskontoen i stedet for i et projekt, vises endnu ikke.

### Forpligtelsesadvarsler

Forpligtelser opretter advarsler, der tilkalder via vagtpolitikker som enhver advarsel. Under **Cloud → Indstillinger → Omkostningsindstillinger** siger **Forpligtelsesadvarsler** hvornår:

- **Advar før en forpligtelse udløber**: til at starte med 90, 30 og 7 dage før udløbet. Én advarsel ved den nærmeste af de dage, forpligtelsen har nået, hvor hver nærmere overtager fra den forrige. En forpligtelse, der fornyer sig selv, eller hvis fornyelse står i kø til at starte, når den udløber, opretter ingen.
- **Advar ved udnyttelse under**: til at starte med 80 %, af en forpligtelses seneste 7 dage, når den har kørt en uge. Advarslen løses, når brugen er tilbage.
- **Advar ved dækning under**: til at starte med 60 %, af det forbrug, en kontos forpligtelser af én slags kunne dække, efter at de har dækket mere. Den løses, når dækningen er tilbage. Tom opretter dækning ingen advarsel.

**Advar om forpligtelser** slår dem alle fra, og **Advarselsalvor**, **Vagtpolitikker** og **Ejere** siger, hvor alvorlige de er, hvem der tilkaldes, og hvem der ejer dem. Hver advarsel siger, hvad forpligtelsen dækker, og hvad den betalte, og peger på dens fornyelsesplan. En advarsel løses af sig selv, når dens forpligtelse udløber, fornyes eller ikke længere vises. At slette en cloudkonto løser også advarslerne om dens forpligtelser og dens dækning inden for en time. Når de slås til igen, advarer en forpligtelse, der har nået en af de dage, på ny, og det samme gør en konto, hvis dækning stadig er for lav.

## Gennemfør besparelser

OneUptime gennemfører en besparelse gennem kontoens cloudforbindelse, så snart dens indstilling **Besparelseshandlinger** tillader det: [Besparelseshandlinger](/docs/telemetry/cloud-accounts#besparelseshandlinger) siger, hvad hvert valg giver adgang til. Den foretager kun ændringer i ét trin: Den stopper en ubrugt instans eller database, skifter et gp2-volumen til gp3, sletter en ikke-tilknyttet disk, et gammelt øjebliksbillede eller et ubrugt image, frigiver en ubrugt adresse og ændrer, når du tillader det, en instans' eller databases størrelse til den anbefalede. Den køber aldrig en forpligtelse: **Køb i konsollen** åbner din clouds side til det.

:::steps
### Vælg Anvend

Under **Cloud → Forbrug → Besparelser** vælger du **Anvend** ved en besparelse. Dialogen siger, hvad der ændres, hvad den sparer om måneden, hvordan den fortrydes, eller at den ikke kan, og hvem der godkender den.

### En ejer godkender den

En person, der er angivet som ejer af ressourcen, eller et medlem af et team, der ejer den, og som også må redigere den, godkender ændringen. En ressource uden ejer godkendes af en Projektejer, Projektadministrator eller Cloudadministrator. Når du selv må godkende den, gennemfører **Anvend** den med det samme, som dig. Ellers venter den under **Venter på godkendelse**, til en ejer vælger **Godkend**, eller **Skjul** med en årsag. Mens den venter, tæller sidemenuen den ved siden af **Besparelser**, sammen med alle andre ændringer, der venter på godkendelse.

### OneUptime gennemfører den

Ændringen foretages gennem forbindelsen og står på ressourcens og kontoens tidslinjer, med hvem der godkendte den. Af en slettet disk tages først et sidste øjebliksbillede, medmindre du slår **Tag et sidste øjebliksbillede først** fra.
:::

Hver ændring siger, hvordan den fortrydes: **Fortryd** under **Foretagne ændringer** starter en stoppet instans igen, sætter et volumen eller en størrelse tilbage eller genskaber en slettet disk fra dens sidste øjebliksbillede. Det, der sletter for altid, som et øjebliksbillede, et image eller en frigivet adresse, kan ikke fortrydes, og dialogen siger det, før du anvender det. Hvor projektet kræver to godkendelser med **Kræv to godkendelser for mere risikable rettelser**, kræver en ændring, der ikke kan fortrydes, to personer.

En ressource, hvis mærker siger, at den administreres som kode, for eksempel af Terraform eller CloudFormation, ændres i stedet i sin kode: Dialogen tilbyder **Åbn pull request** til det repository, der deklarerer den, så næste apply ikke tager besparelsen tilbage.

### Bevist af regningen

**Sparet denne måned** tæller kun det, din clouds regning viser. Så snart tre dage efter en ændring er faldet på plads på regningen, sammenlignes ressourcens pris pr. dag med ugen før ændringen: Den **Ses på regningen**, når prisen er faldet med mindst en fjerdedel af det lovede, **Ses ikke på regningen**, når den ikke er, og **Kan ikke måles**, når din cloud ikke fakturerer ressourcen ved navn. **Regningen kontrolleres** tæller de ændringer, der stadig venter på de dage.

## Tidsplaner uden for arbejdstid

Under **Cloud → Forbrug → Tidsplaner** stopper en tidsplan instanser og databaser, der ikke er produktion, uden for arbejdstid og starter dem igen:

:::steps
### Vælg ressourcerne

Angiv det cloudmærke, der vælger dem, for eksempel `Schedule` = `office-hours`, i én konto eller i dem alle.

### Sig, hvornår de kører

Vælg arbejdsdagene, tidspunktet de starter, og tidspunktet de stopper, i 24-timersformat, og tidszonen.
:::

Når arbejdstiden slutter, stopper en tidsplan gennem sin kontos forbindelse hver kørende ressource, som dens mærke vælger, og som vides ikke at være produktion, og når den begynder, starter den kun det igen, den selv stoppede: En ressource, som nogen stoppede manuelt, forbliver stoppet. **Se ressourcer** viser, hvad en tidsplan vælger nu, og hvorfor den lader nogle køre. Den stopper EC2-instanser og RDS-databaser på AWS, virtuelle maskiner på Azure og Compute Engine-instanser på Google Cloud. AWS starter selv en database igen, der har været stoppet i syv dage.

En start kan mislykkes: Skyen kan mangle plads til instansen lige da, eller den svarer måske ikke. Mens arbejdstiden løber, prøver tidsplanen igen hvert femte minut, og **Cloud → Forbrug → Tidsplaner** siger, hvor mange der ikke startede. Ressourcens ejere får en e-mail med den seneste årsag, når den stadig ikke kører efter tre forsøg, og med det samme, når kun et menneske kan rette det, for eksempel fordi forbindelsens rolle mangler tilladelsen. De får en til, når den kører igen. En ressource, der er væk, prøves ikke igen. Det, der først er startet, forbliver, som du efterlader det: Stop det manuelt i arbejdstiden, og det forbliver stoppet.

En tidsplan stopper aldrig produktion eller en ressource, hvis miljø intet siger. En ressource vides ikke at være produktion, når:

- et af dens mærker siger det, under en nøgle som `environment`, `env`, `stage`, `tier` eller `deployment.environment`, med et ord som `dev`, `test`, `qa`, `staging` eller `sandbox`;
- eller dens konto er markeret som **Ikke-produktion** under **Miljø** i kontoens **Indstillinger**.

En OneUptime-etiket gør aldrig en ressource til ikke-produktion for en tidsplan. Omdøbes en etiket, ændres hver ressource, der bærer den, på én gang, så en etiket som `Staging` eller `env: dev` læses kun dér, hvor en person godkender ændringen, som ved **Anvend**. Produktion vinder: Et mærke, der siger `prod`, `production` eller `live`, en konto markeret som **Produktion**, eller en etiket som `Production` eller `env: prod` holder en ressource kørende, uanset hvad andet siger. En ressources navn læses aldrig til det. Hvert stop læser ressourcen igen lige før det foretages. Slår du en tidsplan fra, stopper den intet mere og starter det, den stoppede, når dens arbejdstid begynder; sletter du den, startes det, den stoppede, med det samme. Slår du den til igen uden for arbejdstid, eller giver du den et andet mærke, en anden konto eller en anden slags ressource at stoppe, stopper den inden for fem minutter det, den vælger, som en ny tidsplan gør. Ellers kører en ressource, som nogen starter manuelt uden for arbejdstid, til næste gang arbejdstiden slutter.

## AI-regler for besparelser

Med **Aktivér AI** slået til foreslår OneUptime AI efter hver læsning af kontoens besparelser hver besparelse, den kan gennemføre, til ressourcens ejere, og de godkender eller afviser den under **Venter på godkendelse**. Under **Cloud → Indstillinger → AI-regler for besparelser** siger en regel, hvad OneUptime AI gør med de besparelser, den passer på, efter typen af ændring, ressourcens miljø og dens cloud: **Fra**, **Foreslå til ejeren** eller **Handl uden at spørge**, op til en månedlig grænse. Uden regel foreslås hver besparelse, og ingen gennemføres; med regler kun det, en regel passer på, og mellem regler, der passer, vinder den mest forsigtige.

En regel handler kun uden at spørge på en ressource, der vides ikke at være produktion, sådan som en tidsplan læser det, ud fra dens mærker eller dens konto og aldrig ud fra dens etiketter alene, kun for en ændring, der kan fortrydes, kun op til den laveste grænse blandt de regler, der passer, og højst 10 gange i timen i et projekt: Alt andet foreslås. Ressourcen læses igen lige før ændringen foretages, og en, der til den tid ikke længere vides ikke at være produktion, foreslås i stedet. En ændring foretaget uden at spørge står på tidslinjerne med den regel, der foretog den, og dens ejere kan fortryde den. En afvist eller fortrudt besparelse foreslås ikke igen i 30 dage.

## Budgetter

:::steps
### Opret et budget

Opret et budget under **Cloud → Forbrug → Budgetter**, og vælg, hvad det **Gælder for**: alle konti, én **Konto**, en **Omkostningsgruppe**, sådan som dens regler fordeler forbruget, eller de tjenester, regioner og tags, et **Filter** nævner, skrevet som en omkostningsgruppes regler. Lad dets **Omkostningsgrundlag** være tomt for at tælle projektets.

### Sig, hvad det må koste

Dets **Periode** er en måned, et kvartal eller et år, og dets **Beløb** er, hvad én periode må koste. Kvartaler og år starter i **Årets første måned**: fra april løber et år fra april til marts. Et års **Budgetplan** kan fordele beløbet ligeligt på månederne eller give hver måned sit eget i en **Månedsplan**. Hver måned holdes så til sin egen andel, så en stille måned aldrig får en advarsel for en travl måneds forbrug.

### Vælg, hvornår det advarer

**Advar ved** tager de andele af budgettet, der skal handles ved, i procent: 80 og 100 til at begynde med. **Advar, når det er på vej til at blive overskredet** advarer også, én gang pr. periode, når perioden er på vej til at koste mere end budgettet. **Advar ved usædvanlige dage** advarer også dagen efter en dag, der kostede langt mere end normalt: se [Usædvanlige dage](#usædvanlige-dage). **Advarselsalvor** siger, hvor alvorlige dets advarsler er.

### Vælg, hvem der får besked

Personerne og teamene under **Underret** får besked via e-mail og chat, når forbruget passerer en andel under 100 %, uden advarsel, så ingen tilkaldes for forbrug inden for budgettet. **Giv omkostningsgruppens team besked** giver også det team besked, som omkostningsgruppen hører til. Fra 100 % oprettes en advarsel, de ejer den, og **Vagtpolitikker** tilkaldes. Et budget uden nogen at give besked opretter en advarsel ved hver andel.
:::

Et budget kontrolleres efter hver læsning af omkostningerne og hver time. Når periodens forbrug passerer en andel, får de personer, der skal underrettes, besked, eller fra 100 % oprettes en advarsel, én for den højeste, når en læsning passerer flere på én gang, og en ny periode løser den forrige periodes advarsler. At slå et budget fra eller slette det løser også dets advarsler, og det samme gør det at slette den omkostningsgruppe, det tæller. Et budget, der ændres i løbet af sin periode, til et andet beløb eller andre omkostninger, går efter det, det er nu: en advarsel, der ikke længere gælder, løses, og der gives besked på ny, når forbruget passerer hver andel af det nye beløb. Et år fordelt på måneder kontrolleres én måned ad gangen, mod den måneds andel. Et budget tæller de konti, der faktureres i dets valuta, og et budget i amerikanske dollars også dem, hvis cloud omregnede deres omkostninger, på dets grundlag: et amortiseret budget udløses ikke af en forpligtelse købt på forhånd, som et faktureret budget tæller den dag, den blev købt.

En periode er på vej til at blive overskredet, når det, den har kostet indtil nu, resten af denne måned i den seneste hele uges tempo og et kvartals eller et års senere måneder ifølge [prognosen](#prognoser) tilsammen er mere end budgettet.

Hvert budgets række viser, hvad det tæller, dets periode og perioden indtil nu: for et år fordelt på måneder denne måned mod dens andel, med året ved siden af. Dets side viser perioden måned for måned mod hver måneds andel, denne måned dag for dag, hvad der kostede mest, og hvem der får besked. Siden for et årsbudget kan gemme dets prognose som dets plan.

AI-agenter kan oprette og ændre budgetter via [MCP-serveren](/docs/ai/mcp-server), og scripts med CLI'ens kommando `oneuptime cloud-budget`: se [Ressourceoperationer](/docs/cli/resource-operations).

### Usædvanlige dage

Efter hver læsning holdes hver af en kontos sidste 14 hele dage op mod de 14 dage før den. En dag er usædvanlig, når en tjeneste kostede det dobbelte af sin normale dag eller mere, eller hele kontoen halvanden gang sin normale dag eller mere. I begge tilfælde skal det være mindst 10 mere end normalt i kontoens valuta og mindst 5 % af kontoens normale dag, så nogle få øre aldrig tæller som en top. En dags normale værdi er medianen af de 14 dage før den, så en enkelt top flytter den lidt, og en konto vurderes først, når den har en uges omkostninger.

**Cloud → Forbrug → Omkostninger** markerer de usædvanlige dage i det daglige forbrug, over deres søjler, og viser dem under det. På tværs af alle konti åbner hver markering dens kontos **Omkostninger**. Et månedsbudget for alle konti eller én konto opretter én advarsel for hver konto og dag, dagen efter, og nævner hver tjeneste, der lå højt. Ethvert andet budget holder det, det tæller, op mod sin egen normale dag på samme måde. En stigning, der varer i flere dage, rapporteres den dag, den begyndte, og en dag, der er mere end en uge gammel, rapporteres ikke. Et budget, der blev oprettet før disse advarsler, opretter dem først, når du redigerer det og slår dem til.

## Prognoser

**Cloud → Forbrug → Prognose** siger, hvad forbruget er på vej til at koste i hver af de næste 12 måneder, for alt, en konto, en omkostningsgruppe eller en tjeneste, på det omkostningsgrundlag, du vælger. Den siger, hvordan hver prognose laves, ud fra de hele måneder med omkostninger, som OneUptime gemmer, et år eller lidt mere:

- **Denne måned** er det, den har kostet indtil nu, med hver dag, der mangler, til gennemsnittet af de seneste syv hele dage, sådan som et budget fremskriver den.
- **Med færre end 3 hele måneder** fører hver kommende måned det tempo videre, uden sandsynligt interval: der er læst for lidt til at skelne en tendens fra et enkeltudsving.
- **Fra 3 hele måneder** går en tendens gennem hver måneds gennemsnitsdag: medianen af hældningerne mellem hver to måneder, så én afvigende måned næsten ikke flytter den.
- **Fra 12 hele måneder** husker hver kalendermåned også, hvor langt den lå over eller under tendensen sidste år, så en decembertop også forudsiges for næste december.

Hver kommende måned har et sandsynligt interval, hvor den bør lande 8 gange ud af 10, ud fra hvor langt tidligere måneder faldt fra deres tendens, og aldrig smallere end 5 % til hver side. Det bliver bredere, jo længere ude en måned ligger, og jo færre måneder prognosen bygger på. Fra 12 hele måneder er hvert interval endnu bredere, fordi et år kun viser hver kalendermåned én gang. En prognose er intet løfte: en ny tjeneste, en migrering eller en prisændring flytter de kommende måneder på måder, ingen tidligere måned viser.

**Hvad nu hvis** lader hver kommende måned vokse eller skrumpe fra den måned, du vælger, med den andel, du skriver, fx 20 % fra januar. **Gem som budgetplan** gør de næste tolv måneder til et årsbudgets plan, i et nyt budget eller et, du har, hvor hver måned holdes til sin forventede andel.

## Budgetter og prognoser i API'et

Budgetter er en API-ressource (`cloud-budget`) med CLI-kommandoer og MCP-værktøjer som enhver ressource. Et budgets `scope` er `allAccounts`, `account` (med `cloudAccountId`), `costGroup` (med `cloudCostGroupId`) eller `filter` (med `filterRules`, skrevet som en omkostningsgruppes regler). Dets `period` er `month`, `quarter` eller `year`, fra `fiscalYearStartMonth`, 1 til 12. Et års `planSplit` er `none`, `equal` eller `byMonth`, med dets tolv måneder i `monthlyPlan`, i regnskabsårets rækkefølge.

Sådan læser du et budgets periode måned for måned, denne måneds dage og hvad der kostede mest, som dets side gør:

```bash
curl -X POST "https://oneuptime.com/api/cloud-budget/<budget ID>/spend" \
  -H "apikey: <API key>" -H "tenantid: <project ID>"
```

Sådan forudsiger du et omfang 1 til 24 måneder frem med et valgfrit hvad-nu-hvis:

```bash
curl -X POST "https://oneuptime.com/api/cloud-budget/forecast" \
  -H "apikey: <API key>" -H "tenantid: <project ID>" -H "Content-Type: application/json" \
  -d '{"scope": "costGroup", "cloudCostGroupId": "<group ID>", "monthsAhead": 12, "growth": {"percent": 20, "fromMonth": "2027-01"}}'
```

Svarets `forecast` har sin `method` (`pace`, `trend` eller `trendAndSeason`), de måneder, den blev lavet ud fra, og hver måned med sit `amount` og, for de kommende, sit `low` og `high`. Send `basis` som `billed`, `amortized` eller `net` for at forudsige på det grundlag; uden det ligger prognosen på projektets, og svarets `basis` siger hvilket. Et budgets forbrug ligger på dets eget grundlag.

## Hvor pengene går hen

**Cloud → Forbrug → Omkostninger** opdeler en periodes forbrug efter tjeneste, region, konto eller ressource og på fire måder mere:

- Efter miljø i app-platforme: hvert miljøs platformtjeneste i dets konto og region, såsom Amazon ECS eller Cloud Run, og et Elastic Beanstalk-miljøs ressourcer efter det tag, AWS giver dem.
- Efter app: det, en platform fakturerer en app ved navn, såsom en Cloud Run-tjeneste eller en Container App. Amazon ECS fakturerer sine opgaver og App Service sine planer, så deres apps' omkostninger forbliver deres miljøs.
- Efter tag: hver værdi af det tag, du vælger. En omkostning beholder de tags, den havde, da den blev læst: etiketterne fra en faktureringseksport fra Google Cloud, ellers tags fra den ressource, den faktureres til, hvilket på AWS kræver Omkostninger pr. ressource.
- Efter omkostningsgruppe: hver gruppe i den [omkostningsvisning](/docs/telemetry/cloud-cost-allocation), du vælger, sådan som dens regler fordeler forbruget.

Under listen fortæller kortet, hvad resten beløb sig til: det, der ikke er i noget miljø, det, der faktureres til et miljø som helhed, det, der ikke har tagget, eller det, der ikke er i nogen gruppe. Omkostninger, der blev læst, før tags blev gemt, læses igen én gang, så langt tilbage som en første læsning, så deres tags bliver udfyldt.

## Påkrævede tags

Forbrug er kun så godt fordelt som de tags, det har. Under **Cloud → Forbrug → Tags** angiver du, hvilke tags alle ressourcer skal have, f.eks. `team`, `env` og `cost-center`, og ser, hvor meget af dit forbrug og dine ressourcer der har dem, hvilke ressourcer der ikke har, og hvem der oprettede hver ny ressource uden dem.

:::steps
### Kræv et tag

Vælg **Kræv et tag**, og angiv dets **Tag-nøgle**. Under **Tilladte værdier** angiver du op til 100 værdier, det må have, adskilt med kommaer, eller lader feltet stå tomt for at tillade enhver værdi. Vælg en **Konto** for kun at kræve tagget i den konto. En **Beskrivelse** under **Flere felter** fortæller i e-mailene, hvad tagget er til.

### Læs dækningen

Siden åbner med, hvor meget af de sidste 30 dages forbrug og af dine ressourcer der har alle påkrævede tags. Derunder står de ressourcer, der mangler et tag, de dyreste først, så hvert tag for sig, udviklingen over de sidste 12 uger og hver konto.

### Tag det, der mangler

Hver ressource, der mangler et tag, viser den værdi, OneUptime foreslår, og kommandoen, der sætter den i din cloud. En ressource, der er erklæret i kode, fortæller, hvilken kode der erklærer den: tilføj tagget der, ellers fjerner næste deploy det igen.
:::

- **Nøgler matcher uanset store og små bogstaver.** `Team`, `team` og `TEAM` er én nøgle, og en ressource har tagget, når en hvilken som helst stavemåde af det har en tilladt værdi. Værdier matcher også uanset store og små bogstaver, og en tom værdi er ingen værdi.
- **En tilladt værdi kan være et mønster.** `*` står for vilkårlige tegn og `?` for ét, så `prod-*` passer på `prod-eu` og `prod-us`. Mønstre er ikke regulære udtryk.
- **En kontos egne tags.** Et tag, der kræves i én konto, erstatter der projektets tag med samme nøgle, og en konto kan kræve en nøgle af sin egen. En kontos **Tags** viser begge.
- **Intet ændres i din cloud.** OneUptime stopper eller tagger aldrig en ressource på grund af et manglende tag. Den giver personer besked og foreslår værdien.

### Dækning

- **Forbrug med tags** er andelen af de sidste 30 dages omkostninger, der har alle påkrævede tags, efter de tags hver omkostning blev læst med. Den beregnes, hver gang du åbner siden, så et tag, du kræver i dag, også måles over de sidste 30 dage. AWS-omkostninger har først tags, når [Omkostninger pr. ressource](#omkostninger-pr-ressource) er slået til: indtil da viser en AWS-kontos forbrug **Ikke målt** i stedet for 0 %.
- **Ressourcer med tags** er andelen af de ressourcer, dine forbindelser viser, der har alle påkrævede tags, som de er tagget nu.
- **Dækning over tid** viser hver af de sidste 12 uger: forbrug ud fra omkostningerne og ressourcer ud fra den optælling, OneUptime laver hver dag.

### Nye ressourcer

En ressource, som din forbindelse viser efter kontoens første fulde liste, er ny. Forbindelsen laver en liste hvert 30. minut, så en ny ressource findes inden for den time, den oprettes. Om en, der mangler et påkrævet tag, gives der besked én gang:

- **Hvem der får besked.** Den, der oprettede den, når kontoens ændringslog nævner et medlem af dit projekt ved vedkommendes e-mailadresse, og ressourcens ejere ud fra ejerregler og teams. Kan ingen af dem få besked, får Projektejerne det. Hver af dem skal kunne læse dine cloudressourcer.
- **Hvor ofte.** Én e-mail i timen samler alt nyt for hver person. Under **Yderligere indstillinger** sender **Én e-mail pr. ressource** hver for sig, og **Udløs en advarsel** udløser også en advarsel for hver konto med alvoren og vagtpolitikkerne under **Hvor advarsler sendes hen**.
- **Når den bliver tagget.** En ressource, der tagges, før e-mailen sendes, udelades af den, og listen **Nye ressourcer** markerer hver ressource som **Tagget**, så snart den har dem.

### Foreslåede værdier

OneUptime foreslår kun en værdi, når tagget tillader den:

- **En team-agtig nøgle**, f.eks. `team`, `owner` eller `squad`: det team, der ejer ressourcen.
- **En miljø-agtig nøgle**, f.eks. `env`, `environment` eller `stage`: App Platforms-miljøet for en app, der kører som ressourcen, eller for en VM det deploymentmiljø, dens vært rapporterer.
- **Enhver nøgle**: den værdi, de fleste ressourcer ved siden af har, i samme CloudFormation-stak, samme Azure-ressourcegruppe eller med samme navn før deres nummer, f.eks. `web-1` og `web-2`. Mindst to skal være enige.
- **Et tag, der tillader én værdi**: den værdi.

Kommandoen sætter tagget i ét trin fra din clouds egen shell: `aws resourcegroupstaggingapi tag-resources` på AWS, `az tag update --operation Merge` på Azure og `gcloud ... add-labels` eller `--update-labels` for Compute Engine-VM'er og -diske, Cloud Storage-buckets og Cloud SQL-instanser på Google Cloud.

## Rapporter og eksporter

### Omkostningsrapporter

**Cloud → Forbrug → Rapporter** sender efter en tidsplan, hvad skyerne koster, pr. e-mail og til Slack- eller Microsoft Teams-kanaler, så de, der skal bruge tallene, får dem uden at åbne OneUptime. En rapport har:

- **Dækker**: alle konti, én konto, en omkostningsgruppe eller en omkostningsvisning med alle dens grupper.
- **Periode**: sidste uge (mandag til søndag), sidste måned eller måneden til dato. Hver sammenlignes med perioden før: ugen før, måneden før eller sidste måned til samme dag.
- **Omkostningsgrundlag**: faktureret, amortiseret eller netto. Tomt er det projektets, som Omkostninger åbner med. Rapporten siger altid, hvilket grundlag den bruger.
- **Tidsplan**: hver uge eller hver måned, på en dag og et tidspunkt i en tidszone, efter de samme regler som opsummeringerne i Slack og Microsoft Teams. En ny ugentlig rapport sendes næste mandag kl. 09:00 i din tidszone, en månedlig den 1., og senere rapporter beholder den dag og det tidspunkt hele året.

E-mailen siger, hvad perioden kostede i forhold til perioden før, budgetterne for det, rapporten dækker (hvert over sin egen periode til dato), de tjenester, der steg og faldt mest, en omkostningsvisnings grupper og det, ingen gruppe tager, de usædvanlige dage, de største ventende besparelser og hvor meget af forbruget forpligtelser dækker. Tallene er vedhæftet som CSV. **Åbn Omkostninger** åbner **Omkostninger** på præcis rapportens dage, grundlag og visning, så rapportens tal og sidens er de samme. Tallene er i samme valuta som siderne: den nævner de konti, den tæller i amerikanske dollars, som deres cloud omregnede dem, og dem, den udelader.

En rapport over alle konti nævner budgetterne for alle konti, en rapport over én konto eller en omkostningsgruppe nævner sine egne, og en rapport over en omkostningsvisning nævner dem for alle konti og dem for dens grupper. Hvert budget står, som dets egen side viser det på rapportens sidste dag: dets måned, kvartal eller år til dato eller, for et år fordelt på måneder, den måned mod sin andel, på budgettets eget grundlag. Et filters budget står ikke i nogen rapport.

En Slack- eller Microsoft Teams-kanal får en kort besked: totalen og dens ændring, budgettet, de første linjer af rapportens lister og **Åbn Omkostninger**.

### Hvem der får en rapport

- Projektets personer og teams får den pr. e-mail via deres notifikationsindstillinger, hvor hver person kan slå cloudomkostningsrapporter fra. Hver person får de tal, de må læse: den, hvis adgang er begrænset af etiketter, får kun sine konti, og den, der ikke længere må læse projektets cloudomkostninger, udelades.
- **E-mailadresser** uden for projektet, f.eks. din revisors, og Slack- og Microsoft Teams-kanaler kræver tilladelsen Cloudadministrator, eller Projektadministrator eller Projektejer, fordi OneUptime ikke kan vide, hvem der læser dem. De får rapporten, som den person, der tilføjede dem, må læse den, og holder op med at få den, hvis personen mister tilladelsen. En API-nøgle kan ikke angive dem. Uden tilladelsen kan du stadig ændre resten af rapporten og fjerne adresser og kanaler. Mister den person, der tilføjede dem, tilladelsen, kan en, der har den, gemme dem igen.
- Den, der må oprette de andre Cloud-poster, fra Cloudmedlem og op, kan oprette, ændre og slette rapporter. Den, der har Cloud på niveauet Seer, kan læse dem.

En rapport går til højst 200 personer, 25 adresser og 10 kanaler af hver slags. **Seneste udsendelse** viser, hvornår den sidst blev sendt, og hvem den udelod og hvorfor. En rapport, der ikke kan læses, når den skal sendes, eller som ikke er nået ud til alle, prøves igen hvert minut, indtil den næste skal sendes, og ingen får den to gange. **Seneste udsendelse** viser **Ikke sendt**, så længe den ikke har nået nogen, og **Forhåndsvisning** viser, hvad der gik galt.

### Et afsnit til hvert team

En rapport over en omkostningsvisning kan sende hver gruppe sit eget afsnit med **Send hver gruppes team dets afsnit**. Medlemmerne af hver gruppes team, angivet på gruppen, får deres gruppes forbrug i forhold til perioden før, de tjenester i den, der steg og faldt mest, og dens usædvanlige dage. En delt gruppe har intet eget afsnit: dens omkostninger ligger i de grupper, den fordeles mellem. Rapportens egne personer, teams og adresser får alle grupper. Den, der er med i to gruppers teams, får begge afsnit. Én månedlig rapport over en omkostningsvisning på denne måde er månedens showback.

### Forhåndsvisning og Send mig en kopi

**Forhåndsvisning** viser, hvad en rapport siger nu, som du må læse den, og som e-mailen viser den, og hvem den seneste udsendelse udelod og hvorfor. **Send mig en kopi** mailer den til dig nu.

### Download CSV

**Download CSV** gemmer det, et kort viser: **Hvor pengene går hen** på **Omkostninger**, i enhver opdeling og i forhold til perioden før, hver dags forbrug, anbefalingerne under **Besparelser** og en omkostningsgruppes side. Filnavnet siger, hvad den indeholder, hvad den er opdelt efter, visningen og kontoen, omkostningsgrundlaget og dagene, f.eks. `cloud-costs-by-service-amortized-2026-11-01-to-2026-11-30.csv`. Tal er almindelige tal, og en tekst, som et regneark ville læse som en formel, begynder med en apostrof.

### FOCUS

**Eksportér FOCUS** på **Omkostninger** downloader alle periodens omkostninger som en FOCUS 1.2-fil, FinOps Open Cost and Usage Specification i version 1.2, som økonomiværktøjer læser. En fil rummer højst 93 dage og hver valuta, konti faktureres i, hver linje i sin egen.

Filen har hver kolonne, FOCUS 1.2 gør obligatorisk, og de betingede, som OneUptime har data til: `RegionId`, `RegionName`, `ResourceId`, `ResourceName`, `SubAccountId`, `SubAccountName` og `Tags`. Den har en linje for hver omkostning, OneUptime gemmer: en dag, en konto, en tjeneste, en region og, hvor skyen nævner den, en ressource.

- `BilledCost` er det, skyen fakturerede, og `EffectiveCost` det, det kostede med forpligtelser fordelt over det, de dækker.
- Det, skyen trak fra, dens kreditter, refusioner og rabatter, er en linje for sig med `ChargeCategory` sat til `Credit`. Filens `EffectiveCost` lagt sammen er nettoomkostningen.
- `ChargeCategory` er `Tax` for de omkostninger, AWS fakturerer under sin Tax-tjeneste, og `Usage` for resten.
- `BillingAccountId` er den konto, forbindelsen læser regningen fra: en AWS-organisations administrationskonto, en Google Cloud-faktureringskonto eller Azure-abonnementet, da Azure-faktureringskontoen ikke læses. `SubAccountId` er AWS-kontoen, Azure-abonnementet eller Google Cloud-projektet.
- Datoer er hele UTC-dage, hvor slutningen af opkrævningsperioden og af faktureringsperioden ikke er med. Faktureringsperioden er kalendermåneden.

Det, FOCUS 1.2 beder om, men OneUptime ikke læser, er tomt eller sat lig, som specifikationen tillader. `PricingQuantity` og `PricingUnit` er tomme, fordi omkostningerne læses pr. dag, tjeneste, region og ressource, ikke pr. forbrugstype. `ListCost` og `ContractedCost` er lig med `BilledCost`, som FOCUS beder om, når enhedspriser ikke kendes. Et køb, f.eks. en reservations forudbetaling, er forbruget af den tjeneste, det blev købt til. Der er ingen kolonner for SKU'er, forpligtelsesrabatter, kapacitetsreservationer eller fakturaer. FOCUS 1.3 og 1.4 tilføjer kolonner, som en læser af 1.2 klarer sig uden.

### Fra API'et og CLI'en

API'et svarer med en opdeling, ikke kun omkostningernes linjer, så et økonomisystem kan hente månedens viderefakturering:

- `POST /api/cloud-cost/breakdown` med `by` (`service`, `region`, `account`, `resource`, `environment`, `app`, `tag` med en `tagKey` eller `group` med en `cloudCostViewId`), en `period` (`this-month`, `last-month`, `last-week`, `last-30-days`) eller en `startDate` og en `endDate`, og eventuelt `cloudAccountIds`, `currency`, `basis` og `compareWithPrevious`. Svaret er periodens total og hver andel med perioden før ved siden af, eller med `"format": "csv"` den CSV, som **Download CSV** giver.
- `POST /api/cloud-cost/export` med en `period` eller en `startDate` og en `endDate` svarer med FOCUS-filen.

Begge læser, som nøglen må læse omkostningerne. Fra [CLI'en](/docs/cli/command-reference):

```bash
oneuptime cloud-cost breakdown --by group --view <view-id> --period last-month
oneuptime cloud-cost export --period last-month --file focus.csv
```

### På et dashboard

Widgetten **Cloudomkostning** sætter en total, en opdeling eller en tendens for forbruget ved siden af de tjenester, der bruger pengene. Se [Dashboard-widgets](/docs/dashboards/widgets#cloudomkostninger).

## Det, du ser i OneUptime

- **Clouds oversigt.** **Cloud → Oversigt** viser månedens forbrug over for sidste måneds på samme dag, de dyreste tjenester og de største måder at bruge mindre på, ved siden af det, der kræver opmærksomhed.
- **Hver dags forbrug.** **Cloud → Forbrug → Omkostninger** tegner hver af de sidste 30 dage og markerer de dage, der kostede langt mere end normalt, viser de dage og opdeler en periode efter tjeneste, region, konto, ressource, miljø i app-platforme, app eller tag, faktureret, amortiseret eller netto. De konti, hvis omkostninger ikke læses, vises nedenunder, hver med årsagen.
- **Hver forpligtelse.** **Cloud → Forbrug → Forpligtelser** viser hver med, hvornår den udløber, og hvor meget af den der bruges, dem, der snart udløber, med hvad der skal fornyes, og hvad der skal købes.
- **Rapporter.** **Cloud → Forbrug → Rapporter** viser hver planlagt rapport med det, den dækker, hvornår den sendes næste gang, og hvordan den seneste udsendelse gik.
- **En kontos omkostninger.** En kontos **Omkostninger** viser det samme for kontoen alene, med dens forpligtelser og dens måder at bruge mindre på.
- **Påkrævede tags.** **Cloud → Forbrug → Tags** viser, hvor meget af forbruget og ressourcerne der har dine påkrævede tags, og en kontos **Tags** viser det samme for kontoen alene.
- **En ressources omkostning.** En ressources side viser, hvad den har kostet i denne måned og de sidste 30 dage, når dens cloud fakturerer den ved navn, med dens måder at bruge mindre på og dens størrelsestilpasning.
- **Hvert budget.** **Cloud → Forbrug → Budgetter** viser hvert budget med, hvad det tæller, dets periode og perioden indtil nu, og hvert åbner sin side.
- **De kommende måneder.** **Cloud → Forbrug → Prognose** tegner de måneder, en prognose blev lavet ud fra, denne måned på vej og de næste 12, med hvordan den blev lavet.
- **Hvad der blev sparet.** **Cloud → Forbrug → Besparelser** åbner med, hvad de foretagne ændringer har sparet denne måned ifølge regningen, de ændringer, der venter på godkendelse, og de foretagne, samt de timer, tidsplaner har stoppet ressourcer.

## Fejlfinding

:::details En konto siger Kræver tilladelse
Forbindelsen må endnu ikke læse kontoens omkostninger. Kør dens opsætningskommando igen fra **Cloud → Forbind**: Den tilføjer det, læsningen af omkostninger kræver. På Google Cloud skal du også give tjenestekontoen **BigQuery Data Viewer** på eksportens datasæt.
:::

:::details En konto siger Ikke sat op
Dens cloud har endnu ingen omkostninger at give. På AWS skal du slå Cost Explorer til; på Google Cloud skal du angive eksportens tabel under **Tabel for faktureringseksport**. De første beløb kommer med den næste læsning, inden for 12 timer.
:::

:::details En konto siger I kø
Dens omkostninger venter på deres tur: Azure Cost Management begrænser, hvor hurtigt en tenants omkostninger læses. Kontoen siger, hvornår de læses, ved forbindelsens første læsning fra da af, og der er intet at gøre. En konto, der allerede har beløb, beholder dem imens. Et stort abonnement læses nogle få dage ad gangen over nogle få læsninger, der hver fortsætter, hvor den forrige slap.
:::

:::details Omkostninger pr. ressource siger Ikke sat op
Data på ressourceniveau er ikke slået til for kontoen. Slå det til med daglig granularitet i Cost Management-præferencerne i AWS-konsollen Billing and Cost Management, for en organisations medlemmer fra dens administrationskonto. AWS forbereder det inden for 48 timer, og næste dags læsning tager det med.
:::

:::details Forpligtelserne siger Kræver tilladelse
Forbindelsen må endnu ikke læse kontoens Savings Plans og reservationer. Kør dens opsætningskommando igen fra **Cloud → Forbind**: den tilføjer de handlinger, de læses med. På Azure tildeler en global administrator med forhøjet adgang **Reservations Reader** og **Savings plan Reader**: se [Microsoft Azure](#microsoft-azure).
:::

:::details Amortiseret og netto viser det samme som faktureret
Omkostninger, der blev læst, før de tre blev gemt, viser deres fakturerede beløb på hvert grundlag indtil forbindelsens næste læsning af omkostninger, som læser dem igen så langt tilbage som dens første. På Azure er netto altid de amortiserede omkostninger.
:::

:::details En forpligtelse udløber, og der kom ingen advarsel
En forpligtelse, der fornyer sig selv, eller hvis fornyelse står i kø til at starte, når den udløber, opretter ingen, og det gør en forpligtelse i et projekt, hvis forpligtelsesadvarsler er slået fra under **Cloud → Indstillinger → Omkostningsindstillinger**, heller ikke. En advarsel kræver også, at projektet har en advarselsalvor.
:::

:::details Beløbene udelader en konto
Beløbene er i den valuta, der tæller flest af dine konti: se [Konti i flere valutaer](#konti-i-flere-valutaer). En konto, der ikke kan tælles med i den, vises nedenunder med sin valuta: for beløb i amerikanske dollars en konto faktureret i en anden valuta, hvis cloud ikke giver amerikanske dollars ved siden af.
:::

:::details Omkostninger i amerikanske dollars afviger fra fakturaen
De er din clouds egen omregning af hver omkostning, til dens kurser, ikke din fakturas vekselkurs. En kontos egen side viser dens omkostninger som faktureret.
:::

:::details En besparelse har ingen Anvend
OneUptime foretager kun ændringer i ét trin: En forpligtelse eller en anbefaling, der ændrer mere end én ting, gennemføres i din clouds konsol. Anvend åbner en dialog, der siger, hvorfor den ikke kan gennemføres herfra, når kontoens forbindelse ikke tillader det: Slå dens **Besparelseshandlinger** til, og kør dens opsætningskommando igen.
:::

:::details En tidsplan lader en ressource køre
**Se ressourcer** siger hvorfor: Den er produktion, intet siger, at den ikke er produktion, kun dens etiketter siger det, eller dens kontos forbindelse tillader ikke besparelseshandlinger. Mærk den i din cloud, for eksempel `environment` = `dev`, eller markér dens konto som **Ikke-produktion**.
:::

:::details En regel foreslår en ændring, den tidligere foretog uden at spørge
Dens kort siger hvorfor. En regel foretager kun en ændring uden at spørge på en ressource, som dens mærker eller dens konto siger ikke er produktion: En, som kun dens etiketter kalder ikke-produktion, foreslås i stedet for dens ejere. Mærk den i din cloud, for eksempel `environment` = `dev`, eller markér dens konto som **Ikke-produktion**.
:::

:::details En prognose har intet sandsynligt interval
Den blev lavet ud fra færre end 3 hele måneder med omkostninger, så hver kommende måned fører den seneste hele uges tempo videre, og der angives intet interval. Intervallet kommer, så snart den tredje hele måned er læst. En forbindelses første læsning går tilbage til starten af forrige måned før den sidste.
:::

:::details Nogen fik besked om et budget, men der kom ingen advarsel
Under 100 % giver et budget, der nævner personer eller teams, der skal underrettes, dem besked og opretter ingen advarsel, så ingen tilkaldes. Fra 100 % opretter det en advarsel, og dets vagtpolitikker tilkaldes. Et budget uden nogen at give besked opretter en advarsel ved hver andel.
:::

:::details Denne måned er lavere end i din clouds konsol
Din cloud rapporterer den sidste dag eller to for sent, og fakturerede og amortiserede beløb er før kreditter og refusioner. De næste læsninger indhenter det. Sammenlign med det grundlag, din clouds konsol viser: AWS åbner med ublandede omkostninger, som er faktureret.
:::

## Næste trin

:::cards
- [Fordeling af cloudomkostninger](/docs/telemetry/cloud-cost-allocation): Fordel udgifterne på teams, produkter og omkostningssteder.
- [Forbind en cloudkonto](/docs/telemetry/cloud-accounts): Forbind en anden konto, eller kør dens kommando igen.
- [Cloud-ressourcer](/docs/telemetry/cloud-resources): Hver ressources metrikker, fra din egen collector.
- [Kubernetes-omkostningsobservability](/docs/telemetry/kubernetes-cost): Hvad hver Kubernetes-workload koster.
:::
