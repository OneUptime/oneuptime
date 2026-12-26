# Trafic réseau (NetFlow, IPFIX et sFlow)

Les routeurs, pare-feu et commutateurs peuvent décrire le trafic qui les traverse sous forme d'**enregistrements de flux** : qui a parlé à qui, avec quel protocole et quels ports, par quelles interfaces, et combien d'octets. Dirigez cet export vers une sonde OneUptime et les pages **Trafic** montrent où va votre trafic : les adresses, conversations, applications et interfaces les plus actives, sur n'importe quelle plage de temps.

Une page Trafic existe à trois endroits :

- **Réseau** -> **Trafic** : tout le réseau, les flux de chaque appareil sur une seule page, et chaque adresse qui envoie des flux sans être encore un appareil.
- La page **Trafic** d'un site : les appareils de ce site.
- L'onglet **Trafic** d'un appareil : cet appareil seul, avec ses interfaces. Les captures de paquets lancées sur la sonde de l'appareil sont listées sous les flux, pour quand vous avez besoin des paquets eux-mêmes.

Un parc Cisco Meraki peut aussi être lu sans rien exporter : connectez le tableau de bord Meraki, et les pages Trafic montrent les uplinks, les applications et les clients de ses appliances tels que Meraki les rapporte. Voir [Cisco Meraki sans NetFlow](#cisco-meraki-sans-netflow).

## Ce que montre la page Trafic

- Quatre chiffres pour la plage : **Trafic** (octets), le débit **Moyenne** et **Pic**, et **Flux** (combien d'enregistrements de flux les appareils ont envoyés).
- **Trafic au fil du temps**, en bits par seconde. Faites glisser sur le graphique pour zoomer sur une portion ; double-cliquez dessus, ou utilisez **Réinitialiser le zoom**, pour revenir.
- **Principales sources** et **Principales destinations** : les dix adresses qui ont le plus envoyé et le plus reçu.
- **Principales applications** : le trafic par protocole et port de service, nommé d'après le service habituellement sur ce port (HTTPS est le port TCP 443).
- **Principales interfaces** sur la page d'un appareil : ce qui est entré et sorti par chaque interface, avec son nom et son débit issus du parcours SNMP de l'appareil. **Principaux appareils** sur la page d'un site et sur celle du réseau.
- **Principales conversations** : les dix paires d'adresses les plus actives, dessinées en diagramme des émetteurs vers les destinataires, ou en liste.

Cliquez sur une ligne - une adresse, une application, une interface, un appareil, une bande du diagramme - et toute la page se restreint à ce trafic. Une puce au-dessus de la page indique à quoi elle est restreinte ; cliquez sur son x pour l'élargir à nouveau. **Rechercher un nom ou une adresse IP** restreint la page au trafic vers ou depuis une adresse : saisissez l'adresse, ou une partie de son nom, et choisissez-la si plusieurs correspondent. La plage de temps et les filtres sont conservés dans l'adresse de la page, donc un lien ouvre exactement la même vue.

Une adresse que OneUptime connaît est affichée par son nom, l'adresse à côté. Voir [Des noms à la place des adresses](#des-noms-à-la-place-des-adresses).

## Comment les flux arrivent ici

Chaque sonde exécute un collecteur de flux. Il écoute sur trois ports UDP, et chaque port lit chaque format :

| Port     | Habituellement utilisé pour |
| -------- | --------------------------- |
| UDP 2055 | NetFlow v5, NetFlow v9      |
| UDP 4739 | IPFIX                       |
| UDP 6343 | sFlow v5                    |

La sonde décode les enregistrements, remultiplie les comptes échantillonnés par le taux d'échantillonnage, additionne les enregistrements d'une même conversation toutes les quelques secondes et les envoie à OneUptime. Chaque enregistrement est associé à un appareil par l'adresse depuis laquelle son appareil l'envoie - pour sFlow, l'adresse de l'agent dans le datagramme :

1. un appareil que la sonde interroge et dont le nom d'hôte est cette adresse (ou se résout en elle), ou qui la liste sous **Autres adresses** sur sa page **Paramètres** ;
2. sur votre propre sonde (personnalisée), n'importe quel appareil du projet ayant cette adresse comme nom d'hôte ou parmi ses autres adresses (si des sites numérotent leurs réseaux de la même façon, seulement un appareil d'un site où la sonde interroge des appareils ou dont elle est la sonde par défaut) ;
3. sinon, sur votre propre sonde, les flux sont conservés pour la page Trafic du réseau, sous **Émetteurs de flux**, jusqu'à ce que vous indiquiez à quel appareil ils appartiennent. Une sonde globale les ignore.

Les flux sont conservés 30 jours, et une page affiche au plus 31 jours.

## Mise en place

1. **Utilisez une sonde sur le réseau de l'appareil.** Les flux sont des datagrammes UDP envoyés par vos appareils : ils ont besoin d'une [sonde personnalisée](/docs/probe/custom-probe) qu'ils peuvent atteindre. Une sonde globale sur l'internet public ne les recevra pas.
2. **Laissez les datagrammes atteindre la sonde.** Autorisez UDP 2055, 4739 et 6343 des appareils vers la sonde. Une sonde dans Docker lancée avec le réseau de l'hôte (`--network host`), comme le montre la page de la sonde personnalisée, les reçoit telle quelle ; sans le réseau de l'hôte, publiez les ports avec `-p 2055:2055/udp -p 4739:4739/udp -p 6343:6343/udp`.
3. **Activez l'export de flux sur l'appareil** et envoyez-le à l'adresse IP de la sonde. Les commandes pour les appareils courants sont ci-dessous. L'onglet **Trafic** de l'appareil montre les mêmes étapes avec les ports de la sonde jusqu'à l'arrivée du premier flux.
4. **Vérifiez l'adresse de l'appareil.** Les enregistrements sont associés par l'adresse depuis laquelle l'appareil envoie. S'il envoie depuis une loopback ou une interface de gestion qui n'est pas son nom d'hôte, ajoutez cette adresse aux **Autres adresses** de l'appareil.

Le collecteur est activé par défaut. Ses paramètres sont des variables d'environnement de la sonde :

| Variable                            | Ce qu'elle fait                                                     | Défaut  |
| ----------------------------------- | ------------------------------------------------------------------- | ------- |
| PROBE_NETFLOW_RECEIVER_ENABLED      | Mettre à `false` pour désactiver le collecteur de flux              | true    |
| PROBE_NETFLOW_RECEIVER_PORT         | Le port NetFlow ; `0` arrête l'écoute sur ce port                   | 2055    |
| PROBE_IPFIX_RECEIVER_PORT           | Le port IPFIX ; `0` arrête l'écoute sur ce port                     | 4739    |
| PROBE_SFLOW_RECEIVER_PORT           | Le port sFlow ; `0` arrête l'écoute sur ce port                     | 6343    |
| PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE | Datagrammes acceptés par minute, tous appareils et ports confondus  | 6000    |

Sur `probe-1`, la sonde qu'un OneUptime auto-hébergé fait tourner avec Docker Compose, définissez les quatre premières dans `config.env` sous les noms `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT` et `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT`, puis exécutez `npm start`.

Ces 6 000 datagrammes par minute sont partagés par tous les appareils qui exportent vers la sonde. Une fois qu'ils sont épuisés, un appareil qui en a envoyé moins d'un dixième passe encore, jusqu'à autant de nouveau pour tous ces appareils. Avec des centaines d'appareils, augmentez `PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE` ou répartissez les appareils sur plusieurs sondes : les datagrammes au-delà de la limite sont rejetés, et le journal de la sonde dit combien, et quelle adresse en a envoyé le plus (voir [Dépannage](#dépannage)). Un parc Meraki n'a besoin d'aucun export : voir [Cisco Meraki sans NetFlow](#cisco-meraki-sans-netflow).

### Cisco IOS XE (Flexible NetFlow)

Exporte IPFIX vers UDP 4739. Ajoutez la dernière ligne à chaque interface dont vous voulez voir le trafic : mesurer le trafic à son entrée sur chaque interface compte chaque conversation une seule fois.

```text
flow exporter ONEUPTIME
 destination <probe-address>
 source Loopback0
 transport udp 4739
 export-protocol ipfix
 template data timeout 60
 option interface-table
 option sampler-table
!
flow monitor ONEUPTIME
 exporter ONEUPTIME
 cache timeout active 60
 record netflow ipv4 original-input
!
interface GigabitEthernet0/0/0
 ip flow monitor ONEUPTIME input
```

### Cisco IOS (NetFlow v9)

Exporte NetFlow v9 vers UDP 2055.

```text
ip flow-export version 9
ip flow-export destination <probe-address> 2055
ip flow-export source Loopback0
ip flow-export template timeout-rate 1
ip flow-cache timeout active 1
!
interface GigabitEthernet0/0
 ip flow ingress
```

### Arista EOS (sFlow)

Exporte sFlow vers UDP 6343. sFlow échantillonne un paquet sur N (16384 ici), et les pages Trafic remultiplient les échantillons : les chiffres sont donc des estimations.

```text
sflow sample 16384
sflow destination <probe-address> 6343
sflow source-interface Loopback0
sflow run
```

### Cisco Meraki MX et Z

Les appliances MX et les passerelles de télétravail de la série Z exportent NetFlow v9 depuis le tableau de bord Meraki :

1. Ouvrez **Network-wide** > **General** et trouvez **Reporting**.
2. Réglez **NetFlow traffic reporting** sur **Enabled: send NetFlow traffic statistics**.
3. Saisissez l'adresse IP de la sonde comme **NetFlow collector IP** et `2055` comme **NetFlow collector port**, puis enregistrez.

Un MX ou un Z ne voit que le trafic qui le traverse. Le trafic qu'un commutateur garde au sein d'un VLAN ne l'atteint jamais : il n'est donc pas dans l'export.

Pour lire chaque site sans configurer chaque MX, connectez plutôt le tableau de bord Meraki : voir [Cisco Meraki sans NetFlow](#cisco-meraki-sans-netflow). Son trafic n'a pas de conversations, les deux se complètent donc bien.

### Juniper (J-Flow en ligne)

Exporte IPFIX vers UDP 4739 depuis les routeurs MX ; utilisez le FPC qui porte les interfaces que vous échantillonnez.

```text
set services flow-monitoring version-ipfix template ONEUPTIME ipv4-template
set services flow-monitoring version-ipfix template ONEUPTIME flow-active-timeout 60
set services flow-monitoring version-ipfix template ONEUPTIME template-refresh-rate seconds 60
set chassis fpc 0 sampling-instance ONEUPTIME
set forwarding-options sampling instance ONEUPTIME input rate 1
set forwarding-options sampling instance ONEUPTIME family inet output flow-server <probe-address> port 4739
set forwarding-options sampling instance ONEUPTIME family inet output flow-server <probe-address> version-ipfix template ONEUPTIME
set forwarding-options sampling instance ONEUPTIME family inet output inline-jflow source-address <device-address>
set interfaces ge-0/0/0 unit 0 family inet sampling input
```

### Fortinet FortiGate

Exporte NetFlow v9 vers UDP 2055. Sur FortiOS 7.2 et versions ultérieures, le collecteur est une entrée sous `config collectors` dans `config system netflow`.

```text
config system netflow
    set collector-ip <probe-address>
    set collector-port 2055
    set template-tx-timeout 60
end
config system interface
    edit "port1"
        set netflow-sampler both
    next
end
```

### Palo Alto Networks

1. Sous **Device** > **Server Profiles** > **NetFlow**, ajoutez un profil avec l'adresse IP de la sonde et le port `2055`, et réglez l'**Active Timeout** sur 1 minute.
2. Sous **Network** > **Interfaces**, ouvrez chaque interface dont vous voulez voir le trafic et choisissez le profil comme **NetFlow Profile** dans l'onglet **Advanced**.
3. Validez (commit).

### MikroTik RouterOS 7

```text
/ip traffic-flow set enabled=yes interfaces=all active-flow-timeout=1m
/ip traffic-flow target add dst-address=<probe-address> port=2055 version=9
```

### pfSense et hôtes Linux

Sur pfSense, installez le paquet **softflowd** puis, sous **Services** > **softflowd**, choisissez les interfaces, saisissez l'adresse IP de la sonde et le port `2055`, et choisissez NetFlow version 9. Sur un hôte Linux, lancez softflowd sur l'interface dont vous voulez voir le trafic :

```bash
softflowd -i eth0 -n <probe-address>:2055 -v 9 -t maxlife=60
```

### Autres appareils

Envoyez NetFlow v5, NetFlow v9 ou IPFIX à l'adresse IP de la sonde sur UDP 2055 (ou 4739), ou sFlow v5 sur UDP 6343. Réglez le délai actif des flux de l'appareil sur 60 secondes et, pour NetFlow v9 et IPFIX, envoyez ses modèles toutes les 60 secondes. Les [guides des fabricants réseau](/docs/monitor/network-vendor-guides) couvrent Sophos et Extreme Networks.

## Cisco Meraki sans NetFlow

Un parc Meraki a une deuxième entrée, sans rien à configurer sur les appareils et sans sonde sur le chemin : OneUptime lit le trafic de l'organisation depuis l'API du tableau de bord Meraki. Elle convient aux centaines ou milliers de sites, où configurer NetFlow sur chaque MX est le plus difficile.

Dans **Réseau** -> **Trafic**, choisissez **Connecter Meraki** :

1. **Clé API.** Créez-en une dans le tableau de bord Meraki sous **Organization** > **API & Webhooks** > **API keys and access**. La clé d'un administrateur en lecture seule suffit. OneUptime la stocke chiffrée, ne l'affiche plus jamais et ne l'envoie qu'à l'API du tableau de bord Meraki de la région de la clé. Si vous vous connectez à Meraki ailleurs que sur dashboard.meraki.com, choisissez la **Région du tableau de bord** sous **Plus de champs** : le tableau de bord du Canada, de la Chine, de l'Inde ou le tableau de bord FedRAMP des États-Unis.
2. **Organisation.** La clé est testée à l'ouverture de l'étape : les organisations qu'elle peut lire sont listées et, pour celle que vous choisissez, la boîte de dialogue compte les réseaux et les appliances MX et Z qu'une lecture couvrira, avant que rien ne soit enregistré.

La première lecture commence dans la minute et rapporte la dernière journée. Ensuite, les pages Trafic ont un sélecteur **Flux** | **Meraki** dans leur en-tête. Une page s'ouvre sur Meraki quand Meraki a rapporté du trafic d'elle sur sa plage, et sur ses enregistrements de flux sinon. Dès que vous choisissez l'un des deux, les pages de ce type s'ouvrent dessus pour vous dans ce navigateur, et un lien vers une page garde le choix avec lequel il a été partagé.

| Sur la page | Ce que Meraki rapporte | À quelle fréquence c'est lu |
| --- | --- | --- |
| Les quatre chiffres, le graphique, **Principaux réseaux** et **Uplinks** | L'utilisation des uplinks de chaque appliance MX et Z (wan1, wan2, cellular), pour toute l'organisation en un seul appel | Toutes les 5 minutes par défaut, jusqu'à toutes les heures, par fenêtres de cinq minutes |
| **Principales applications** et **Principales destinations** | Les analyses de trafic de chaque réseau | Toutes les deux heures : Meraki les additionne sur deux heures ou plus |
| **Principaux clients** | Les clients de chaque réseau et ce qu'ils ont utilisé | Toutes les deux heures, avec les applications |
| **Uplinks WAN** | La perte et la latence des uplinks de chaque appliance MX, pour toute l'organisation en un appel | Avec l'utilisation des uplinks, par fenêtres de cinq minutes |

**Principaux réseaux**, **Principales applications** et **Principaux clients** listent les dix plus chargés. Quand il y en a plus, la liste indique combien sous ses lignes et les ouvre tous : cherchez-les par nom, triez-les par trafic dans les deux sens, entrant ou sortant, et parcourez-les page par page. Un clic sur un réseau, dans **Principaux réseaux** ou dans la liste complète, restreint la page à ce réseau et liste ses uplinks.

Le trafic d'une appliance appartient à son appareil dans OneUptime lorsque l'appareil a le numéro de série ou l'adresse MAC de l'appliance, ou lorsque la fiche Meraki de l'appliance lui a été associée : il apparaît alors aussi sur les pages Trafic de cet appareil et de son site, les jours déjà lus compris. Le trafic d'une appliance qui n'est pas un appareil dans OneUptime apparaît sur la page du réseau.

Un routeur ajouté à la main à son adresse WAN n'a rien de tout cela, aussi sa page Trafic indique-t-elle qu'il n'est associé à aucune appliance Meraki. Choisissez **Associer à une appliance Meraki**, choisissez l'appliance qui lui correspond, puis **Associer l'équipement** : les appliances au nom proche de l'appareil viennent en premier, et une appliance qui est déjà un autre appareil est listée mais ne peut pas être choisie. Le numéro de série de l'appliance est enregistré sur l'appareil, et son trafic des 31 derniers jours passe aussitôt à l'appareil, si bien que l'appareil, son site et la page du réseau montrent les mêmes chiffres pour elle. **Dissocier l'équipement**, au-dessus du trafic de l'appareil, annule l'association. L'association est réservée à qui peut modifier le numéro de série d'un appareil : les Propriétaires du projet et Administrateurs du projet, et les rôles qui peuvent modifier les équipements réseau.

**Uplinks WAN** place les uplinks de la page côte à côte sur sa plage : ce que chacun a transporté, sa part, son débit moyen et son pic, sa latence et sa perte de paquets, avec un graphique. Meraki mesure la perte et la latence vers une adresse sur internet : une ligne de secours qui ne transporte rien montre donc quand même son état. Un clic sur un uplink à cet endroit, ou sur une ligne de **Uplinks**, restreint toute la page à cet uplink : ses chiffres, son graphique et les réseaux qui l'utilisent, de sorte que `wan2` sur la page du réseau montre les sites qui tournent dessus. Les applications, destinations, clients et flux restent ceux de tout le réseau, car Meraki les compte par réseau.

Chaque lecture liste aussi les appareils de l'organisation. Un appareil Meraki qui est un équipement réseau dans OneUptime prend dans le tableau de bord ce que sa propre interrogation laisse vide : son numéro de série, son modèle, son firmware, son adresse MAC et le reste ([Attributs d'actif des équipements réseau](/docs/inventory/cmdb-sync#attributs-dactif-des-équipements-réseau)). La ligne de la connexion les compte, et la carte **Inventaire** de l'appareil indique, dans une ligne à part, quand Meraki a été lu.

Les mêmes lectures remplissent la carte du réseau, sans rien à activer. Un client d'un commutateur Meraki est dessiné sur le port où Meraki l'a vu pour la dernière fois, et un équipement d'ici qui ne répond qu'au ping est dessiné sur ce même port : voir [Les équipements seulement pingués et leur port de commutateur](/docs/monitor/network-device-monitor#les-équipements-seulement-pingués-et-leur-port-de-commutateur). Toutes les six heures, chaque réseau doté d'un MX ou d'un MS est aussi interrogé sur ses liens, à raison d'une requête par réseau, de sorte que le câble d'un commutateur vers son MX apparaît sans que personne ne le dessine. La ligne de la connexion indique combien de clients et d'équipements ont ainsi été placés, et combien d'appareils Meraki avec des clients filaires ne sont pas des équipements réseau ici : leurs clients restent sans attache tant que vous ne les ajoutez pas.

**Ajouter des équipements** les ajoute, ainsi que tous les autres appareils Meraki qui ne sont pas encore des équipements réseau ici. La ligne de la connexion indique combien il y en a, avec **Ajouter des équipements** à côté, et le menu de la ligne le propose aussi. Choisissez les types d'appareils à ajouter : le matériel réseau est coché, et les caméras sont ajoutées quand vous les cochez. Chaque appareil est ajouté à l'adresse de gestion que Meraki indique pour lui, sous son nom Meraki (suivi de son réseau quand un autre équipement porte déjà ce nom), avec son rôle, et avec les informations de Meraki déjà renseignées. Sous **Plus de champs**, chaque appareil va dans le site qui porte le nom de son réseau Meraki, le site du projet portant ce nom ou un nouveau, et il est interrogé par la sonde du projet quand celui-ci en a exactement une : choisissez une autre sonde, ou aucune.

Rien n'est ajouté deux fois : un appareil dont le numéro de série, l'adresse MAC ou l'adresse appartient déjà à un autre équipement réseau ici est laissé de côté, de même qu'un appareil que vous avez archivé. Une appliance de sécurité (MX ou Z) n'a pas d'adresse dans Meraki : ajoutez-la à la main à l'adresse où votre sonde la joint, puis associez-la à son appliance depuis sa page Trafic, et Meraki complète le reste. La boîte de dialogue indique combien d'appareils elle laisse de côté, et pourquoi. Les appareils sont ajoutés sur le serveur, en votre nom, jusqu'à 5 000 à la fois : la ligne indique où l'ajout en est, puis ce qui a été ajouté et ce qui n'a pas pu l'être. Chaque appareil reçoit dès le départ le numéro de série et l'adresse MAC que Meraki indique pour lui, un site n'est ajouté que pour un réseau où va un appareil, et la ligne donne une seule fois chaque raison pour laquelle des appareils n'ont pas pu être ajoutés, avec leur nombre. Un appareil que Meraki reçoit plus tard est de nouveau compté sur la ligne, et un appareil que vous supprimez reste supprimé. Comme la lecture d'une connexion, l'ajout de ses appareils est réservé aux Propriétaires du projet et Administrateurs du projet.

Meraki accorde à chaque organisation 10 requêtes API par seconde, partagées par toutes les applications qui la lisent. OneUptime en utilise au plus 3, ralentit quand Meraki le lui demande et arrête une lecture après 900 requêtes ou 6 minutes ; la lecture suivante reprend une minute plus tard. Une organisation de 1 200 réseaux voit ses uplinks, ainsi que leur perte et leur latence, lus en un appel par fenêtre chacun, et les applications et clients de ses réseaux sur quelques lectures.

Les connexions sont listées au bas de la page Trafic du réseau, sous **Meraki**, chacune avec son état et ce que sa dernière lecture a couvert. Chacune a un bouton pour l'étape suivante : **Lire maintenant** la lit immédiatement, **Activer** la réactive quand elle est désactivée, et **Mettre à jour la clé d'API** remplace une clé que Meraki a refusée, en testant la nouvelle clé avant de l'enregistrer. Son menu propose **Modifier** (son nom, la fréquence de lecture des uplinks, une nouvelle clé), **Ajouter des équipements**, **Désactiver** et **Supprimer**. Une lecture qui échoue dit pourquoi, là et au-dessus du trafic : une clé refusée, une clé qui ne peut pas lire l'organisation, Meraki qui demande à OneUptime de ralentir, ou des réseaux dont l'analyse de trafic est désactivée. Au-dessus du trafic, **Examiner** mène à la connexion. Seuls les Propriétaires du projet, les Administrateurs du projet et les Administrateurs du réseau peuvent connecter Meraki et modifier ou lire une connexion.

**Qui parle à qui** liste ce que chaque réseau a atteint : l'hôte ou l'adresse, avec le protocole, le port et l'application que Meraki a vus, le trafic dans chaque sens, les flux et le plus grand nombre de clients sur une fenêtre. C'est ce que l'API du tableau de bord Meraki offre de plus proche d'une conversation : elle ne dit jamais quel client a parlé à quoi, et elle ne compte ni paquets ni erreurs sur un uplink. Pour voir chaque conversation, d'adresse à adresse, avec ses paquets, envoyez aussi NetFlow depuis les appliances MX ([Cisco Meraki MX et Z](#cisco-meraki-mx-et-z)) : la page a alors les deux, à un sélecteur d'écart.

## Les adresses qui ne sont pas encore des appareils

Des flux peuvent arriver avant que l'appareil qui les envoie soit ajouté à OneUptime. Sur votre propre sonde, ils sont conservés, et la page Trafic du réseau liste leur adresse sous **Émetteurs de flux**, marquée **Pas encore un appareil** :

- **Ajouter comme appareil** ouvre l'ajout d'appareil avec l'adresse et la sonde déjà remplies. Les flux déjà arrivés restent sur la page du réseau ; les nouveaux vont à l'appareil.
- **C'est l'un de mes appareils** ajoute l'adresse aux **Autres adresses** d'un appareil : utilisez-le quand un appareil déjà ajouté envoie depuis une autre adresse, comme une loopback. Ses flux vont à cet appareil à partir de la minute suivante.

Plusieurs appareils derrière une même adresse NAT partagent cette adresse : leurs flux vont donc au seul appareil qui l'a.

## Des noms à la place des adresses

Partout où une page Trafic liste une adresse - les listes principales, les deux vues de **Principales conversations**, les puces, **Rechercher** -, elle affiche d'abord le nom de l'adresse quand OneUptime en connaît un, l'adresse à côté : `mumbai-fs01` au-dessus de `10.18.167.35`. Une adresse que rien ne nomme est affichée telle quelle. Sous le pointeur, un nom raccourci s'affiche en entier.

Un nom vient de la première de ces sources qui nomme l'adresse :

| Ordre | D'où vient le nom | Ce qui nomme l'adresse |
| ----- | ----------------- | ---------------------- |
| 1 | **Noms d'adresse** | Un nom que quelqu'un a donné à cette adresse sous **Réseau** -> **Paramètres** -> **Noms d'adresse** |
| 2 | Équipements réseau | Un équipement interrogé à cette adresse, ou qui la liste dans **Autres adresses** |
| 3 | Hôtes | Un hôte dont l'agent signale l'adresse |
| 4 | Ressources cloud | Une ressource cloud pour laquelle votre compte cloud liste l'adresse |
| 5 | Kubernetes | Un nœud qui détient l'adresse, puis un pod (un pod sur le réseau de son nœud a l'adresse du nœud) |
| 6 | DNS | Le nom DNS inverse de l'adresse, résolu par la sonde qui a reçu les flux |

Un enregistrement ne nomme que le trafic d'une période où il existait : un hôte apparu après la plage de temps, ou un pod disparu avant elle, ne nomme pas le trafic de cette plage. Un nom que quelqu'un a donné à un sous-réseau - `10.18.167.0/24` est « Bureau de Mumbai » - s'affiche à côté de chaque adresse qu'il contient, jamais à la place du nom de l'adresse ; quand des sous-réseaux nommés se chevauchent, le plus étroit est affiché.

### Une adresse

Cliquez sur une adresse, ou recherchez-la, et la page se restreint à elle, avec une carte au-dessus des chiffres qui dit de qui il s'agit : le nom, d'où vient le nom, l'adresse avec un bouton pour la copier, et le sous-réseau nommé où elle se trouve. La carte propose l'étape suivante :

- **Ouvrir l'hôte**, **Ouvrir l'équipement** ou **Ouvrir la ressource cloud**, quand le nom est celui de cet enregistrement. Changez le nom là-bas.
- **Nommer cette adresse**, quand rien ne la nomme ou seulement le DNS. L'adresse est déjà saisie ; élargissez-la à un sous-réseau, comme `10.18.167.0/24`, pour nommer tout le sous-réseau à la place.
- **Modifier dans les paramètres**, quand le nom est un nom d'adresse. Cela ouvre **Noms d'adresse**, où l'on modifie le nom.

**Nommer cette adresse** est réservé à qui peut ajouter des équipements réseau, et **Modifier dans les paramètres** à qui peut les modifier. Tous ceux qui peuvent les lire voient les noms.

### Noms d'adresse

**Réseau** -> **Paramètres** -> **Noms d'adresse** liste les noms que des personnes ont donnés à des adresses et à des sous-réseaux que rien d'autre ne nomme : la passerelle VPN d'un partenaire, un point d'accès SaaS, le Wi-Fi invités. **Créer : Nom d'adresse** demande le nom et une adresse IP (`10.0.0.5`, `2001:db8::5`) ou un sous-réseau (`10.18.167.0/24`). Un sous-réseau est conservé sous la forme de sa première adresse et de sa longueur : `10.18.167.35/24` est enregistré comme `10.18.167.0/24`. Chaque adresse ou sous-réseau a un seul nom.

### Les noms DNS de la sonde

Les noms DNS sont résolus par la sonde qui a reçu les flux, avec le résolveur qu'utilise son hôte : à l'intérieur de votre réseau, là où les adresses privées ont des noms. La sonde ne garde un nom que si les propres enregistrements A ou AAAA du nom pointent vers l'adresse ; un enregistrement inverse périmé ou falsifié ne nomme donc rien, et un nom du fichier hosts de l'hôte de la sonde est utilisé tel quel. Elle envoie les noms avec les flux, et ils sont conservés avec eux : une plage de temps montre les noms qu'avaient alors ses adresses.

Les résolutions ne retardent jamais les flux. Les adresses les plus actives sont résolues en premier, au plus 300 par minute et huit à la fois ; un nom est gardé une heure, une adresse sans nom 30 minutes, et une résolution qui a échoué est retentée après 5 minutes. Les adresses de bouclage, lien-local, multicast et broadcast ne sont jamais résolues. Les sondes globales d'un OneUptime hébergé, partagées par tous les comptes, ne résolvent que les adresses publiques ; vos propres sondes, et celles de votre propre installation de OneUptime, résolvent aussi les adresses privées.

| Variable                            | Ce qu'elle fait                                                     | Défaut  |
| ----------------------------------- | ------------------------------------------------------------------- | ------- |
| PROBE_FLOW_NAME_LOOKUP_ENABLED      | Mettre à `false` pour ne plus résoudre dans le DNS les adresses des flux | true |
| PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE  | Adresses résolues par minute ; `0` arrête les résolutions           | 300     |
| PROBE_FLOW_NAME_DNS_SERVERS         | Serveurs DNS à interroger à la place du résolveur de l'hôte, comme `10.0.0.53, 10.0.0.54:5353` | aucun |

## Lire les chiffres

- **Échantillonnage.** Un appareil qui échantillonne - sFlow le fait toujours, NetFlow ou IPFIX peuvent le faire - rapporte un paquet sur N. La sonde multiplie les comptes par N : la page affiche donc des estimations, et le dit sous les quatre chiffres. Elles sont précises pour un trafic important et approximatives pour quelques paquets.
- **Compté deux fois.** Le trafic qui traverse deux appareils exportateurs est rapporté par les deux. La page d'un appareil le compte une fois ; la page d'un site ou du réseau le compte une fois par appareil qui l'a rapporté.
- **Applications.** Une application est le protocole et le port de service, nommée d'après le service habituellement sur ce port. Ce n'est pas une inspection approfondie des paquets : HTTPS sur le port 9443 apparaît comme le port TCP 9443. Le port éphémère du client est ignoré : mille connexions de navigateur vers un serveur forment donc une seule application.
- **Pic** est le débit de la tranche la plus active du graphique : une plage plus courte, aux tranches plus courtes, montre donc un pic plus net. **Moyenne** correspond aux octets sur toute la plage.
- **Temps.** Un flux compte dans la tranche où il a commencé. Un long téléchargement est rapporté en plusieurs flux, un pour chaque minute de sa durée : c'est pourquoi le délai actif des appareils devrait être de 60 secondes.
- **Les dernières minutes de Meraki.** Meraki signale l'utilisation des uplinks quelques minutes après coup, et les applications, destinations et clients toutes les deux heures. Un graphique s'arrête à la dernière fenêtre lue, la page dit jusqu'où cela va, et **Moyenne** porte sur cette durée : les minutes pas encore signalées ne comptent pas comme du silence. Une plage courte peut tomber entre deux lectures des applications : les listes disent alors de quand datent les plus récentes.

## Ce qui n'est pas inclus

- **Alertes sur les flux.** Il n'existe pas encore de moniteur basé sur les flux. Pour alerter sur un lien chargé, utilisez les alertes d'utilisation d'interface du [moniteur d'équipement réseau](/docs/monitor/network-device-monitor), qui lisent SNMP.
- **Noms d'applications au-delà du port.** Il n'y a pas d'inspection approfondie des paquets, et les noms d'applications Cisco NBAR ne sont pas lus.
- **Les conversations et les paquets depuis l'API du tableau de bord Meraki.** Elle dit ce que chaque réseau a atteint, pas quel client lui a parlé, et elle ne compte ni paquets ni erreurs sur un uplink : envoyez aussi NetFlow depuis les appliances MX pour les voir.
- **Détection d'anomalies** sur le trafic.
- **Noms d'interfaces issus des enregistrements de flux.** Les noms et débits des interfaces viennent du parcours SNMP de l'appareil ; un appareil non parcouru affiche des numéros d'interface.

## Dépannage

Si la page Trafic affiche encore ses étapes de mise en place :

- **La sonde reçoit-elle quelque chose ?** La page Trafic du réseau liste sous **Émetteurs de flux** chaque adresse ayant envoyé des flux au cours de la dernière heure. Si l'appareil y figure comme **Pas encore un appareil**, il envoie depuis une adresse qui n'est pas son nom d'hôte : ajoutez cette adresse à ses **Autres adresses**.
- **Pare-feu et Docker.** Autorisez UDP 2055, 4739 et 6343 de l'appareil vers la sonde, et publiez les ports si la sonde tourne dans Docker.
- **Le journal de la sonde.** Une fois par minute, la sonde journalise ce qu'elle n'a pas pu lire : les datagrammes dans un format non pris en charge (NetFlow v1, v6, v7 ou v8, ou sFlow antérieur à la version 5), les datagrammes malformés, les données en attente d'un modèle, et les datagrammes rejetés au-delà de `PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE`.
- **Modèles.** NetFlow v9 et IPFIX envoient la structure de leurs enregistrements sous forme de modèles. La sonde garde jusqu'à 10 minutes les données qui arrivent avant leur modèle ; réglez l'appareil pour qu'il envoie ses modèles toutes les 60 secondes afin que la page se remplisse en moins d'une minute.
- **Une sonde globale.** Un appareil interrogé par une sonde globale ne peut pas lui envoyer de flux depuis un réseau privé. Exécutez une sonde personnalisée sur le réseau de l'appareil et choisissez-la dans les paramètres de l'appareil.

Si une adresse n'affiche aucun nom :

- **Donnez-lui-en un.** Cliquez dessus, puis sur **Nommer cette adresse** dans la carte au-dessus des chiffres.
- **Ses noms DNS.** L'enregistrement A ou AAAA du nom doit pointer vers l'adresse ; un enregistrement inverse seul ne suffit pas. Un nom ajouté au DNS nomme les flux qui arrivent après lui.
- **Le résolveur de la sonde.** Si l'hôte de la sonde ne voit pas votre DNS interne, définissez `PROBE_FLOW_NAME_DNS_SERVERS` sur un serveur DNS qui héberge vos zones inverses.

Si une connexion Meraki indique qu'elle ne peut pas lire :

- **La clé est refusée.** Copiez-la de nouveau depuis le tableau de bord Meraki et vérifiez la **Région du tableau de bord** : une clé ne lit que le tableau de bord où elle a été créée. Collez la nouvelle clé avec **Mettre à jour la clé d'API** sur la connexion.
- **La clé ne peut pas lire l'organisation.** Activez l'accès API de l'organisation sous **Organization** > **API & Webhooks**, ou utilisez la clé de l'un de ses administrateurs.
- **Pas d'applications sur certains réseaux.** Leur analyse de trafic est désactivée : activez-la sous **Network-wide** > **General** > **Traffic analysis**.
- **Meraki a demandé à OneUptime de ralentir.** D'autres applications utilisent le budget API de l'organisation. OneUptime lit plus lentement et poursuit.
- **Ce OneUptime ne joint pas l'API.** Autorisez HTTPS (port 443) depuis les serveurs de OneUptime vers `api.meraki.com`, ou l'hôte API de votre région.
