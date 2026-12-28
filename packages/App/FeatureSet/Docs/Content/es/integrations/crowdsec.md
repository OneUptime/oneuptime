# CrowdSec

Recibe las alertas de [CrowdSec](https://www.crowdsec.net/) en los eventos de seguridad de OneUptime a medida que CrowdSec las genera, bloquea con CrowdSec las direcciones de la lista de bloqueo de tu proyecto, y coteja tus eventos con las direcciones que CrowdSec banea. El propio plugin de notificaciones de CrowdSec envía cada alerta a una conexión de CrowdSec, que abre casos a partir de las detecciones de CrowdSec. Una vez que activas el bloqueo, OneUptime banea cada dirección y cada red que bloqueas a través de la Local API de CrowdSec, aplica un desafío con captcha donde tus bouncers pueden mostrar uno, y cada bouncer que lee la Local API lo aplica. Cuando el propio CrowdSec banea una de tus propias direcciones, OneUptime lo avisa de inmediato. Un feed de inteligencia de amenazas lee las decisiones de CrowdSec como lo hace un bouncer, así que un inicio de sesión o una sesión de VPN desde una dirección que CrowdSec baneó en otro lugar también coincide.

:::cards
- [Configurar la conexión](#configurar-la-conexión): Una conexión, y la notificación que le envía las alertas de CrowdSec.
- [Qué se recibe](#qué-se-recibe): Cómo cada alerta de CrowdSec se convierte en un evento de seguridad.
- [Bloquear direcciones con CrowdSec](#bloquear-direcciones-con-crowdsec): Banea en CrowdSec las direcciones y las redes de tu lista de bloqueo, o sométenlas a un desafío con captcha.
- [Tu propia CA y las máquinas con un certificado](#una-local-api-detrás-de-tu-propia-ca): Llega a una Local API que firmó tu propia CA, e inicia sesión con un certificado TLS.
- [Cuando CrowdSec banea tu propia dirección](#cuando-crowdsec-banea-una-de-tus-propias-direcciones): El caso que abre, y la solución.
- [Leer las decisiones de CrowdSec](#leer-las-decisiones-de-crowdsec): Las direcciones que CrowdSec banea, incluida su lista de bloqueo de la comunidad, como feed de inteligencia de amenazas.
- [Leer las listas de bloqueo de CrowdSec](#leer-las-listas-de-bloqueo-de-crowdsec): Las listas que sirve la CrowdSec Console, como feed de inteligencia de amenazas.
- [Solución de problemas](#solución-de-problemas): Qué significa cada error y qué cambiar.
:::

## Cómo funciona

```mermaid title="De una alerta de CrowdSec a un evento de seguridad"
flowchart TB
    crowdsec["CrowdSec genera<br/>una alerta"] --> profile["Un perfil la envía<br/>a la notificación<br/>oneuptime"]
    profile --> post["El plugin http<br/>la publica en<br/>la conexión"]
    post --> event["Se guarda como<br/>Detection Finding"]
```

La Local API de CrowdSec entrega cada alerta que un perfil envía a una notificación al plugin de esa notificación. La notificación de la conexión usa el plugin `http` de CrowdSec: publica la alerta, en el JSON propio de CrowdSec, en la ingesta de eventos de seguridad con tu clave de ingesta, nombrando la conexión. OneUptime la guarda como un evento [OCSF](https://schema.ocsf.io/) Detection Finding (clase `2004`), la contrasta con tus reglas de detección y abre un caso a partir de cada una de las detecciones propias de CrowdSec que alcanza el nivel de **Abrir casos desde** de la conexión. No se sondea nada: una alerta llega segundos después de que CrowdSec la genere.

## Antes de empezar

- En OneUptime, el rol Propietario del proyecto, Administrador del proyecto o Administrador de seguridad. Los roles Miembro de seguridad y Visor de seguridad pueden ver las conexiones, pero no cambiarlas.
- CrowdSec 1.5 o posterior, con su Local API y el plugin de notificaciones `http` que incluye. Esta página está escrita con CrowdSec v1.8.2.
- HTTPS saliente desde el host que ejecuta la Local API de CrowdSec hacia tu OneUptime.
- Para bloquear también direcciones: una Local API a la que OneUptime pueda llegar, y una máquina para OneUptime, con una contraseña o un certificado de cliente TLS (consulta [Bloquear direcciones con CrowdSec](#bloquear-direcciones-con-crowdsec)).
- Para leer las decisiones de CrowdSec: una Local API a la que OneUptime pueda llegar, y un bouncer para OneUptime (consulta [Leer las decisiones de CrowdSec](#leer-las-decisiones-de-crowdsec)).

## Configurar la conexión

:::steps
### Añadir la conexión en OneUptime

Abre **Productos → Eventos de seguridad → Conexiones** (`/dashboard/{projectId}/security-events/connections`), haz clic en **Añadir conexión**, elige **CrowdSec** y haz clic en **Siguiente**. Para recibir solo alertas, deja vacíos todos los ajustes de la tabla de abajo; para bloquear también direcciones, rellénalos.

### Probarla antes de guardar

Haz clic en **Probar esta configuración** en **Probar antes de guardar**. Sin una Local API configurada, la prueba lo indica y no contacta con nada; con una, llega a la Local API e inicia sesión como la máquina, y no guarda nada. Luego haz clic en **Siguiente**, da a la conexión un **Nombre** en el paso **Alertas**, elige el valor de **Abrir casos desde** y créala.

### Guardar la notificación en el host de CrowdSec

Crear la conexión abre su **Enviar alertas**, que vuelves a abrir desde la fila de la conexión. En **Elige una clave de ingesta**, elige una clave y luego guarda la notificación que muestra, con tu clave y tu conexión ya rellenadas, en el host que ejecuta la Local API de CrowdSec:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Envía las alertas de tus perfiles a esta notificación

En `/etc/crowdsec/profiles.yaml`, añade `oneuptime` a las `notifications` de cada perfil cuyas alertas deba recibir OneUptime y, después, recarga CrowdSec:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Enviar una alerta de prueba

```bash
sudo cscli notifications test oneuptime
```

**Enviar alertas** indica cuándo llega, y **Ver alertas** la abre en los eventos de seguridad. Es un evento de gravedad Informational y no abre ningún caso.
:::

| Ajuste | Qué introducir |
| --- | --- |
| **URL de la Local API** | Solo para bloquear direcciones: donde OneUptime llega a la Local API de CrowdSec, como `https://crowdsec.example.com:8080`. Usa `https` siempre que la conexión cruce una red. |
| **ID de máquina** | Solo para bloquear direcciones: la máquina con la que OneUptime inicia sesión con una contraseña, añadida en el host de CrowdSec con `sudo cscli machines add oneuptime --auto -f -`. Una máquina que inicia sesión con un certificado no la necesita. |
| **Bloquear direcciones con CrowdSec** | Desactivado en una conexión nueva. Activado, banea en CrowdSec las direcciones, los rangos y las redes de tu lista de bloqueo, y necesita la URL de la Local API y una máquina (consulta [Bloquear direcciones con CrowdSec](#bloquear-direcciones-con-crowdsec)). |
| **Desafío con captcha** | Desactivado en una conexión nueva. Activado, un desafío es una decisión de captcha en CrowdSec. Actívalo solo cuando tus bouncers puedan mostrar un captcha: un bouncer de firewall no puede, y deja pasar la dirección (consulta [Desafío con captcha](#desafío-con-captcha)). |
| **Contraseña de la máquina** | Solo para bloquear direcciones: la contraseña que `cscli` mostró para la máquina. Déjala vacía para una máquina que inicia sesión con un certificado. Se cifra, la API nunca la devuelve y no se vuelve a mostrar. Sustitúyela con **Actualizar credenciales** en la conexión. |
| **Certificado de la CA** | En **Más campos**, opcional: el certificado de tu propia CA, en PEM, cuando firmó el certificado de la Local API. OneUptime comprueba entonces con él el certificado de la Local API (consulta [Una Local API detrás de tu propia CA](#una-local-api-detrás-de-tu-propia-ca)). |
| **Certificado de cliente** | En **Más campos**, opcional: para una máquina que inicia sesión con un certificado TLS en lugar de una contraseña, su certificado en PEM. |
| **Clave de cliente** | En **Más campos**, con el certificado de cliente: su clave privada en PEM, sin frase de contraseña. Se cifra como la contraseña. |

El paso **Alertas** también tiene una **Descripción** opcional, y **Habilitado**, que empieza activado. Una conexión que no está habilitada conserva como eventos las alertas que recibe, y no abre ningún caso a partir de ellas.

En un contenedor, la notificación va en la carpeta montada en `/etc/crowdsec/notifications/`, y un reinicio del contenedor la lee. Una instalación de Kubernetes la declara en sus valores de Helm en `config.notifications`, con `profiles.yaml` al lado en `config`.

## Qué se recibe

Cada alerta que envía CrowdSec se convierte en un evento Detection Finding (clase OCSF `2004`), con el proveedor y el producto `CrowdSec`:

| Campo de CrowdSec | Columna de OneUptime |
| --- | --- |
| `uuid`, o un hash de una alerta que no lo tiene | UID del evento, que también sirve para descartar duplicados |
| `stop_at`, o `start_at` | Hora del evento |
| `scenario` | ID de la regla, y el nombre de la regla: el título del escenario en el CrowdSec Hub, o su nombre |
| `source.ip`, o `source.value` de una alerta `Ip` | IP principal |
| `target_fqdn` o `target_host` de la alerta o de sus eventos, o si no, la `machine` que nombran sus eventos | Host de destino |
| `target_user`, `target_uri` | Usuario y recurso de destino |
| El `type` de la primera decisión | Estado: `Blocked` para un baneo, `Challenge` para un captcha, `Logged` sin decisión o en modo de simulación |
| El comportamiento del escenario | Gravedad, y sus tácticas y técnicas de MITRE ATT&CK |
| Todo lo demás, como `source.cn`, `source.as_name` y `events_count` | `attributes`: los campos de la alerta aplanados en claves con puntos, sus 10 primeros eventos completos, y la lectura de OneUptime en `crowdsec.` |

Una alerta de CrowdSec no tiene gravedad propia, así que OneUptime la toma de lo que detecta el escenario, tal como lo etiqueta el CrowdSec Hub (`ssh:bruteforce`, `http:exploit`):

| Comportamiento | Gravedad |
| --- | --- |
| Un exploit, como una CVE o lo que bloqueó el componente AppSec, o lo que hace un atacante una vez dentro | High |
| Fuerza bruta, denegación de servicio, fraude, un inicio de sesión imposible, o un comportamiento que OneUptime no sabe clasificar | Medium |
| Escaneos, sondeos, rastreos, bots, spam y cambios de auditoría en la nube | Low |
| Los escenarios de prueba propios de CrowdSec | Informational |

Con **Abrir casos desde** en **Alta y superior**, los exploits de CrowdSec abren casos, y sus baneos cotidianos de escáneres y de quienes adivinan contraseñas se quedan como eventos para tus reglas de detección. Solo las detecciones propias de CrowdSec abren casos. Una decisión que alguien añadió con `cscli` o en la Console de CrowdSec, una dirección de una lista de bloqueo de CrowdSec, la alerta de prueba y los propios baneos de OneUptime que vuelven son Informational y no abren ninguno. Una alerta enviada dos veces, como hace `cscli notifications reinject`, se guarda una sola vez.

## Bloquear direcciones con CrowdSec

Activa **Bloquear direcciones con CrowdSec** en una conexión, y las direcciones, los rangos y las redes de la [lista de bloqueo](/docs/telemetry/security-cases#lista-de-bloqueo) de tu proyecto se banean en CrowdSec. Cada bouncer que lee su Local API, como sus bouncers de firewall, nginx y Traefik, bloquea una dirección o un rango allí donde se ejecuta, igual que bloquea los propios baneos de CrowdSec. Los bloqueos pasan por las mismas aprobaciones, los mismos límites de la respuesta automática y el mismo **Levantar** que en cualquier otro lugar donde se aplica tu lista de bloqueo.

El interruptor está desactivado en una conexión nueva. Para activarlo:

1. En el host de CrowdSec, añade una máquina para OneUptime; el comando muestra su contraseña:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Deja que OneUptime llegue a la Local API, que escucha en `127.0.0.1:8080` salvo que se le indique otra cosa: configura `api.server.listen_uri` en el `config.yaml` de CrowdSec, sírvela por TLS o detrás de un proxy `https`, y deja pasar las direcciones de OneUptime por tu firewall.
3. Edita la conexión, rellena **URL de la Local API** e **ID de máquina**, pon la contraseña en **Contraseña de la máquina**, activa **Bloquear direcciones con CrowdSec** y guarda. Una máquina que inicia sesión con un certificado TLS da en su lugar su **Certificado de cliente** y su **Clave de cliente** (consulta [Iniciar sesión con un certificado TLS](#iniciar-sesión-con-un-certificado-tls)). **Probar conexión** comprueba entonces que la máquina inicia sesión y lee los baneos de OneUptime, sin cambiar nada.

Cómo se crea un baneo, y cómo termina:

- Cada bloqueo es una decisión de baneo, creada como la crea `cscli decisions add`, con el escenario `oneuptime/blocklist`. CrowdSec la guarda como una decisión manual, así que nunca se comparte con la Central API de CrowdSec, salvo que compartas las decisiones manuales. OneUptime solo lee y elimina sus propios baneos, nunca uno que creó una persona o CrowdSec.
- Un bloqueo con final es un baneo hasta exactamente ese final, y CrowdSec lo levanta entonces por sí solo, pueda OneUptime llegar a él o no. Un bloqueo hasta que se levante es un baneo de 7 días, que se renueva cuando quedan 3 días o menos, así que un baneo que OneUptime ya no mantiene termina en una semana.
- **Levantar** elimina el baneo en menos de un minuto. Un baneo eliminado en CrowdSec, con `cscli decisions delete` o un vaciado, se vuelve a crear en pocos minutos mientras dure el bloqueo.
- Una dirección o un rango de una de las listas de permitidos de CrowdSec nunca se banea: el bloqueo lo muestra como no aplicado allí, nombrando la lista de permitidos, y un baneo ya creado se elimina en cuanto una lista de permitidos contiene la dirección.
- Las direcciones propias de tu proyecto, como tus **Proxies de confianza**, balanceadores de carga y redes perimetrales, nunca se bloquean en ningún sitio, tampoco en CrowdSec. Cuando el propio CrowdSec banea una, OneUptime lo avisa (consulta [Cuando CrowdSec banea una de tus propias direcciones](#cuando-crowdsec-banea-una-de-tus-propias-direcciones)).
- No se envía a CrowdSec un dominio, una URL ni un archivo.

Cuando no se puede llegar a la Local API, nada cambia en CrowdSec: los baneos que tiene se quedan, y terminan cuando terminan. **Aplicado en** en la **Lista de bloqueo** dice cuándo tuvo CrowdSec cada bloqueo por última vez, y como qué lo tiene, y OneUptime lo vuelve a intentar tras 1 minuto y luego espera el doble cada vez, hasta 30 minutos. Un bloqueo nuevo espera hasta que se pueda crear.

### Desafío con captcha

Un desafío - **Someter esta red a desafío** en Campañas, **Desafío en su lugar** en un caso, una política de respuesta automática que aplica desafíos - es una decisión `captcha` en CrowdSec en cuanto activas **Desafío con captcha** en la conexión. Se crea, se vuelve a leer, se renueva y se levanta como un baneo. Solo algunos bouncers muestran un captcha:

| Bouncer | Qué hace con una decisión `captcha` |
| --- | --- |
| nginx, OpenResty | Muestra un captcha en cuanto tiene las claves de un proveedor de captcha (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Hasta entonces hace lo que diga su `FALLBACK_REMEDIATION`: banear, salvo que lo hayas cambiado. |
| Traefik | Muestra un captcha en cuanto su proveedor de captcha está configurado (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), y banea la dirección hasta entonces. |
| Cloudflare Worker | Muestra Cloudflare Turnstile, en cada zona cuyas `actions` incluyen `captcha`. |
| Firewall | Nada: solo aplica baneos (`supported_decisions_types: [ban]`), y deja pasar la dirección. |

Con el interruptor desactivado, un desafío no se aplica en CrowdSec, y su **Aplicado en** dice cómo cambiarlo. El desafío de una política de respuesta automática, que recurre a un bloqueo donde no se puede mantener un desafío, es allí un baneo en su lugar.

### Redes por su AS

Una red entera por su AS, tal como la somete a desafío **Someter esta red a desafío** en Campañas, es una decisión de ámbito `AS` en CrowdSec, cuyo valor es solo el número (`64500` para `AS64500`): un captcha en cuanto **Desafío con captcha** está activado, y un baneo para un bloqueo de la red. Se vuelve a leer, se renueva y se levanta como la decisión de una dirección. Solo la aplica un bouncer que pide a la Local API las decisiones de AS, como el bouncer de Cloudflare Worker, que compara el AS de cada petición. Los bouncers de firewall, nginx, OpenResty y Traefik solo leen direcciones y rangos, y el **Aplicado en** del bloqueo lo dice.

## Una Local API detrás de tu propia CA

Cuando la Local API sirve un certificado que firmó tu propia CA (`api.server.tls.cert_file` en el `config.yaml` de CrowdSec), pega el certificado de esa CA en **Certificado de la CA**, en **Más campos** del paso **Credenciales**, con una **URL de la Local API** que empiece por `https`. OneUptime comprueba entonces el certificado de la Local API solo con esa CA, sin dejar de comprobar su nombre y sus fechas, y nunca se salta la comprobación. Sin él, el certificado de la Local API se comprueba con las CA en las que OneUptime confía para cada petición.

### Iniciar sesión con un certificado TLS

Una máquina puede iniciar sesión con un certificado de cliente TLS en lugar de una contraseña, el mTLS de CrowdSec. Ningún comando `cscli` la añade: la Local API crea la máquina la primera vez que inicia sesión, ya validada, como `<the certificate's CN>@<OneUptime's address>`, cuando:

- `api.server.tls.ca_cert_path` en `config.yaml` nombra la CA que firmó el certificado;
- la OU del certificado es una de las que enumera `api.server.tls.agents_allowed_ou`: `agent-ou`, salvo que lo hayas cambiado.

Por ejemplo, con el certificado y la clave de tu CA:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Pega `oneuptime.crt` en **Certificado de cliente** y `oneuptime.key` en **Clave de cliente**, deja **ID de máquina** y **Contraseña de la máquina** vacíos, y guarda. OneUptime guarda ambos como guarda una contraseña: cifrados, y la API nunca los devuelve. Una clave protegida con una frase de contraseña se rechaza: guárdala sin ella, con `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Probar conexión** nombra la máquina con la que la Local API lo dio por conectado.

## Cuando CrowdSec banea una de tus propias direcciones

OneUptime nunca bloquea una dirección en la que tu proyecto confía como propia - sus **Proxies de confianza**, balanceadores de carga, redes perimetrales, sondas y las direcciones que nombran sus registros -, ni en CrowdSec ni en ningún otro sitio. Pero CrowdSec toma sus propias decisiones: un escenario que salta con el tráfico que reenvía tu propio proxy puede banear la dirección del proxy, y entonces cada bouncer corta el paso a todos los que están detrás.

Cuando una alerta que envía CrowdSec contiene una decisión sobre una de esas direcciones - suya, de una persona o de una lista -, OneUptime lo avisa de inmediato:

- el evento de seguridad de la alerta empieza por ello, como en `CrowdSec banned your own address 203.0.113.10.`, y dice qué es la dirección; sus atributos `oneuptime.crowdsec.own_address` la nombran;
- se abre un caso propio, High, sea cual sea el **Abrir casos desde** de la conexión, y un baneo posterior de la dirección se suma a él mientras está abierto. Una conexión que no está habilitada no abre ninguno;
- tus Administradores de seguridad, o tus Propietarios del proyecto si no hay ninguno, reciben por correo un enlace al caso.

Una dirección privada solo cuenta donde uno de tus registros la nombra, como un rango de proxies de confianza: el propio `crowdsecurity/whitelists` de CrowdSec deja fuera los rangos privados de forma predeterminada. Lo que protege una dirección solo se nombra donde todos los que leen el caso pueden verlo, así que se omite el nombre de un host o de un recurso en la nube.

El **Plan de respuesta** del caso tiene la solución:

1. **Levantar el baneo de CrowdSec** termina, a través de la conexión, cada decisión en vigor sobre la dirección, la haya creado quien la haya creado: un clic mientras **Bloquear direcciones con CrowdSec** está activado, para Propietarios del proyecto, Administradores del proyecto y Administradores de seguridad. Si no, el paso da el comando que hay que ejecutar en el host de CrowdSec:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Añade la dirección a una lista de permitidos en el host de CrowdSec (CrowdSec 1.6.8 o posterior), para que nunca se vuelva a banear. Añadirla también levanta de inmediato las decisiones de CrowdSec sobre ella:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Si la dirección es la de un proxy, CrowdSec la baneó porque leyó las peticiones del proxy como propias del proxy: haz que el servidor web detrás del proxy registre la dirección de cliente de cada petición (su `X-Forwarded-For`), para que CrowdSec juzgue al cliente.

## Leer las decisiones de CrowdSec

Un [feed de inteligencia de amenazas](/docs/telemetry/threat-intelligence) del origen **Decisiones de CrowdSec** lee las decisiones que tiene tu Local API, como las lee uno de sus bouncers, y coteja el resto de tus eventos con ellas: un inicio de sesión, una sesión de VPN o un flujo desde una dirección que CrowdSec banea coincide, aunque CrowdSec nunca lo haya visto. Lee cada decisión, la haya tomado quien la haya tomado: las propias detecciones de CrowdSec, la lista de bloqueo de la comunidad que solo recibe un Security Engine, la Console y las listas de bloqueo a las que se suscribe, y una persona con `cscli decisions add`.

:::steps
### Añadir un bouncer para OneUptime

En el host de CrowdSec, añade un bouncer propio de OneUptime; el comando muestra su clave de API:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

La clave de un bouncer solo lee decisiones. Nunca reutilices la clave de otro bouncer: la Local API recuerda por dónde va cada bouncer en sus decisiones, y dos lectores de una misma clave se perderían cada uno lo que se envió al otro.

### Dejar que OneUptime llegue a la Local API

La Local API escucha en `127.0.0.1:8080` salvo que se le indique otra cosa: configura `api.server.listen_uri` en el `config.yaml` de CrowdSec, sírvela por TLS o detrás de un proxy `https`, y deja pasar las direcciones de OneUptime por tu firewall. Un feed comprueba el certificado de la Local API con las CA en las que OneUptime confía para cada petición, y no admite un certificado de CA propio: una Local API que firmó tu propia CA la lee una conexión (consulta [Una Local API detrás de tu propia CA](#una-local-api-detrás-de-tu-propia-ca)), no un feed.

### Crear el feed

Abre **Productos → Eventos de seguridad → Detecciones → Inteligencia de amenazas**, haz clic en **Crear Feed de inteligencia de amenazas**, elige **Decisiones de CrowdSec** y rellena su **URL de la Local API**, como la `api_url` de un bouncer, y la **Clave de API del bouncer**. Un feed de CrowdSec nuevo se lee cada 5 minutos.
:::

Cómo lee el feed las decisiones:

- A través del flujo de decisiones, `GET /v1/decisions/stream`, como un bouncer: todas las decisiones en vigor en su primer sondeo y una vez al día (`startup=true`), y entre medias lo que cambió desde el último sondeo. Pide todas las decisiones (`dedup=false`), de direcciones y rangos, y ninguna de las de OneUptime (`scenarios_not_containing=oneuptime/`).
- Cada decisión es un indicador, con su escenario como nombre, mientras dure la decisión: deja de coincidir cuando la decisión termina, se haya sondeado o no. Una decisión eliminada con `cscli decisions delete` deja de coincidir en el siguiente sondeo.
- Una decisión sobre un rango, como las que crean las listas de bloqueo de la Console, coincide con cada dirección que contiene. Una decisión en simulación, que CrowdSec no aplica en ningún sitio, no se lee.
- Los propios baneos de OneUptime, creados con el escenario `oneuptime/blocklist` cuando [Bloquear direcciones con CrowdSec](#bloquear-direcciones-con-crowdsec) está activado, nunca se vuelven a leer como indicadores, así que un bloqueo nunca regresa como inteligencia que lo vuelva a bloquear.
- Cuando un sondeo falla, puede que la Local API ya haya hecho avanzar al bouncer, así que el siguiente sondeo vuelve a leer todas las decisiones. Lo mismo hace el primer sondeo tras una nueva **URL de la Local API** o una nueva **Clave de API del bouncer**.

Las decisiones son de CrowdSec: puedes usar lo que recibe tu Security Engine en tus propias herramientas, pero nunca redistribuirlo. Los indicadores de un feed solo se cotejan con los eventos de su propio proyecto, y nunca se comparten con otro proyecto.

## Leer las listas de bloqueo de CrowdSec

La CrowdSec Console sirve las listas de bloqueo a las que se suscribe tu organización como una integración Raw IP List: una dirección por línea, protegida por usuario y contraseña. Un [feed de inteligencia de amenazas](/docs/telemetry/threat-intelligence) las lee y coteja tus eventos con ellas:

1. En la CrowdSec Console, crea una integración Raw IP List. La agregación de IP puede seguir activada: un rango que crea, como `198.51.100.0/24`, coincide con cada dirección que contiene. Copia su endpoint, su usuario y su contraseña.
2. En OneUptime, abre **Productos → Eventos de seguridad → Detecciones → Inteligencia de amenazas**, haz clic en **Crear Feed de inteligencia de amenazas** y elige **Lista de indicadores**.
3. Pega el endpoint como **URL de la lista**, elige **Usuario y contraseña** en **Inicio de sesión** y pega ambos. En el plan Community de CrowdSec, que permite una descarga al día, pon **Intervalo de sondeo (minutos)** en `1440`.

Las listas son de CrowdSec: puedes usarlas en tus propias herramientas, pero no redistribuirlas. OneUptime no ofrece ninguna lista propia.

## Probar conexión

**Probar conexión** en la fila de una conexión, y **Probar esta configuración** en el formulario, se ejecutan en el proceso de la API, no en un worker en segundo plano. Hacen estas comprobaciones, en orden:

| Comprobación | Qué comprueba |
| --- | --- |
| **Configuración** | Los ajustes están o todos vacíos, o nombran una Local API y una máquina - su ID y su contraseña, o su certificado de cliente y su clave - y están bien formados: cada certificado en PEM, la clave de cliente la del propio certificado, y usados por `https`. No se contacta con nada cuando esto falla. |
| **Reach CrowdSec's Local API** | `GET /health` responde, y por `https` su certificado es válido: firmado por tu **Certificado de la CA** cuando diste uno. Sin una Local API configurada, la comprobación dice que la conexión solo recibe alertas, y las tres siguientes no se ejecutan. |
| **Sign in to the Local API** | `POST /v1/watchers/login` acepta la máquina y su contraseña, o su certificado de cliente, y nombra la máquina con la que inició sesión. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` responde, y cuántas direcciones y rangos contienen. Una Local API anterior a la 1.6.8, que no las tiene, pasa. |
| **Block with CrowdSec** | Solo con **Bloquear direcciones con CrowdSec** activado: la máquina puede volver a leer las decisiones de OneUptime, y cuántas están en vigor. La comprobación no cambia nada. |
| **Background workers**, **Security event storage** | El lado del propio OneUptime: un proceso toma los trabajos de la cola Worker, que ponen tus bloqueos en CrowdSec, y el almacén de eventos de seguridad, donde se guardan las alertas de CrowdSec, responde. |
| **Alerts received** | Para una conexión guardada: cuándo llegó la última alerta. Ninguna todavía es un aviso, que explica cómo enviar una alerta de prueba. |

Una prueba nunca banea ni elimina nada. **Copiar informe** copia la lista de comprobaciones como JSON, sin la contraseña ni tokens.

## Solución de problemas

La **Salud** de la conexión muestra **Esperando alertas** hasta que llega la primera alerta, y luego **Recibiendo alertas**, tarde lo que tarde la siguiente; **Casos en pausa** significa que la conexión no está habilitada. CrowdSec escribe lo que respondió el plugin en su propio log, `/var/log/crowdsec.log`, como `HTTP server returned non 200 status code`.

:::details No llega ninguna alerta
- Ejecuta `sudo cscli notifications list`: `oneuptime` debe aparecer, y estar activa en un perfil. Una notificación que ningún perfil nombra no envía nada.
- `401`: la clave de ingesta en `x-oneuptime-token` falta, es incorrecta o ha caducado, y `422`: está desactivada. Elige una clave en **Enviar alertas** y vuelve a copiar la notificación.
- `400`: la dirección no nombra ninguna conexión de CrowdSec de este proyecto. Copia la dirección desde **Enviar alertas** de la conexión: termina con el ID de la conexión.
- Nada en absoluto en el log: el host de CrowdSec no puede llegar a tu OneUptime. Comprueba su HTTPS saliente, y su proxy.
:::

:::details Probar conexión falla en Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` significa que nada respondió: la Local API escucha en `127.0.0.1` de forma predeterminada, así que OneUptime no puede llegar a ella hasta que `api.server.listen_uri` y tu firewall lo permitan. Un aviso de que responde por `http` significa que la contraseña de la máquina cruza la red sin cifrar: sirve la Local API por TLS, o pon un proxy `https` delante.
:::

:::details Probar conexión falla en Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` termina con lo que hay que hacer: comprueba el ID de la máquina y la contraseña con `sudo cscli machines list`, valida una máquina que aún no está validada con `sudo cscli machines validate oneuptime`, o añade una máquina que inicie sesión con contraseña. Guarda una contraseña nueva con **Actualizar credenciales**.

Con un certificado de cliente, el fallo dice qué esperaba la Local API: una OU que enumera `api.server.tls.agents_allowed_ou`, un certificado firmado por la CA de `api.server.tls.ca_cert_path`, o que no haya una máquina que inicie sesión con contraseña con el mismo nombre. Vuelve a crear el certificado como en [Iniciar sesión con un certificado TLS](#iniciar-sesión-con-un-certificado-tls), o cambia el `config.yaml` de la Local API.
:::

:::details Se rechaza un certificado
`The Local API's certificate is signed by a CA OneUptime does not trust`: pega en **Certificado de la CA** el certificado de la CA que firmó `api.server.tls.cert_file`. Cuando la conexión ya tiene uno, no es el de esa CA: pega el correcto. Un certificado caducado, que aún no es válido o que no es para el nombre de la **URL de la Local API** se indica como tal: renuévalo, comprueba ambos relojes, o llega a la Local API por un nombre que figure en su certificado. OneUptime nunca se salta la comprobación.

`The Local API refused the client certificate`: fírmalo con la CA de `api.server.tls.ca_cert_path`, o crea uno nuevo si ha caducado o está revocado. Una clave protegida con una frase de contraseña, o que no es la del certificado, se rechaza antes de contactar con nada.
:::

:::details Un bloqueo no se aplica en CrowdSec
Pasa el cursor sobre su **Aplicado en**: nombra una lista de permitidos que contiene la dirección, un desafío que CrowdSec no aplica mientras **Desafío con captcha** está desactivado, o el error de la Local API. Un bloqueo que CrowdSec tiene dice como qué lo tiene, y qué bouncers no lo aplican: el bouncer de firewall no muestra un captcha, y una red por su AS solo la aplica un bouncer que lee decisiones de AS. Mientras no se puede llegar a la Local API, OneUptime sigue intentándolo, y los baneos que CrowdSec ya tiene siguen en vigor.
:::

:::details El Último error de un feed de Decisiones de CrowdSec dice que la Local API rechazó la clave de API del bouncer
`HTTP 403: {"message":"access forbidden"}`: la Local API no conoce ningún bouncer con esa clave. Compruébala con `sudo cscli bouncers list`, añade uno con `sudo cscli bouncers add oneuptime-threat-intel` y guarda su clave con **Actualizar credenciales** en el feed. `could not be reached` significa que OneUptime no puede llegar a la **URL de la Local API**: consulta [Leer las decisiones de CrowdSec](#leer-las-decisiones-de-crowdsec).
:::

:::details CrowdSec envía sus alertas, pero no se guarda ninguna
OneUptime guarda lo que envía CrowdSec dentro de la misma solicitud que lo trae, haya o no workers en segundo plano: nada se guarda después. Cuando no puede guardar una alerta, responde `503` con `Retry-After`, y **Probar conexión** muestra una comprobación **Security event storage** fallida. En una instalación autoalojada, comprueba que ClickHouse está en marcha y que la aplicación puede llegar a él.
:::

## Próximos pasos

:::cards
- [Eventos de seguridad](/docs/telemetry/security-events): Busca, correlaciona y alerta sobre lo que envía CrowdSec.
- [Casos de seguridad](/docs/telemetry/security-cases): Trabaja los casos que abren las detecciones de CrowdSec, y bloquea desde ellos.
- [Inteligencia de amenazas](/docs/telemetry/threat-intelligence): Coteja tus eventos con las decisiones y las listas de bloqueo de CrowdSec.
- [Descripción general de integraciones](/docs/integrations/index): Las demás herramientas que puedes conectar.
:::
