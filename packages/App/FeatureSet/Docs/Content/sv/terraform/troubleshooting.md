# Felsökning

Slå upp meddelandet som Terraform skrev ut, eller det du såg hända, i tabellen nedan: varje rad leder till lösningen. Avsnitten efter tabellen förklarar varje fel, grupperade efter var de kommer ifrån.

:::cards
- [Hitta ditt fel](#hitta-ditt-fel): Varje meddelande och symtom på den här sidan, med lösningen.
- [API-nycklar, behörigheter och abonnemang](#api-nycklar-behörigheter-och-abonnemang): När OneUptime avvisar providerns nyckel.
- [Planer som inte stabiliseras](#planer-som-inte-stabiliseras): Ändringar som kommer tillbaka, och resurser som lämnar state.
- [Ansluta till ett självhostat OneUptime](#ansluta-till-ett-självhostat-oneuptime): Adressen, certifikat och proxyservrar.
:::

## Hitta ditt fel

| Meddelande eller symtom | Vad du gör |
| --- | --- |
| `Missing API Key` | Ge providern dess nyckel: se [`Missing API Key` eller `Invalid API Key`](#missing-api-key-eller-invalid-api-key) |
| `Invalid API Key` | Kontrollera nyckeln, eller återställ den för att få en ny: se [`Missing API Key` eller `Invalid API Key`](#missing-api-key-eller-invalid-api-key) |
| `ProjectId required` | Använd en API-nyckel för projektet, inte en huvudnyckel: se [`ProjectId required`](#projectid-required) |
| `You do not have permission to create monitors` | Ge nyckeln den behörighet som meddelandet nämner: se [Nyckeln saknar en behörighet](#nyckeln-saknar-en-behörighet) |
| `API keys need the Growth plan` | Flytta tillbaka projektet till abonnemanget Growth: se [Betalning krävs](#betalning-krävs) |
| `402` för en resurs eller en inställning | Uppgradera abonnemanget, eller låt inställningen stå kvar på standardvärdet: se [Betalning krävs](#betalning-krävs) |
| `This project has been blocked` | Be en huvudadministratör att häva blockeringen av projektet: se [Ett blockerat projekt](#ett-blockerat-projekt) |
| `references records that are not in this project` | Använd ID:t för en post i ditt eget projekt: se [ID:n från ett annat projekt](#idn-från-ett-annat-projekt) |
| `Not Found` eller `Ambiguous Match` från en datakälla | Rätta uppslagningens argument: se [Uppslagningar som hittar ingen eller flera](#uppslagningar-som-hittar-ingen-eller-flera) |
| `and the project requires unique names` | Ge den ett namn som ingen annan av samma slag har, byt namn på den andra först, eller importera posten som har det: se [Namn som en annan post redan har](#namn-som-en-annan-post-redan-har) |
| `There is already a team called` (en etikett, en jourpolicy, ett jourschema) | Ge den ett namn som ingen annan av samma slag har, eller byt först namn på den andra: se [Namn som en annan post redan har](#namn-som-en-annan-post-redan-har) |
| `with the same name already exists` | Ge den ett namn som ingen annan av samma slag har, eller importera posten som har det: se [Namn som en annan post redan har](#namn-som-en-annan-post-redan-har) |
| `already exists` för en domän eller ett värdnamn | Ge den ett värde som ingen annan post har, eller importera posten som har det: se [Domäner och identifierare som en annan post redan har](#domäner-och-identifierare-som-en-annan-post-redan-har) |
| `Cannot import non-existent remote object` | Kontrollera ID:t och nyckelns behörigheter: se [Importera resurser](/docs/terraform/importing-resources#felsökning) |
| `Provider produced inconsistent result after apply` | Uppgradera providern, eller skriv värdet så som OneUptime sparar det: se [Inkonsekvent resultat efter apply](#inkonsekvent-resultat-efter-apply) |
| En plan skapar en resurs som du inte har lagt till | Nyckeln kan inte längre läsa den, och OneUptime svarade `404`: ge nyckeln dess läsåtkomst tillbaka, och importera sedan resursen med `terraform import`: se [En resurs lämnar state, och nästa apply skapar den igen](#en-resurs-lämnar-state-och-nästa-apply-skapar-den-igen) |
| En `priority` eller `order` ändras efter apply | Ge var och en ett nummer som ingen annan har: se [En prioritet eller ordning som flyttar sig](#en-prioritet-eller-ordning-som-flyttar-sig) |
| `Invalid Configuration for Read-Only Attribute` | Ta bort attributet från konfigurationen: se [Skrivskyddade attribut](#skrivskyddade-attribut) |
| `has been renamed to` | Byt namn på resurstypen, med ett `moved`-block: se [En resurstyp med nytt namn](#en-resurstyp-med-nytt-namn) |
| En monitor som skapats med Terraform visar aldrig sina kontroller | Uppgradera OneUptime: se [Monitorer från före steg-ID:n](#monitorer-från-före-steg-idn) |
| `must contain at least 1 elements` | Utelämna attributet i stället för att lämna det tomt: se [Tomma värden](#tomma-värden) |
| `Not an ID` | Hänvisa till posten i stället för att nämna den: se [Ett namn där ett ID ska stå](#ett-namn-där-ett-id-ska-stå) |
| JSON från instrumentpanelen i en `.tf`-fil | Skriv det som HCL: se [JSON från instrumentpanelen](#json-från-instrumentpanelen) |
| `no available releases match the given constraints` | Använd ett versionsintervall, inte en enda exakt version: se [En version som aldrig publicerades](#en-version-som-aldrig-publicerades) |
| `checksum list has unexpected SHA-256 hash` | Använd en annan version av providern: se [En version vars kontrollsummor inte stämmer](#en-version-vars-kontrollsummor-inte-stämmer) |
| `x509: certificate signed by unknown authority` | Lita på din certifikatutfärdare: se [Certifikat](#certifikat) |
| `invalid character '<' looking for beginning of value` | Låt `oneuptime_url` peka på själva ditt OneUptime: se [En webbsida i stället för API:et](#en-webbsida-i-stället-för-apiet) |
| `connection refused` eller `Client.Timeout exceeded` | Kontrollera adressen, nätverket och en eventuell proxy: se [Anslutningar som misslyckas](#anslutningar-som-misslyckas) |

## Så läser du ett fel

Ett fel nämner steget som misslyckades, och dess meddelande säger var det kommer ifrån:

```mermaid title="Var ett fel kommer ifrån"
flowchart TB
    T["Din konfiguration<br/>kontrolleras:<br/>Invalid Attribute Value"] --> P["Providern startar:<br/>Missing API Key"]
    P --> N["Begäran skickas:<br/>failed to execute request"]
    N --> O["OneUptime svarar:<br/>the OneUptime API<br/>returned status"]
```

- Ett fel som kommer före någon begäran, som `Invalid Attribute Value`, handlar om din konfiguration: providern kontrollerar den innan den pratar med OneUptime.
- `failed to execute request` betyder att begäran aldrig fick något svar: se [Ansluta till ett självhostat OneUptime](#ansluta-till-ett-självhostat-oneuptime).
- `the OneUptime API returned status` är OneUptimes svar: statusen och meddelandet efter den säger vad OneUptime avvisade.

Providern nämner vad den höll på med: `Unable to create monitor` och `Unable to update monitor` för en ändring, och `Unable to parse label response` när den läser en resurs. En läsning som OneUptime avvisar rapporteras med sammanfattningen `Parse Error`, men meddelandet efter den är OneUptimes svar, inte ett problem med tolkningen.

## API-nycklar, behörigheter och abonnemang

### `Missing API Key` eller `Invalid API Key`

`Missing API Key` stoppar providern innan den skickar någon begäran: varken `api_key` i provider-blocket eller miljövariabeln `ONEUPTIME_API_KEY` är angiven. Exportera variabeln i det skal där du kör Terraform, eller skicka nyckeln i en variabel märkt `sensitive`.

`Invalid API Key` är OneUptimes svar på en nyckel som det inte känner till: en som är felskriven, har gått ut eller har tagits bort, eller en från ett annat OneUptime än det som `oneuptime_url` pekar på. Jämför den med hur nyckeln slutar på dess sida under **Projektinställningar → Avancerad → API-nycklar**, eller återställ den där för att få en ny.

### `ProjectId required`

Providern behöver en API-nyckel för projektet som den hanterar: det är därifrån projektet kommer. Master-API-nyckeln i ett självhostat OneUptime hör inte till något projekt, så varje skapande med den misslyckas med `ProjectId required`. Skapa en API-nyckel för projektet, som i [Skapa en API-nyckel för projektet](/docs/terraform/quick-start#skapa-en-api-nyckel-till-projektet), och använd den i stället.

### Nyckeln saknar en behörighet

`You do not have permission to create monitors` och liknande meddelanden kommer med status `422`: nyckeln får inte göra det med det slaget av post. De nämner de behörigheter som skulle tillåta det. Öppna nyckelns sida under **Projektinställningar → Avancerad → API-nycklar** och ge den en av dem, eller **Projektadministratör**. En import kräver bara behörigheten att läsa.

### Betalning krävs

- **402 Payment Required på varje begäran** — `API keys need the Growth plan...`: på OneUptime Cloud ligger projektet under **Growth**, och ett projekts API-nycklar - även providerns - slutar fungera under den nivån. Varje anrop som providern gör avvisas, även `terraform plan`, tills projektet är tillbaka på Growth; då fungerar samma nyckel igen, utan att du behöver ändra något i din konfiguration. Uppgradera under **Projektinställningar → Fakturering och fakturor → Fakturering**, eller hantera projektet i instrumentpanelen så länge. Se [API-nycklar och SCIM under sin plan](/docs/api-reference/api-reference#api-nycklar-och-scim-under-sin-plan).
- **402 Payment Required** — du har nått en gräns i ditt OneUptime-abonnemang, eller så slår konfigurationen på en inställning som ditt abonnemang inte omfattar (en privat statussida, e-postrapporter, en offentlig instrumentpanel, en lista över tillåtna IP-adresser...), oavsett om `terraform apply` skapar resursen med den eller ändrar den senare. Terraform visar OneUptimes meddelande som det är. Uppgradera abonnemanget, eller skär ner konfigurationen.

Att sätta tillbaka en sådan inställning till standardvärdet, vilket slår av funktionen, fungerar på alla abonnemang, så en konfiguration som slår av betalda funktioner kan tillämpas efter att en provperiod har tagit slut eller abonnemanget har nedgraderats.

Detsamma gäller de resurser som ditt abonnemang säljer och som ett projekt behåller efter att det har nedgraderats - SSO-leverantörer, SCIM-anslutningar, API-nycklar, jourscheman, och regler och sammanfattningar för Slack och Microsoft Teams: under abonnemanget (medan projektet fortfarande är på Growth, som providerns egen API-nyckel behöver) kan de som projektet redan har fortfarande läsas (så `terraform plan` och `import` fungerar), tas bort (så det går att ta bort dem från konfigurationen, eller köra `terraform destroy`) och stängas av där de har ett attribut `is_enabled`. Att skapa dem, ändra dem eller slå på dem igen svarar fortfarande 402.

Andra resurser som ditt abonnemang säljer, som mallar, anpassade fält och monitorgrupper, kräver fortfarande abonnemanget för att läsas, så en plan som uppdaterar dem svarar 402; de kan ändå tas bort, till exempel med `terraform destroy -refresh=false`.

En API-nyckels behörigheter tas inte bort en i taget under Growth, eftersom det skulle ge nyckeln mer åtkomst att ta bort en blockerande behörighet: kör `terraform state rm` på behörighetsresurserna, förstör sedan nyckeln, så följer dess behörigheter med.

### Ett blockerat projekt

`This project has been blocked. Please contact your administrator.` kommer med status `403`: en huvudadministratör har blockerat projektet, och tills blockeringen hävs agerar ingen annan än en huvudadministratör i det, inte heller projektets API-nycklar.

## Poster och uppslagningar

### ID:n från ett annat projekt

Varje ID som en resurs nämner - en monitors etiketter, en statussidegrupps statussida, en nätverksenhets plats, en eskaleringsregels team - måste vara en post i projektet som din API-nyckel hör till. Ett ID för en post i ett annat projekt, ett ID som inte finns och ett ID för en post som nyckeln inte får läsa får alla samma svar, som nämner fältet och ID:t:

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

Det betyder oftast att ett ID har kopierats från ett annat projekts konfiguration eller state, eller att posten har tagits bort utanför Terraform. Referera till posten via dess resurs eller en datakälla i samma konfiguration (`oneuptime_label.critical.id`) i stället för ett bokstavligt ID, och tillämpa igen. En person som anges som användare måste vara medlem i projektet.

### Uppslagningar som hittar ingen eller flera

En datakälla hittar exakt en post, eller så stoppar den planen. `Not Found` säger att ingen post har det `id`, eller att ingen matchar argumenten som du har angett; `Ambiguous Match` säger att flera gör det. Rätta argumenten, ange fler av dem för att begränsa uppslagningen till en, eller slå upp posten via `id`. [Läs det som redan finns](/docs/terraform/complete-guide#läs-det-som-redan-finns) har reglerna.

### Namn som en annan post redan har

Team, etiketter, jourpolicyer och jourscheman har var sitt eget namn i ett projekt, oavsett stora och små bokstäver och mellanslag, och det har många andra slag också, till exempel allvarlighetsgrader för incidenter, monitorstatusar och statussidor. En begäran som skapar eller byter namn på en post till ett namn som en annan post av samma slag redan har får svaret `400`, till exempel `There is already an on-call policy called Primary in this project. Pick another name.` eller `Incident Severity with the same name already exists.` Poster som redan delade ett namn behåller det, och instrumentpanelens listor över team, etiketter, jourpolicyer och jourscheman märker dem.

Ett projekt som kräver unika namn, som ett nytt projekt gör, under **Projektinställningar → Grundläggande → Projekt → Unika namn**, håller monitorer, mallar, API-nycklar och de flesta andra slag som du namnger till samma regel: `Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.` Poster som delade ett namn innan projektet krävde det behåller det tills de byter namn: det kortet listar dem, och deras egna listor märker dem.

Terraform gör ändringarna i en apply sida vid sida, så ett skapande eller ett namnbyte till ett namn som en annan resurs lämnar i samma apply, genom ett namnbyte eller en borttagning, kan nekas medan den andra fortfarande har det. Providern frågar då igen i upp till 30 sekunder, så en kedja av namnbyten, till exempel A till B medan B blir C, går igenom i en apply, och det gör också en resurs som tar namnet från en resurs som applyn tar bort. Ett byte, A till B och B till A, eller en kedja av namnbyten som slutar där den började, går aldrig igenom, och inte heller ett namn som en post utanför konfigurationen har, till exempel en allvarlighetsgrad som OneUptime skapade med projektet: efter 30 sekunder misslyckas applyn med `The name was still taken after asking again for 30 seconds.` Ge resursen ett namn som ingen har, eller importera posten som har namnet med `terraform import`. När din API-nyckel får läsa den posten namnger felet den och ger raden att köra, till exempel `terraform import oneuptime_monitor.<name> <id>`: in i resursen som applyn höll på att skapa, eller in i en egen resurs när applyn bytte namn på en. Vid ett byte byter du namn på en av dem till ett namn som ingen har, tillämpar och gör sedan resten av ändringen.

En arkiverad post behåller sitt namn, och inget som en apply gör med posterna i drift frigör det. Ett skapande eller ett namnbyte till det namnet misslyckas direkt, och felet säger var du avarkiverar posten: avarkivera den, eller välj ett annat namn.

Med en äldre provider eller en äldre OneUptime får redan det första avslaget applyn att misslyckas: tillämpa igen, eller lägg till ett `depends_on` från resursen som tar namnet till den som lämnar det.

### Domäner och identifierare som en annan post redan har

Domänen för en statussida, en instrumentpanel eller ett formulär, en projektdomän och identifieraren för en värd eller ett Kubernetes-kluster hör också till en post var, oavsett skiftläge. Ett skapande eller en ändring till ett värde som en annan post redan har besvaras med `400`, till exempel `Status Page Domain with the same fullDomain already exists.`

Providern frågar igen i upp till 30 sekunder även här, så att flytta en domän från en resurs till en annan i en apply, som tar bort den ena och skapar den andra sida vid sida, går igenom i en apply. Ett byte av två värden går aldrig igenom, och inte heller ett värde som en post utanför konfigurationen har: efter 30 sekunder misslyckas applyn med `The value was still taken after asking again for 30 seconds.` Ge resursen ett värde som ingen har, eller importera posten som har värdet med `terraform import`. Vid ett byte ger du en av dem ett tillfälligt värde, tillämpar och gör sedan resten av ändringen.

Ett värde som bara en arkiverad post har, till exempel värdnamnet för en arkiverad värd, misslyckas direkt, och felet säger vad du ska göra: avarkivera den posten, eller välj ett annat värde.

## Planer som inte stabiliseras

### Inkonsekvent resultat efter apply

`Provider produced inconsistent result after apply` betyder att providern returnerade andra värden än den hade planerat. Äldre providers gjorde det med värden som servern räknar ut: standardvärden som servern lägger till i `monitor_steps`, tidsstämplar som servern skrev på ett annat sätt, inslagna värden som `probe_version`, och attribut som servern håller uppdaterade, som när en monitor för inkommande begäranden senast tog emot sitt heartbeat. De läste också ett decimaltal som null när API:et skickade det som text, så varje apply av en färgregel för statussidans staplar misslyckades på `uptime_percent_greater_than_or_equal_to`. Nuvarande providers hanterar allt detta: tidsstämplar jämförs som tidpunkter, listor med etiketter är mängder, tal läses tillbaka som du skrev dem, och ett attribut som du inte har angett behåller sitt planerade värde tills nästa uppdatering läser serverns.

OneUptime sparar också vissa värden med ett eget skrivsätt, till exempel en länk med ett `/` efter värdnamnet. Äldre providers tog även det för ett annat värde. En nuvarande provider behåller ett sådant värde i state så som din konfiguration skriver det, och planerar en ändring först när OneUptime har ett annat.

:::steps
1. Uppgradera providern: behåll `version = "{{TERRAFORM_PROVIDER_VERSION}}"` i providerkravet, och kör `terraform init -upgrade`.
2. Tillämpa igen. En resurs som den misslyckade apply-körningen lämnade märkt som tainted ersätts en gång, och planerna är tomma därefter. För att i stället behålla resursen som den är tar du först bort märkningen via dess adress: `terraform untaint oneuptime_status_page_history_chart_bar_color.operational`.
:::

Om du inte kan uppgradera än skriver du värdet så som OneUptime sparar det. Felet visar det efter `but now`:

| Resurs | Attribut | I stället för | Skriv |
| --- | --- | --- | --- |
| `oneuptime_openstack_cloud` | `auth_url` | `"https://keystone.example.com:5000/v3"` | `"https://keystone.example.com:5000"` |
| `oneuptime_vcenter` | `vcenter_url` | `"https://vcsa.example.com/ui"` | `"https://vcsa.example.com"` |
| `oneuptime_status_page_domain`, `oneuptime_dashboard_domain`, `oneuptime_form_domain` | `subdomain` | `"@"` | `""` |
| `oneuptime_status_page_header_link`, `oneuptime_status_page_footer_link` | `link` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_service` | `runbook_url`, `repository_url` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_status_page_subscriber` | `subscriber_email` | `"Jane@Example.com"` | `"jane@example.com"` |
| `oneuptime_status_page_subscriber` | `subscriber_phone` | `"0044 20 7946 0958"` | `"+442079460958"` |
| `oneuptime_service_ai_note` | `note` | `<<-EOT ... EOT` | `chomp(<<-EOT ... EOT)` |

Alla andra länkar och e-postadresser sparas på samma sätt.

Om en nuvarande provider fortfarande misslyckas på det här sättet, rapportera det på [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues), med providerversionen, resurstypen, det minsta `resource`-block som misslyckas, och hela felet. Felet nämner attributet vars värde ändrades, och det är det mest användbara att skicka.

### En resurs lämnar state, och nästa apply skapar den igen

En läsning via ID svarar `404` både för en post som inte finns och för en som API-nyckeln inte får läsa: API:et säger ingenting om en post som det inte visar dig. Terraform tolkar en `404` vid uppdatering som en resurs som har tagits bort utanför Terraform. Den tar bort resursen från state, och nästa `terraform apply` skapar den igen, bredvid den som fortfarande finns kvar.

Det händer när nyckeln som hanterar en resurs inte längre kan läsa den: dess läsbehörighet har begränsats till etiketter som resursen inte har, eller till de resurser som dess team äger, eller så tar en blockering bort resursen - eller så har resursens etiketter eller ägare ändrats.

**Innan du planerar:**

- Ge nyckeln, för varje resurstyp som den hanterar, en läsbehörighet som når varje resurs som den hanterar: med omfånget **Alla**, eller begränsad till etiketter som de resurserna har. En nyckels behörigheter att uppdatera och ta bort når bara det som den får läsa.
- Läs planen innan du tillämpar den: en resurs som är planerad att skapas och som du inte har lagt till är en som nyckeln inte längre kan läsa.

**När state redan har tappat en resurs:** ge nyckeln dess läsåtkomst tillbaka, och [importera](/docs/terraform/importing-resources) sedan resursen i stället för att tillämpa, så att Terraform tar över den som finns i stället för att skapa en till. Om en kopia redan har skapats tar du bort den som du inte vill ha.

### En prioritet eller ordning som flyttar sig

Varje lista som du sorterar i instrumentpanelen behåller det nummer som varje resurs får: monitorstatusar (`priority`), tillstånd och allvarlighetsgrader för incidenter och larm, anpassade fält, loggpipelines och släppfilter (`sort_order`), grupper och resurser på statussidor, eskaleringsregler, lager i scheman och resten. Ett nummer som anges placerar den resursen och flyttar ingen annan, så en konfiguration som numrerar en hel lista, som `order = index(local.severities, each.key) + 1` över en `for_each` av `local.severities`, tillämpas precis som den är skriven, i vilken ordning providerns skrivningar än kommer fram, och nästa plan är tom.

- Ge varje resurs ett eget nummer: två med samma nummer behåller det båda, sida vid sida, i en ordning som du inte väljer.
- En resurs som skapas utan nummer hamnar sist i sin lista. Ett nytt tillstånd för incidenter eller larm hamnar i stället precis ovanför det lösta tillståndet, och en ny monitorstatus precis ovanför offline-statusen.
- Att ta bort en resurs lämnar en lucka i numren, vilket inte ändrar något: en lista går efter sina nummer, inte efter räkning.
- Att dra en resurs i OneUptimes instrumentpanel numrerar om hela dess lista från toppen, och nästa plan visar det som ändringar. Ordna de resurser som Terraform hanterar i Terraform.
- De inbyggda tillstånden behåller sin ordning: en ändring som skulle ge två av dem samma nummer eller rubba deras ordning nekas, med skälet. När en apply flyttar inbyggda tillstånd förbi varandras gamla nummer kan en av dess skrivningar komma fram först och möta det nekandet; kör apply igen så blir den klar.

### Skrivskyddade attribut

`Invalid Configuration for Read-Only Attribute` stoppar planen när en konfiguration anger ett attribut som bara OneUptime skriver. Vem som skapade en post, och vem som arkiverade, löste eller kvitterade den, registreras utifrån begäran: personen som är inloggad, och ingen för en begäran med en API-nyckel, och det är så Terraform loggar in. Så `created_by_user_id`, och alla andra attribut som slutar på `_by_user_id`, kan läsas från en resurs eller en datakälla, men inte anges. Detsamma gäller `archived_at`: att ange `is_archived` registrerar när resursen arkiverades, och att tillämpa det igen oförändrat behåller den tidpunkten. Ta bort attributet från resursblocket; ingenting annat i resursen ändras.

### En resurstyp med nytt namn

`has been renamed to` varnar för att en resurstyp har fått ett nytt namn. Resurstyper håller nu ihop ord som IoT och vCenter: `oneuptime_iot_fleet` och `oneuptime_vcenter`, där äldre providers delade dem (`oneuptime_io_t_fleet`, `oneuptime_v_center`). De gamla namnen fungerar fortfarande som föråldrade alias. För att byta utan att ersätta något byter du namn på resursen i din konfiguration och talar om för Terraform att den har flyttats:

```hcl
resource "oneuptime_iot_fleet" "factory" {
  name = "Factory floor"
}

moved {
  from = oneuptime_io_t_fleet.factory
  to   = oneuptime_iot_fleet.factory
}
```

`terraform plan` visar då flytten och ingen annan ändring. Att flytta mellan resurstyper kräver Terraform 1.8 eller senare, eller OpenTofu 1.12 eller senare; på en äldre version behåller du det gamla namnet, som fortsätter att fungera. Datakällor har fått nya namn på samma sätt: ändra namnet, och ingenting annat.

### Monitorer från före steg-ID:n

ID:na i en monitors steg - för varje steg, kriterium, och varje incident- och larmmall - är serverns att ge. Äldre OneUptime-versioner gav bara kriterier ID:n, och en ny uppsättning vid varje skrivning, så en monitor som skrevs via API:et, som varje monitor som providern skapade, sparades med ett steg utan ID. Dess sonder kontrollerade den fortfarande och dess status ändrades fortfarande, men monitorns sida hittade inte dess kontroller, dess incidenter kunde inte lösa sig själva, och varje `terraform apply` som ändrade `monitor_steps` slet loss öppna incidenter från deras kriterier.

Nuvarande OneUptime ger var och en av dem ett ID när de skapas, behåller dem vid varje apply, och fyller i de saknade på befintliga monitorer när det uppgraderas. Ingenting ändras i din konfiguration: det finns fortfarande inga ID:n att skriva. En incident som det gamla beteendet lämnade öppen stängs vid monitorns nästa återhämtning, så länge kriteriet som öppnade den fortfarande finns; en incident vars kriterium en tidigare apply ersatte måste lösas en gång för hand.

## Konfiguration som providern avvisar

### Tomma värden

Providern avvisar en tom lista, en tom map eller en tom text i `monitor_steps` och dess delar, som `monitor_steps = []`, `request_headers = {}` eller `request_body = ""`:

```text
Attribute monitor_steps list must contain at least 1 elements, got: 0
```

Utelämna i stället attributet: ett attribut som inte finns där är inte angivet. [Monitorsteg](/docs/terraform/monitor-steps) listar vad varje del tar emot.

### Ett namn där ett ID ska stå

Ett attribut som innehåller ID:t för en annan post, som `team_id` eller en monitors `labels`, tar den postens ID: ett UUID. Ett namn eller en slug där stoppar planen:

```text
"sre" is not the ID of a oneuptime_team: OneUptime IDs are UUIDs, such as 550e8400-e29b-41d4-a716-446655440000. Refer to the resource instead (oneuptime_team.<name>.id), or read the ID with the oneuptime_team data source.
```

Hänvisa till postens resurs, som i `team_id = oneuptime_team.sre.id`, eller läs posten med en [datakälla](/docs/terraform/complete-guide#läs-det-som-redan-finns). Anger attributet en person, ange då personens e-postadress i attributet bredvid, som `user_email`.

### JSON från instrumentpanelen

Den JSON som instrumentpanelen och API:et visar för en resurs är det som API:et skickar, inte Terraform-konfiguration: attributnamn är snake_case i Terraform, värden skrivs på ett annat sätt, och många fält tillhör servern. Inklistrat i en `.tf`-fil fungerar det inte.

- För att ta över resursen [importerar du den](/docs/terraform/importing-resources): instrumentpanelens sida **Terraform** skriver konfigurationen åt dig.
- För att skriva en ny börjar du från [Exempel](/docs/terraform/examples).
- För en monitors steg skriver du det typade attributet `monitor_steps` som [Monitorsteg](/docs/terraform/monitor-steps) beskriver: ta bort `{_type, value}`-omslagen, skriv camelCase-nycklarna i snake_case, och utelämna varje `id`.

## Versioner och registret

### En version som aldrig publicerades

`no available releases match the given constraints` betyder att ingen publicerad version passar versionsbegränsningen. Inte varje OneUptime-release publicerar en provider: en release vars provider inte ändrades publicerar ingen, så en begränsning som nämner en enda exakt version kan nämna en version som inte finns. Använd ett intervall i stället:

```hcl
terraform {
  required_providers {
    oneuptime = {
      source  = "oneuptime/oneuptime"
      version = "{{TERRAFORM_PROVIDER_VERSION}}"
    }
  }
}
```

På ett självhostat OneUptime låter du intervallet sluta vid ditt OneUptimes version, som [Självhostad konfiguration](/docs/terraform/self-hosted#välj-providerversion) visar. [Användning av register](/docs/terraform/registry#hur-versioner-numreras) förklarar hur versioner numreras.

### En version vars kontrollsummor inte stämmer

`checksum list has unexpected SHA-256 hash` betyder att filerna som releasen levererar för den versionen inte är de som registret läste när versionen publicerades. Registret behåller de kontrollsummor det läste då, och `init` kontrollerar varje nedladdning mot dem. Filerna för 14.3.0, 16.0.0, 17.0.0, 17.1.0 och 17.2.0, och för några äldre versioner från 11.x till 14.0.x, byggdes och laddades upp en andra gång efter att registren hade läst dem, så `init` avvisar de versionerna på alla plattformar, under både Terraform och OpenTofu. En låsfil tar sig inte förbi det: `init` jämför registrets kontrollsumma med releasens innan den läser låsfilen.

Använd en annan version: 17.3.0 eller nyare, eller 15.0.0. Ett intervall som tillåter en nyare version tar den med `terraform init -upgrade`. När en sådan version publiceras igen är det som nästa patchversion, till exempel 17.2.1 för 17.2.0, med samma provider i, och ett intervall som tillåter den patchen tar den.

För att kontrollera en version innan du använder den, se [Kontrollera en versions kontrollsummor](/docs/terraform/registry#kontrollera-en-versions-kontrollsummor).

## Ansluta till ett självhostat OneUptime

### Certifikat

`x509: certificate signed by unknown authority` betyder att maskinen som kör Terraform inte litar på certifikatet som ditt OneUptime visar, oftast ett från en privat certifikatutfärdare. Providern kontrollerar det mot maskinens förtroendearkiv. Lägg till din certifikatutfärdare där, på varje maskin och CI-runner som kör Terraform: se [TLS och certifikat](/docs/terraform/self-hosted#tls-och-certifikat). Det finns ingen inställning för att hoppa över kontrollen.

### En webbsida i stället för API:et

`invalid character '<' looking for beginning of value` betyder att en webbsida svarade där providern väntade sig API:et: `oneuptime_url` har en sökväg efter värden, som `/dashboard`, eller så svarade en proxy framför OneUptime i stället. Sätt `oneuptime_url` till bara ditt OneUptimes adress, som `https://oneuptime.example.com`: providern lägger själv till `/api`.

### Anslutningar som misslyckas

`failed to execute request` med `connection refused`, `no such host` eller `Client.Timeout exceeded` betyder att inget svar kom tillbaka. Kontrollera att adressen och porten är rätt och går att nå från där Terraform körs, och ange `HTTPS_PROXY` om maskinen når internet via en proxy. Providern väntar upp till 60 sekunder på varje svar. Den försöker med en läsning eller en borttagning upp till tre gånger när inget svar kommer, eller när svaret är `429`, `502`, `503` eller `504`, men aldrig med ett skapande eller en ändring: när ett skapande misslyckas på det här sättet tittar du i instrumentpanelen innan du tillämpar igen, ifall det ändå blev gjort.

## Få mer information

Providern skriver sina varningar till Terraforms logg. Kör kommandot med `TF_LOG_PROVIDER=WARN` för att se dem, och med `TF_LOG_PATH` för att spara dem i en fil:

```bash
TF_LOG_PROVIDER=WARN TF_LOG_PATH=terraform.log terraform plan
```

`OneUptime rejected a column in the select; dropping it and retrying` nämner en kolumn som OneUptime inte ville skicka till providerns nyckel, oftast för att en behörighet saknas. Det attributet förblir tomt i state, så det kan visas som en ändring i varje plan.

## Sitter du fortfarande fast?

Öppna ett ärende på [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues) med providerversionen (`terraform version` visar den efter `init`), resursblocket och hela felet. Providern genereras från OneUptimes kod, så ärenden om den hålls i huvudrepot.

## Nästa steg

:::cards
- [Importera resurser](/docs/terraform/importing-resources): Ta över det du har skapat i instrumentpanelen, och åtgärda importfel.
- [Självhostad konfiguration](/docs/terraform/self-hosted): Adressen, versionen och certifikaten för ditt eget OneUptime.
- [Komplett guide](/docs/terraform/complete-guide): Autentisering, datakällor, state och uppgraderingar.
- [Monitorsteg](/docs/terraform/monitor-steps): Varje attribut i en monitors kontroller.
:::
