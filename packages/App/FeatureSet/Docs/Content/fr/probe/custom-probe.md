# Sondes personnalisées

Une sonde personnalisée est un petit agent que vous exécutez dans votre propre réseau. Elle vérifie les moniteurs auxquels vous l'ajoutez, comme des sites web internes, des API et des serveurs derrière votre pare-feu, et envoie les résultats à OneUptime. Elle n'ouvre que des connexions sortantes, en HTTPS : rien dans votre réseau n'a besoin d'accepter des connexions depuis Internet. Pour choisir entre une sonde, un agent, un collecteur et un agent Runbook, consultez [Lequel choisir ?](/docs/introduction/which-one#sonde-agent-collecteur-ou-agent-runbook).

:::cards
- [Fonctionnement](#fonctionnement): Ce que fait la sonde, et comment OneUptime sait qu'elle tourne.
- [Installer une sonde](#installer-une-sonde): La créer dans OneUptime, la lancer avec Docker, Docker Compose ou Kubernetes, et l'ajouter à des moniteurs.
- [Variables d'environnement](#variables-denvironnement): Chaque réglage que la sonde lit, avec sa valeur par défaut.
- [Diagnostiquer une sonde déconnectée](#diagnostiquer-une-sonde-déconnectée): Trouver où s'arrêtent les requêtes de la sonde vers OneUptime.
:::

## Fonctionnement

```mermaid title="Ce que fait une sonde personnalisée"
sequenceDiagram
    participant P as Sonde personnalisée
    participant O as OneUptime
    P->>O: Je tourne<br/>(chaque minute)
    P->>O: Lesquels de mes moniteurs<br/>sont dus ?
    O-->>P: Les moniteurs à vérifier
    Note over P: Vérifie chacun d'eux<br/>sur votre réseau
    P->>O: Envoyer les résultats
    Note over O: Met à jour le statut, ouvre<br/>des incidents ou des alertes
```

- **La sonde se connecte vers l'extérieur.** Chaque requête part de la sonde vers `ONEUPTIME_URL` en HTTPS. Rien ne doit joindre la sonde depuis l'extérieur de votre réseau.
- **Elle ne vérifie que ses propres moniteurs.** La sonde demande à OneUptime les moniteurs auxquels elle est ajoutée, vérifie chacun quand il est dû et renvoie le résultat. OneUptime décide d'après les résultats si le statut d'un moniteur change.
- **OneUptime surveille qu'elle tourne.** Chaque requête de la sonde compte comme un signe de vie, et la sonde en envoie au moins une par minute. Après environ trois minutes sans aucune, la sonde affiche **Déconnecté**, et ses propriétaires sont prévenus. Une sonde sans propriétaire prévient les Propriétaires du projet. Pour être alerté comme pour toute panne, avec un seul incident jusqu'à son retour, ajoutez un [moniteur d'état des sondes](/docs/monitor/probe-status-monitor) : **Surveiller cette sonde**, sur la page de la sonde, en crée un.

## Avant de commencer

- **Le plan Growth, sur OneUptime Cloud.** La création d'une sonde l'exige. Une installation auto-hébergée n'a pas de limites de plan.
- **L'autorisation de créer des sondes.** Les Propriétaires du projet, Administrateurs du projet et Membres du projet l'ont, ainsi que toute personne dont le rôle permet de créer des sondes.
- **Une machine dans le réseau à surveiller.** Elle a besoin de Docker, de Docker Compose ou de Kubernetes, d'une route vers les services que la sonde vérifiera, et d'un accès HTTPS sortant vers `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Installer une sonde

:::steps
### Créer la sonde

Ouvrez **Moniteurs → Paramètres → Sondes** et cliquez sur **Créer : Sonde**. Donnez-lui un **Nom** et une **Description** : les deux sont obligatoires. **Plus de champs** contient le **Logo de la sonde**, **Ajouter aux nouveaux moniteurs**, qui fait démarrer chaque nouveau moniteur avec cette sonde sélectionnée, et les **Étiquettes**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### Copier son ID et sa clé

La sonde a besoin de son ID et de sa clé pour se connecter. Pour les copier, ouvrez le menu de la sonde dans le tableau **Sondes personnalisées** et choisissez **Afficher l'ID et la clé**. Toute personne qui voit le tableau peut copier l'ID d'une sonde ; sa clé n'est affichée qu'aux Propriétaires du projet et Administrateurs du projet, qui voient **Afficher l'ID et la clé** là où les autres voient **Afficher l'ID**.

Les Propriétaires du projet et Administrateurs du projet peuvent aussi cliquer sur la sonde : la carte **Set up your Custom Probe** de sa page affiche la commande Docker avec son ID et sa clé déjà renseignés.

### Lancer la sonde

Lancez-la sur la machine choisie, avec l'ID et la clé de la sonde. Si vous hébergez OneUptime vous-même, réglez `ONEUPTIME_URL` sur l'URL de votre installation au lieu de `https://oneuptime.com`.

Chaque instance de OneUptime sert le script d'installation de sa propre version : la commande ci-dessous le télécharge depuis `https://oneuptime.com`, donc sur une instance auto-hébergée, remplacez cette adresse par votre URL. Le script d'installation est d'abord enregistré sous `install.sh`, pour que vous puissiez le lire avant de l'exécuter.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Démarrez-la ensuite avec `docker compose up -d`.
@tab Kubernetes
Put the probe's key in a Secret first, so that the Deployment does not hold it:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Appliquez-la ensuite avec `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Le réseau de l'hôte (`--network host`, `network_mode: host`) permet à la sonde d'utiliser le propre réseau de l'hôte, IPv6 compris. Lisez [Surveiller des destinations IPv6](#surveiller-des-destinations-ipv6) avant de la lancer sans le réseau de l'hôte.

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Sans réseau de l'hôte, comme dans le Deployment Kubernetes ci-dessus ou avec Docker sur un réseau bridge, les vérifications de la sonde quittent la machine depuis l'adresse propre de l'hôte, que la sonde ne peut pas voir depuis son conteneur. `PROBE_HOST_IP_ADDRESSES` lui indique cette adresse, pour qu'[Événements de sécurité](/docs/telemetry/security-events) reconnaisse les interrogations, découvertes et vérifications de moniteurs de la sonde comme son propre travail. Le Deployment Kubernetes la définit depuis `status.hostIPs`, qui contient les deux adresses d'un nœud double pile ; sur un Kubernetes antérieur à 1.29, utilisez `status.hostIP`. Sur un réseau bridge Docker, indiquez vous-même l'adresse de l'hôte, par exemple `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Vérifier qu'elle se connecte

En une minute ou deux, le **Statut** de la sonde dans le tableau **Sondes personnalisées** indique **Connecté**. S'il indique toujours **Déconnecté**, le journal de la sonde dit pourquoi : voir [Diagnostiquer une sonde déconnectée](#diagnostiquer-une-sonde-déconnectée).

### Faire vérifier un moniteur par la sonde

Une sonde ne vérifie que les moniteurs auxquels elle est ajoutée. Un nouveau moniteur choisit ses sondes à l'étape **Sondes et intervalle** de **Créer un moniteur**. Pour un moniteur existant, ouvrez-le et allez dans **Configuration → Sondes et intervalle**. La page compte trois cartes :

- **Intervalle de surveillance** : la fréquence à laquelle chacune des sondes du moniteur le vérifie. Choisissez un intervalle et il est enregistré aussitôt. Les moniteurs synthétiques, Custom Code et de certificat SSL sont proposés toutes les 5 minutes ou plus ; un moniteur déjà sur un intervalle plus court, ou sur une planification définie par l'API, la conserve et l'affiche dans la liste.
- **Sondes** : cliquez sur **Ajouter une sonde** et choisissez votre sonde personnalisée. Pour qu'une sonde arrête de vérifier ce moniteur, désactivez-la avec **Modifier** dans le menu de la ligne, ou supprimez la ligne.
- **Accord des sondes** : combien de sondes du moniteur doivent voir le même résultat avant que son statut change, saisi dans la phrase « Changer le statut de ce moniteur quand ... sondes sont d'accord ». Laissez la case vide pour toutes. Seules les sondes activées et connectées participent, donc un nombre plus grand signifie aussi toutes. Le nombre est enregistré quand vous quittez la case ou appuyez sur **Enter**.

Les moniteurs que les sondes ne vérifient pas (Manuel, Requête entrante, E-mail entrant, Serveur, Équipement réseau et les moniteurs de télémétrie) n'ont pas de page Sondes et intervalle.
:::

> [!TIP]
> Une sonde qui doit vérifier des adresses privées, comme `http://10.0.0.5/health`, a besoin de `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Les sondes refusent les adresses privées tant que vous ne les autorisez pas : voir [Accès au réseau privé](/docs/self-hosted/private-network-access). Si vous n'avez pas besoin de la collecte passive Syslog ou de flux sur les ports de l'hôte, définissez `PROBE_SYSLOG_RECEIVER_ENABLED=false` et `PROBE_NETFLOW_RECEIVER_ENABLED=false` (ou utilisez le script `/install/probe` de votre serveur, qui les désactive par défaut).

## Mettre à jour une sonde

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Exécutez ensuite à nouveau la commande de [Lancer la sonde](#lancer-la-sonde).
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

La page de la sonde indique la version qu'elle exécute, sous **Statut de la sonde**. Une sonde antérieure à 17.1.0 ne peut pas produire les codes d'un [secret de code à usage unique](/docs/monitor/monitor-secrets#se-connecter-avec-un-code-à-usage-unique) : sa page le signale, tout comme le formulaire d'un moniteur qu'elle vérifie. Il en va de même pour une sonde trop ancienne pour envoyer le corps de requête d'un moniteur API qui est un tableau JSON, une valeur unique ou du texte.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Lorsqu'une sonde prend une version majeure de retard ou plus sur OneUptime, ses propriétaires sont prévenus une fois, avec ce qui lui manque et un lien vers cette section ; une sonde sans propriétaire prévient les Propriétaires du projet. Ils ne sont prévenus à nouveau que lorsqu'elle prend du retard sur une version majeure plus récente, ou qu'elle reprend du retard après avoir été mise à jour. Chacun choisit comment il en est informé avec **Sonde en retard d'une version majeure**, sous **Paramètres utilisateur → Paramètres de notification** : par défaut, par e-mail. Une sonde en retard seulement de versions mineures l'indique sur sa page, et personne n'est prévenu.

## Ce qu'une sonde envoie quand elle se signale

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Champ | Envoyé | Ce qu'en fait OneUptime |
| --- | --- | --- |
| `probeVersion` | À chaque requête | Garde la version qu'exécute la sonde. Sa page et **Sondes personnalisées** indiquent quand elle est plus ancienne que OneUptime, et ses propriétaires sont prévenus une fois quand elle prend une version majeure de retard. |
| `probeCapabilities` | À chaque requête | Ne confie à la sonde que le travail qu'elle sait faire. Une vérification qui demande une sonde plus récente échoue, avec une phrase qui dit de la mettre à jour. |
| `probeInterfaceAddresses` | Une fois par minute | Garde les adresses des interfaces réseau de la sonde, et celles que lui donne `PROBE_HOST_IP_ADDRESSES`. [Événements de sécurité](/docs/telemetry/security-events) reconnaît grâce à elles les interrogations, découvertes et vérifications de moniteurs de la sonde dans vos flux réseau, et la liste de blocage ne les bloque jamais. Les adresses de bouclage, link-local et multicast sont laissées de côté. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime garde aussi l'adresse depuis laquelle la sonde se signale, telle qu'il la voit : le NAT de votre réseau, s'il en a un. La page de la sonde montre les deux sous **Statut de la sonde**, comme **Adresse de signalement** et **Adresses des interfaces**, à quiconque peut lire la sonde, et aucune des deux pour une sonde qui ne s'est pas encore signalée.

Ce qu'une sonde dit de ses propres adresses n'engage qu'elle, et quiconque détient sa clé pourrait annoncer n'importe quelle adresse. Événements de sécurité ne met donc jamais de trafic de côté pour sa seule adresse : chaque hôte et chaque port atteints doivent aussi être de ceux que la sonde doit atteindre, et tout ce qui va au-delà est signalé, en nommant la sonde.

## Passer par un proxy

Si la sonde doit passer par un proxy pour joindre OneUptime ou les sites qu'elle vérifie, donnez-lui l'adresse du proxy :

| Variable | Ce qu'elle fait |
| --- | --- |
| `HTTPS_PROXY_URL` | Le proxy des adresses HTTPS, dont OneUptime lui-même et la plupart des sites. |
| `HTTP_PROXY_URL` | Le proxy des adresses en HTTP simple. |
| `NO_PROXY` | Les hôtes que la sonde joint directement, séparés par des virgules. |

Écrivez l'adresse d'un proxy sous la forme `http://proxy.example.com:8080`, ou `http://username:password@proxy.example.com:8080` lorsqu'il demande un nom d'utilisateur et un mot de passe. La plupart des proxys servent les deux sortes d'adresses : réglez donc les deux variables sur la même URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

Ce qui passe par le proxy :

- **Les propres requêtes de la sonde vers OneUptime.**
- **Les vérifications HTTP des moniteurs** : les moniteurs Website, API, Page de statut externe, Custom Code, de certificat SSL, synthétiques et de domaine. Les moniteurs de certificat SSL et synthétiques utilisent `HTTPS_PROXY_URL`, ou `HTTP_PROXY_URL` quand seule celle-ci est définie.
- **Pas les autres vérifications.** Ping, Port, DNS, SNMP et les autres vérifications qui ne sont pas en HTTP se connectent directement.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## Surveiller des destinations IPv6

Une sonde ne peut surveiller une destination IPv6 que si son propre réseau a l'IPv6 :

- **Docker avec `--network host`, ou Compose avec `network_mode: host`** (les configurations ci-dessus) : la sonde partage le réseau de l'hôte, elle a donc l'IPv6 exactement quand l'hôte l'a.
- **Un réseau bridge Docker** (ce que vous obtenez sans le réseau de l'hôte) : pas d'IPv6, sauf si l'IPv6 est activé pour ce réseau (voir plus bas).
- **Kubernetes** : les pods n'ont l'IPv6 que sur un cluster double pile ou uniquement IPv6.

Pour vérifier, envoyez un ping à une adresse IPv6 publique depuis l'intérieur de la sonde :

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` signifie que la sonde peut joindre des destinations IPv6. Si la sonde n'a pas d'IPv6 utilisable, `ping` échoue aussitôt et l'erreur dit pourquoi :

| Erreur | Ce qu'elle signifie |
| --- | --- |
| `Network is unreachable` | Le réseau de la sonde n'a pas de route IPv6 : un réseau bridge Docker sans IPv6, un cluster Kubernetes uniquement IPv4, ou un hôte sans connectivité IPv6. |
| `Cannot assign requested address` | L'IPv6 est désactivé dans l'espace de noms réseau de la sonde. Vérifiez `net.ipv6.conf.all.disable_ipv6` et `net.ipv6.conf.lo.disable_ipv6` : `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` dans la sonde affiche `1` quand il est désactivé. Avec le réseau de l'hôte, ce sont les réglages de l'hôte. |
| `Address family not supported by protocol` | Le noyau a été démarré avec `ipv6.disable=1`, la machine n'a donc pas d'IPv6 du tout. Retirez-le de la ligne de commande du noyau et redémarrez, ou exécutez la sonde sur une autre machine. |

Dans chacun de ces cas, rien n'a été envoyé à la destination : la sonde ne peut donc pas savoir si elle fonctionne. La vérification échoue quand même, mais la raison de l'échec d'un moniteur Ping désigne la sonde au lieu de dire que la destination n'a pas répondu :

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Le chemin réseau enregistré avec l'échec indique `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Réparez le réseau de la sonde, ou déplacez le moniteur vers une sonde qui a l'IPv6.

### L'IPv6 sans le réseau de l'hôte

Si vous ne pouvez pas utiliser le réseau de l'hôte, rattachez la sonde à un réseau Docker où l'IPv6 est activé. L'hôte lui-même doit toujours avoir l'IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 et les versions suivantes choisissent un sous-réseau IPv6 pour le réseau et masquent l'IPv6 sortant de la sonde derrière l'adresse de l'hôte. Les versions plus anciennes ont besoin d'un sous-réseau IPv6 explicite (par exemple `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) et de `"ip6tables": true` avec `"experimental": true` dans `/etc/docker/daemon.json`. Avec Docker Compose, retirez `network_mode: host` et définissez `enable_ipv6: true` sur le réseau de la sonde.

## Recherches de noms NetBIOS dans les scans de découverte

Un [scan de découverte réseau](/docs/monitor/network-device-monitor) avec **Rechercher les noms Windows (NetBIOS)** activé envoie depuis la sonde des requêtes de nom NetBIOS (NBSTAT) à chaque hôte qui n'a pas de nom système SNMP. Pour les scans qui l'utilisent, autorisez ce trafic :

- **Les hôtes interrogés :** les hôtes découverts qui n'ont ni nom système SNMP ni nom DNS inverse (PTR), et seulement à des adresses privées (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) ou de NAT de niveau opérateur (`100.64.0.0/10`). Les adresses publiques ne sont jamais interrogées, et un hôte dont la recherche DNS inverse depuis la sonde a renvoyé un nom ne reçoit jamais de requête. Un hôte dont la recherche a échoué, a expiré ou a été sautée faute de temps dans le budget de recherche peut encore être interrogé, même s'il a un enregistrement PTR.
- **Sortant :** de l'UDP depuis un port source éphémère (aléatoire, élevé) de la sonde vers le port UDP 137 de ces hôtes. Les réglages de proxy ci-dessus ne s'y appliquent pas.
- **Entrant :** les réponses, depuis le port UDP 137 de chaque hôte vers ce port éphémère. Un pare-feu à états les autorise automatiquement. Sans elles, les hôtes restent nommés par leur adresse IP.

La recherche n'a besoin d'aucune capacité de conteneur supplémentaire et fonctionne depuis le réseau des pods Kubernetes. Elle interroge au plus 2 000 hôtes par scan (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` porte ce chiffre à 4 000), envoie une requête de plus à chaque hôte sans réponse, cadence les requêtes à environ 100 par seconde et s'arrête à une limite de temps dimensionnée sur ce travail - environ 54 secondes pour une recherche complète de 2 000 hôtes, et jamais plus de deux minutes. Les sondes globales n'envoient jamais de requêtes NetBIOS, quoi que dise le scan : lancez donc les scans qui ont besoin des noms NetBIOS depuis une sonde personnalisée. L'option est activée pour les nouveaux scans. Des requêtes NBSTAT vers de nombreux hôtes peuvent déclencher des règles de détection d'intrusion : désactivez-la sur les scans des réseaux où cela compte, ou prévenez d'abord votre équipe sécurité.

## Variables d'environnement

La sonde lit ses réglages dans son environnement au démarrage : modifiez-en un, puis redémarrez la sonde. Un nombre que la sonde ne sait pas lire, ou qui sort de la plage qu'une variable accepte, est ignoré et la valeur par défaut s'applique ; les limites de capture de paquets sont ramenées dans leur plage à la place.

### Obligatoires

| Variable | Ce que c'est |
| --- | --- |
| `PROBE_KEY` | La clé de la sonde, obtenue avec **Afficher l'ID et la clé**. Sans elle, la sonde s'arrête au démarrage. |
| `PROBE_ID` | L'ID de la sonde, obtenu avec **Afficher l'ID et la clé**. Sans lui, la sonde s'arrête au démarrage. |
| `ONEUPTIME_URL` | Où se trouve OneUptime : `https://oneuptime.com`, ou l'URL de votre propre installation. Sans elle, la sonde s'arrête au démarrage. |

### Vérification des moniteurs

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Combien de lots de moniteurs la sonde vérifie à la fois. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Combien de moniteurs compte un lot. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Nouvelles tentatives après la première tentative d'une vérification échouée, utilisées quand une étape ne fixe pas son propre nombre, soit jusqu'à 4 tentatives. `0` désactive les nouvelles tentatives. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Délai pour vérifier un moniteur, après lequel la vérification est abandonnée et retentée au cycle suivant. La valeur par défaut augmente quand le délai des scripts synthétiques est relevé, pour qu'un script ne soit jamais interrompu. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Délai des scripts des moniteurs synthétiques, en millisecondes. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Réglez sur `true` pour exécuter Chromium, dans les moniteurs synthétiques, dans son propre bac à sable. Ne l'activez que si le conteneur de la sonde tourne avec un profil seccomp qui autorise le bac à sable, comme celui de Playwright : sans lui, Chromium ne peut pas démarrer. Tant qu'elle est désactivée, la sonde écrit un avertissement dans son journal au démarrage. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Nombre maximal d'exécutions de moniteurs synthétiques en attente d'un emplacement de navigateur sur cette sonde avant qu'elle cesse d'en réclamer davantage, minimum 1. Par défaut, quatre fois la concurrence synthétique de la sonde (au moins 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Délai des scripts des moniteurs Custom Code, en millisecondes. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Réglez sur `true` pour permettre aux moniteurs Website, API, Page de statut externe et Custom Code de cette sonde de joindre des adresses privées. Voir [Accès au réseau privé](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Les moniteurs Certificat SSL, Website et API de cette sonde demandent à l'émetteur d'un certificat s'il a révoqué le certificat, comme le font les navigateurs. Réglez sur `false` pour ne plus demander, par exemple sur une sonde sans accès à Internet. Un émetteur que la sonde ne peut pas joindre n'est jamais pris pour une révocation : la sonde attend quelques secondes chaque répondeur qu'elle ne peut pas joindre, environ une fois toutes les 5 minutes. Voir [Surveillance de certificat SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Mémoire, en mégaoctets, dans laquelle cette sonde conserve les listes de révocation de certificats (CRL), minimum 1. Chaque CRL est conservée jusqu'à la prochaine mise à jour de son émetteur, une heure au plus, puis n'est téléchargée à nouveau que si elle a changé. Si les CRL utilisées par vos moniteurs ne tiennent pas, la sonde en télécharge certaines avant leur échéance et journalise un avertissement au plus une fois par heure. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Nombre d'appareils réseau que la sonde interroge à la fois. Augmentez-le pour une sonde qui interroge de nombreux appareils. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Nombre maximal de traceroutes que la sonde lance à la fois après des vérifications de moniteurs réseau en échec, de 1 à 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

Les limites dans lesquelles tourne un moniteur synthétique (combien tournent à la fois, leur mémoire et leur disque) figurent sur la page [Surveillance synthétique](/docs/monitor/synthetic-monitor).

### Dialogue avec OneUptime

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | aucun | Les réglages du proxy : voir [Passer par un proxy](#passer-par-un-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Délai de chaque requête que la sonde envoie à OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Journaliser un avertissement pour les requêtes vers OneUptime plus lentes que cela. |
| `PROBE_HOST_IP_ADDRESSES` | aucun | Les adresses IP de l'hôte, séparées par des virgules, pour une sonde sans réseau de l'hôte : listées à côté de celles de la sonde chaque fois qu'elle se signale. Voir [Lancer la sonde](#lancer-la-sonde). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Nombre maximal de résultats de vérification regroupés par la sonde dans une requête par lot vers OneUptime, de 1 à 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Attente maximale en millisecondes avant que la sonde n'envoie un lot partiel de résultats, de 0 à 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Nombre maximal de résultats non envoyés conservés en mémoire sur la sonde lorsque OneUptime est occupé, de 1 à 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Nombre maximal de résultats d'interrogation d'équipements réseau regroupés par la sonde dans une requête par lot vers OneUptime, de 1 à 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Attente maximale en millisecondes avant que la sonde n'envoie un lot partiel de résultats d'équipements réseau, de 0 à 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Nombre maximal de résultats d'équipements réseau non envoyés conservés en mémoire sur la sonde lorsque OneUptime est occupé, de 1 à 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#ce-quune-sonde-envoie-quand-elle-se-signale). |

### Découverte réseau

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutes) | Délai d'un balayage de découverte réseau, après lequel il est abandonné et le scan signalé en échec. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | À quelle fréquence un balayage de découverte en cours envoie les hôtes trouvés jusque-là, pour qu'un long scan montre sa progression et que ses équipements puissent être importés avant la fin. Minimum `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Nombre fixe d'adresses qu'un balayage de découverte sonde à la fois. Laissez-la vide (ou à `0`) pour la dimensionner d'après la cible du scan, ce que vous voulez sauf si le conteneur de la sonde est inhabituellement petit ou inhabituellement grand. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Limite de temps, en millisecondes, pour rechercher les noms DNS inverses (PTR) des hôtes trouvés par un balayage. Voir ci-dessous. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Combien d'hôtes la recherche NetBIOS d'un scan peut interroger. Voir ci-dessous. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Nombre maximal de scans de découverte indépendants exécutés en même temps sur cette sonde, de 1 à 16. Voir ci-dessous. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` : laissez-la vide (ou à `0`) pour dimensionner la limite d'après le nombre d'hôtes : 60 secondes jusqu'à environ 860 hôtes, puis davantage, jusqu'à 10 minutes au plus. Vous pouvez la régler de 1000 à 1200000. Les hôtes que les recherches n'atteignent pas à temps n'obtiennent pas de nom DNS inverse (ils sont listés par adresse IP sauf si SNMP ou NetBIOS les nomme), et le message de statut du scan dit combien ont été manqués. Une recherche qui expire ou échoue est retentée une fois tant que la limite le permet, en interrogeant tour à tour chacun des serveurs de noms de la sonde. Augmentez-la pour un grand réseau derrière un serveur DNS lent.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` : pour les scans avec les noms NetBIOS activés, la recherche interroge chaque hôte sans nom système SNMP, ceux sans nom DNS inverse en premier. Laissez-la vide (ou à `0`) pour garder le plafond intégré de 2 000 ; vous pouvez la régler de 1 à 4000. Les hôtes au-delà du plafond ne sont pas interrogés, et le message de statut du scan dit combien. L'augmenter allonge aussi la recherche (sa limite de temps en dépend : environ 104 secondes pour 4 000 hôtes) et met davantage de datagrammes NBSTAT sur le réseau, ce que surveillent les règles de détection d'intrusion.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` : la sonde cherche un autre scan en attente chaque minute tant qu'elle a de la capacité, pour qu'un long scan ne bloque pas tous les autres. Quand toutes les places sont prises, les scans supplémentaires restent en attente jusqu'à ce qu'une place se libère. Chaque scan a sa propre concurrence d'hôtes, donc la consommation de ressources croît avec les deux réglages ; abaissez l'une ou l'autre limite pour les petits conteneurs. Réglez-la sur 1 pour exécuter les scans l'un après l'autre.

Mettez à jour le serveur OneUptime avant de mettre à jour les sondes personnalisées pour utiliser la découverte en parallèle. Le serveur doit pouvoir exclure les scans que la sonde exécute encore, afin que modifier un scan en cours mette sa nouvelle configuration en file d'attente sans risque. Si vous connectez une sonde mise à jour à un serveur plus ancien, réglez `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` jusqu'à la mise à jour du serveur.

### Capture de paquets

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | désactivée | Réglez sur `true` pour permettre aux personnes qui en ont l'autorisation de lancer des captures de paquets sur cette sonde depuis le tableau de bord. Les captures ont aussi besoin du réseau de l'hôte et de la capacité `NET_RAW`. Voir [Capture de paquets](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | La plus longue capture de paquets que cette sonde exécute, de 5 à 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Le plus gros fichier de capture que cette sonde produit, de 1 à 25. |

### Ce sur quoi la sonde écoute

Une sonde n'ouvre que des connexions sortantes, sauf si vous activez un écouteur, ou gardez un écouteur activé par défaut :

| Écouteur | Réglage | Défaut | En savoir plus |
| --- | --- | --- | --- |
| Requêtes entrantes et heartbeats | `PROBE_INGRESS_PORT` | Désactivé | [Ingress de requêtes entrantes](/docs/probe/incoming-request-ingress) |
| Traps SNMP | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Activé, UDP 162 | [Surveillance des équipements réseau](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Activé, UDP et TCP 5140 | [Événements réseau](/docs/monitor/network-events) |
| NetFlow, IPFIX et sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Activé, UDP 2055, 4739 et 6343 | [Trafic réseau](/docs/monitor/network-traffic) |
| Contrôles de santé | `PORT` | Activé, TCP 3874 | `/status/live` et `/status/ready` |

Dans un conteneur, un port n'est joignable depuis d'autres machines qu'avec le réseau de l'hôte ou si vous le publiez.

Le récepteur syslog transmet au plus `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` messages par minute, `600` par défaut. Au-delà, il transmet encore les messages qu'il lit comme des événements réseau, jusqu'à autant de nouveau, rejette le reste et note dans son journal combien il en a rejeté.

`PROBE_NAME` et `PROBE_DESCRIPTION` ne sont lus que par les sondes qui s'enregistrent elles-mêmes avec `REGISTER_PROBE_KEY`, comme les sondes qu'une installation auto-hébergée exécute pour tous les projets. Une sonde personnalisée prend son nom et sa description dans le tableau de bord.

## Dépannage

### Diagnostiquer une sonde déconnectée

Une sonde est signalée `Disconnected` quand ses requêtes vers OneUptime cessent d'aboutir. Le journal de la sonde dit où chaque requête échouée s'est bloquée : vous avez rarement à deviner.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Lire le bloc d'environnement affiché au démarrage

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Trouver le rapport d'échec

Chaque requête échouée vers OneUptime journalise un bloc contenant `stalledAt` et `whatThisMeans`. `stalledAt` est la phase que la requête n'a jamais franchie :

| `stalledAt` | Ce que cela signifie |
| --- | --- |
| `SocketAssignment` | Rien n'a quitté la machine. Le pool de sockets était saturé, ou un proxy configuré n'a jamais établi son tunnel CONNECT. |
| `TcpConnect` | La machine a envoyé SYN et n'a rien reçu en retour – un pare-feu ou un équipement de sécurité supprime des paquets, ou l'hôte est injoignable. |
| `TlsHandshake` | TCP s'est connecté, TLS n'a jamais abouti. Le plus souvent un équipement intermédiaire qui inspecte le TLS. |
| `RequestSend` | Connecté, mais la requête n'a jamais été entièrement écrite – l'autre extrémité a cessé de lire. |
| `WaitingForServerResponse` | La requête a été livrée et le serveur n'a rien renvoyé. **Le réseau de la sonde va bien** – vérifiez le serveur OneUptime, son répartiteur de charge et son proxy inverse. |
| `ResponseBody` | Le serveur a commencé à répondre et s'est arrêté en cours de route. |
| `Unknown` | La sonde n'a pas pu savoir où la requête s'est arrêtée. Lisez ensuite l'autotest de connectivité, plus bas. |

Le même bloc indique aussi `deadlineOverrunInMs`. Si un délai de 45000ms a pris bien plus que 45000ms en temps réel, c'est le processus de la sonde lui-même qui était bloqué – vérifiez `probeProcess.eventLoopMaxDriftInMs` dans le bloc avant d'examiner le réseau.

#### Lire l'autotest de connectivité

Après trois échecs consécutifs, la sonde teste le même serveur couche par couche – DNS, puis TCP, puis TLS, puis un véritable aller-retour HTTP – et journalise chaque étape avec sa durée. La première étape qui échoue est votre réponse. Quand un proxy est configuré, la sonde teste le saut vers le proxy, car c'est le seul qu'elle fait réellement. Le test s'exécute au plus une fois toutes les cinq minutes.

#### Repérer les requêtes lentes avant qu'elles échouent

Les requêtes qui aboutissent mais durent plus que `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` sont journalisées avec leur durée. Une sonde qui commence à journaliser des requêtes de 20 secondes est en passe de dépasser le délai de 45 secondes.
:::

Côté serveur OneUptime, une requête de sonde à laquelle il est répondu lentement – ou que la sonde a abandonnée avant qu'une réponse soit envoyée – est aussi journalisée, avec l'id de la sonde. Ces deux journaux ensemble indiquent de quel côté de la connexion se trouve le problème.

### Une sonde est en retard

Une sonde est **En retard** quand ses moniteurs attendent plus d'une minute au-delà de leur heure de vérification : ils sont alors vérifiés moins souvent que prévu. Son **Statut** dans le tableau **Sondes personnalisées** indique alors de combien elle est en retard, par exemple 15 minutes : le temps que son moniteur qui attend depuis le plus longtemps a attendu au-delà de son heure de vérification. Sa page dit la même chose, et depuis quand, sous **Vérifications des moniteurs**. Pour les sondes qu'un OneUptime auto-hébergé fait tourner lui-même, Santé OneUptime le signale aussi dans le tableau de bord admin, avec de combien et depuis quand. Il en va de même pour les équipements réseau qu'elle interroge : quand ils attendent plus d'une minute au-delà de leur heure d'interrogation, son **Statut** indique aussi **En retard**, et sa page affiche **Interrogations des équipements réseau** avec de combien et depuis quand. Un équipement qui attend son tour garde alors le statut de ses moniteurs au lieu de passer hors ligne, et les propriétaires de la sonde sont prévenus une fois : voir [Surveillance des équipements réseau](/docs/monitor/network-device-monitor#un-équipement-à-la-fois). Les administrateurs principaux sont prévenus quand une sonde globale prend du retard, et un [moniteur d'état des sondes](/docs/monitor/probe-status-monitor) peut lever une alerte quand l'une des vôtres en prend.

Une sonde peut aussi prendre du retard parce que OneUptime ne lui confie pas son travail : les réplicas App de OneUptime refusent la plupart des demandes de travail des sondes, faute de capacité, et toutes les sondes prennent du retard en même temps. Sa page le dit alors, et depuis quand, à la place de ce qu'il faut changer sur la sonde. Rien n'est à changer sur la sonde, et elle rattrape son retard dès que OneUptime distribue de nouveau le travail. Sur un OneUptime auto-hébergé, Santé OneUptime nomme ces réplicas App dans le tableau de bord admin et dit quoi faire, en commençant par les redémarrer. Les administrateurs principaux sont prévenus par leurs [Notifications de panne](/docs/emails/email-providers#être-prévenu-quand-le-mail-ou-les-sondes-sarrêtent), et chacun de ces réplicas écrit une ligne `Probe alarm:` dans son journal.

Une sonde vérifie jusqu'à `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` moniteurs à la fois, 10 avec ses réglages par défaut, et en demande d'autres dès qu'elle a de la place. Elle demande ses moniteurs au même moment de chaque minute, et quand traiter ce qui est dû déborde sur la minute suivante, elle demande plus tôt dans la minute à partir de là, si bien que ses moniteurs sont toujours vérifiés chaque minute. Elle prend du retard quand plus de moniteurs sont dus qu'elle ne peut en vérifier, par exemple quand beaucoup de leurs vérifications vont jusqu'à leur délai d'expiration. Pour qu'elle rattrape son retard :

- Mettez la sonde à jour. Une sonde plus ancienne ne demande ses moniteurs qu'une fois par minute, et vérifie donc au plus `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` moniteurs par minute.
- Laissez-la vérifier plus de moniteurs à la fois : augmentez `PROBE_MONITORING_WORKERS`, puis redémarrez la sonde. Pour les sondes qu'un OneUptime auto-hébergé fait tourner, c'est `GLOBAL_PROBE_1_MONITORING_WORKERS` dans `config.env` avec Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` pour la sonde nommée par `GLOBAL_PROBE_2_NAME`), ou le `monitoringWorkers` de la sonde dans les valeurs du chart Helm.
- Donnez-lui plus de CPU et de mémoire, ou lancez une autre copie avec le même `PROBE_ID` et le même `PROBE_KEY` : les copies se partagent ses moniteurs.

Une sonde interroge jusqu'à `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` équipements réseau à la fois, 25 avec ses réglages par défaut, et en demande d'autres dès qu'elle a de la place. Elle prend du retard sur eux quand plus d'équipements sont dus qu'elle ne peut en interroger, par exemple quand beaucoup ne répondent pas et que leurs interrogations vont jusqu'à leur délai d'expiration. Pour qu'elle rattrape son retard :

- Mettez la sonde à jour. Une sonde plus ancienne ne demande ses équipements qu'une fois par minute, et en interroge donc au plus `NETWORK_DEVICE_POLL_FETCH_LIMIT` par minute, 250 par défaut.
- Laissez-la interroger plus d'équipements à la fois : augmentez `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, puis redémarrez la sonde. Pour les sondes qu'un OneUptime auto-hébergé fait tourner, c'est `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` dans `config.env` avec Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` pour la sonde nommée par `GLOBAL_PROBE_2_NAME`), ou le `networkDevicePollConcurrency` de la sonde dans les valeurs du chart Helm.
- Donnez-lui plus de CPU et de mémoire, ou lancez une autre copie avec le même `PROBE_ID` et le même `PROBE_KEY` : les copies se partagent ses équipements.
- Déplacez une partie de ses équipements vers une autre sonde.

Tant qu'elle est en retard sur ses équipements, sa page indique combien elle en interroge par minute, combien elle devrait en interroger pour interroger chacun aussi souvent que prévu, et sur quelle valeur régler `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, et sur combien de copies, pour suivre le rythme. La notification envoyée à ses propriétaires dit la même chose. Pour les sondes qu'un OneUptime auto-hébergé fait tourner lui-même, Santé OneUptime indique dans le tableau de bord admin ce qu'il faut régler.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Autres problèmes

:::details La sonde s'arrête juste après avoir démarré
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details La sonde fonctionnait jusqu'à ce que quelqu'un réinitialise sa clé
**Réinitialiser la clé de la sonde**, sur la page de la sonde, crée une nouvelle clé et l'ancienne cesse aussitôt de fonctionner. Copiez la nouvelle clé avec **Afficher l'ID et la clé**, définissez-la comme `PROBE_KEY` et redémarrez la sonde.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details Un moniteur dit qu'il ne peut pas joindre une adresse privée
Les sondes refusent les adresses privées tant que vous ne les autorisez pas. Définissez `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` sur la sonde et redémarrez-la : voir [Accès au réseau privé](/docs/self-hosted/private-network-access).
:::

Si le problème persiste, ouvrez une issue sur [GitHub](https://github.com/oneuptime/oneuptime) ou [contactez le support](https://oneuptime.com/support).

## Prochaines étapes

:::cards
- [Créer un moniteur](/docs/monitor/create-monitor): Choisir ce qui est vérifié, et par quelles sondes.
- [Ingress de requêtes entrantes](/docs/probe/incoming-request-ingress): Laisser les services sans accès à Internet envoyer leurs heartbeats par la sonde.
- [Capture de paquets](/docs/probe/packet-capture): Capturer depuis le tableau de bord le trafic que voit la sonde.
- [Accès au réseau privé](/docs/self-hosted/private-network-access): Laisser une sonde vérifier des adresses privées.
:::
